//! File → Open GenDC Container / Save As GenDC Container (F-901).
//!
//! The container format lives in `rx_io::gendc`; this module converts between a [`Frame`] and a
//! container. Save writes one component per image part (Image2D, token parts with their own part
//! type), rows compacted (no padding), plus an optional file component with the camera's
//! UserSetCurrent JSON (file type 0x0401), laid out like the containers other tools write for these
//! sensors (container flags 1, metadata components type 0x8001 / format 0x01080116, flow offset =
//! data offset). Open builds a frame from every image/token part whose pixel format is known; the
//! embedded UserSet is offered for upload by the caller. Embedded calibrations (Calib3D XML) are
//! kept for M7 (metric) and only reported.

use std::path::{Path, PathBuf};

use rx_camera::acquisition::Frame;
use rx_data::layout::{Layout, PartDesc};
use rx_data::pixel::PixelFormat;
use rx_data::region_id::{Purpose, RegionId};
use rx_io::gendc::{
    Component, ComponentHeader, Container, ContainerHeader, Part, PartHeader, PartKind,
    COMPONENT_TYPE_METADATA, FILE_TYPE_USER_SET_JSON, HEADER_TYPE_FILE, HEADER_TYPE_IMAGE_2D,
    HEADER_TYPE_TOKEN,
};

/// Pixel format code of metadata components/parts (taken from existing containers).
const METADATA_FORMAT: u32 = 0x0108_0116;

/// What an opened container held besides the image.
pub struct Opened {
    pub frame: Frame,
    pub userset: Option<Vec<u8>>,
    pub has_calibration: bool,
    /// Parts that could not be shown (unknown pixel format …).
    pub skipped: Vec<String>,
}

/// Builds a frame from the image parts of `c`.
pub fn container_to_frame(c: &Container, frame_id: u64) -> Result<Opened, String> {
    let mut data = Vec::new();
    let mut parts = Vec::new();
    let mut skipped = Vec::new();
    let mut timestamp = 0u64;
    for (ci, comp) in c.components.iter().enumerate() {
        for (pi, part) in comp.parts.iter().enumerate() {
            let (Some(w), Some(h), Some((pad_x, _))) =
                (part.width(), part.height(), part.padding())
            else {
                continue;
            };
            let Some(pf) = PixelFormat::from_code(part.header.format) else {
                skipped.push(format!(
                    "component {ci} part {pi}: pixel format 0x{:08X} not supported",
                    part.header.format
                ));
                continue;
            };
            let bytes = c.part_data(ci, pi);
            let row = pf.row_bytes(w as usize);
            let stride = row + pad_x as usize;
            let need = if h == 0 {
                0
            } else {
                stride * (h as usize - 1) + row
            };
            if bytes.len() < need {
                skipped.push(format!(
                    "component {ci} part {pi}: {} data bytes, {need} needed for {w}x{h}",
                    bytes.len()
                ));
                continue;
            }
            if parts.is_empty() {
                timestamp = u64::try_from(comp.header.timestamp).unwrap_or(0);
            }
            let offset = data.len();
            data.extend_from_slice(&bytes[..need]);
            parts.push(PartDesc {
                offset,
                size: need,
                width: w,
                height: h,
                pixel_format: pf,
                purpose: Purpose::from_id(comp.header.type_id as u16),
                region_id: RegionId(comp.header.region_id),
                source_id: u32::from(comp.header.source_id),
                stride,
                padding: pad_x as usize,
                offset_x: comp.header.region_offset_x,
                offset_y: comp.header.region_offset_y,
            });
        }
    }
    if parts.is_empty() {
        return Err(if skipped.is_empty() {
            "the container has no image parts".into()
        } else {
            format!("no displayable image part:\n{}", skipped.join("\n"))
        });
    }
    let frame = Frame::from_parts(frame_id, timestamp, Layout { parts }, data, Vec::new());
    Ok(Opened {
        frame,
        userset: c.userset_json().map(<[u8]>::to_vec),
        has_calibration: c.calibration_xml().is_some(),
        skipped,
    })
}

fn part(header_type: u16, format: u32, size: usize, kind: PartKind) -> Part {
    Part {
        header: PartHeader {
            header_type,
            format,
            data_size: size as u64,
            ..PartHeader::default()
        },
        kind,
        purpose_id: 0,
        region_id: 0,
        source_id: 0,
    }
}

/// A container with every part of `frame` (rows compacted) and, optionally, the UserSet JSON.
pub fn frame_to_container(frame: &Frame, userset: Option<&[u8]>) -> Container {
    let mut data = Vec::new();
    let mut components = Vec::new();
    for p in &frame.layout.parts {
        let row = p.row_bytes();
        let start = data.len();
        for y in 0..p.height as usize {
            let at = p.offset + y * p.stride;
            match frame.data.get(at..at + row) {
                Some(r) => data.extend_from_slice(r),
                None => data.resize(data.len() + row, 0),
            }
        }
        let size = data.len() - start;
        let format = p.pixel_format.code();
        let (header_type, kind) = if p.purpose == Purpose::Token {
            (
                HEADER_TYPE_TOKEN,
                PartKind::Token {
                    width: p.width,
                    height: p.height,
                    padding_x: 0,
                    padding_y: 0,
                    raw: Vec::new(),
                },
            )
        } else {
            (
                HEADER_TYPE_IMAGE_2D,
                PartKind::Image2D {
                    width: p.width,
                    height: p.height,
                    padding_x: 0,
                    padding_y: 0,
                    raw: Vec::new(),
                },
            )
        };
        let mut part = part(header_type, format, size, kind);
        part.header.data_offset = start as u64; // made absolute below
        components.push(Component {
            header: ComponentHeader {
                source_id: p.source_id as u16,
                region_id: p.region_id.0,
                region_offset_x: p.offset_x,
                region_offset_y: p.offset_y,
                timestamp: i64::try_from(frame.timestamp_ns).unwrap_or(0),
                type_id: u64::from(p.purpose.id()),
                format,
                ..ComponentHeader::default()
            },
            parts: vec![part],
        });
    }
    if let Some(json) = userset {
        let start = data.len();
        data.extend_from_slice(json);
        let mut part = part(
            HEADER_TYPE_FILE,
            METADATA_FORMAT,
            json.len(),
            PartKind::File {
                file_type: FILE_TYPE_USER_SET_JSON,
                size_x: json.len() as u64,
                raw: Vec::new(),
            },
        );
        part.header.data_offset = start as u64;
        components.push(Component {
            header: ComponentHeader {
                type_id: COMPONENT_TYPE_METADATA,
                format: METADATA_FORMAT,
                ..ComponentHeader::default()
            },
            parts: vec![part],
        });
    }
    let mut c = Container {
        header: ContainerHeader {
            flags: 1,
            ..ContainerHeader::default()
        },
        components,
        data,
    };
    // Part data offsets are absolute: shift by the descriptor size, which the writer computes.
    let descriptor = {
        let bytes = rx_io::gendc::write(&c);
        u64::from_le_bytes(bytes[40..48].try_into().expect("8 bytes"))
    };
    for comp in &mut c.components {
        for p in &mut comp.parts {
            p.header.data_offset += descriptor;
            p.header.flow_offset = p.header.data_offset;
        }
    }
    c
}

fn dialog(folder: &str) -> rfd::FileDialog {
    let d = rfd::FileDialog::new().add_filter("GenDC container", &["gendc"]);
    if folder.is_empty() {
        d
    } else {
        d.set_directory(folder)
    }
}

pub fn pick_open(folder: &str) -> Option<PathBuf> {
    dialog(folder).pick_file()
}

pub fn pick_save(folder: &str) -> Option<PathBuf> {
    let p = dialog(folder).set_file_name("image.gendc").save_file()?;
    Some(if p.extension().is_none() {
        p.with_extension("gendc")
    } else {
        p
    })
}

pub fn open(path: &Path, frame_id: u64) -> Result<Opened, String> {
    let c = rx_io::gendc::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    container_to_frame(&c, frame_id)
}

pub fn save(path: &Path, frame: &Frame, userset: Option<&[u8]>) -> Result<(), String> {
    rx_io::gendc::save(path, &frame_to_container(frame, userset))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_part_frame() -> Frame {
        // Range 4x3 Mono16 with 2 bytes row padding, then Reflectance 4x3 Mono8.
        let mut data = Vec::new();
        for y in 0..3u16 {
            for x in 0..4u16 {
                data.extend_from_slice(&(y * 100 + x).to_le_bytes());
            }
            data.extend_from_slice(&[0xEE, 0xEE]);
        }
        let refl_off = data.len();
        data.extend((0..12u8).map(|v| v * 3));
        let parts = vec![
            PartDesc {
                offset: 0,
                size: 30,
                width: 4,
                height: 3,
                pixel_format: PixelFormat::Mono16,
                purpose: Purpose::Range,
                region_id: RegionId(0x0110),
                source_id: 0,
                stride: 10,
                padding: 2,
                offset_x: 8,
                offset_y: 16,
            },
            PartDesc {
                offset: refl_off,
                size: 12,
                width: 4,
                height: 3,
                pixel_format: PixelFormat::Mono8,
                purpose: Purpose::Reflectance,
                region_id: RegionId(0x0110),
                source_id: 0,
                stride: 4,
                padding: 0,
                offset_x: 8,
                offset_y: 16,
            },
        ];
        Frame::from_parts(1, 42, Layout { parts }, data, Vec::new())
    }

    #[test]
    fn frame_container_round_trip() {
        let f = two_part_frame();
        let json = br#"{ "type": "userset" }"#;
        let c = frame_to_container(&f, Some(json));
        let bytes = rx_io::gendc::write(&c);
        let back = rx_io::gendc::read(&bytes).unwrap();
        assert_eq!(rx_io::gendc::write(&back), bytes);
        let o = container_to_frame(&back, 7).unwrap();
        assert_eq!(o.userset.as_deref(), Some(&json[..]));
        assert!(!o.has_calibration && o.skipped.is_empty());
        let l = &o.frame.layout.parts;
        assert_eq!(l.len(), 2);
        assert_eq!(
            (l[0].purpose, l[0].region_id, l[0].offset_y),
            (Purpose::Range, RegionId(0x0110), 16)
        );
        assert_eq!(l[0].padding, 0);
        // Row 2, column 3 of the range part survives compaction.
        let at = l[0].offset + 2 * l[0].stride + 3 * 2;
        assert_eq!(
            u16::from_le_bytes([o.frame.data[at], o.frame.data[at + 1]]),
            203
        );
        let r = &o.frame.data[l[1].offset..l[1].offset + 12];
        assert_eq!(r[11], 33);
        assert_eq!(o.frame.timestamp_ns, 42);
    }

    #[test]
    #[ignore = "needs a camera's container: RX_GENDC_SAMPLE=<file>"]
    fn opens_sample() {
        let p = std::env::var_os("RX_GENDC_SAMPLE").expect("RX_GENDC_SAMPLE");
        let o = open(Path::new(&p), 1).unwrap();
        let l = &o.frame.layout.parts;
        assert_eq!(l.len(), 2);
        assert_eq!(
            (l[0].width, l[0].height, l[0].purpose),
            (3072, 1200, Purpose::Range)
        );
        assert_eq!(l[1].purpose, Purpose::Reflectance);
        assert!(o.userset.is_some() && o.has_calibration);
    }
}
