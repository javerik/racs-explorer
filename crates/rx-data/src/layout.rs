//! Buffer layout model and the preliminary layout builders.
//!
//! The builders are pure functions over plain parameter structs; reading the node map is
//! `rx-camera`'s job.

use crate::pixel::PixelFormat;
use crate::region_id::{Purpose, RegionId};

/// One image part inside a payload buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartDesc {
    /// Byte offset of the first pixel in the payload.
    pub offset: usize,
    /// Bytes the part spans in the payload, from `offset` to the end of its last row.
    pub size: usize,
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
    pub purpose: Purpose,
    pub region_id: RegionId,
    pub source_id: u32,
    /// Bytes from the start of one row to the start of the next.
    pub stride: usize,
    /// Extra bytes at the end of each row (GVSP x padding).
    pub padding: usize,
    /// Region offset on the sensor (for the token decoder and calibration).
    pub offset_x: u32,
    pub offset_y: u32,
}

impl PartDesc {
    /// Bytes of one row without padding.
    pub fn row_bytes(&self) -> usize {
        self.pixel_format.row_bytes(self.width as usize)
    }

    /// Bytes actually valid when only `delivered_height` rows arrived:
    /// `(w·bpp/8 + xpad) · deliveredHeight`, capped at `size`.
    pub fn valid_bytes(&self, delivered_height: u32) -> usize {
        ((self.row_bytes() + self.padding) * delivered_height as usize).min(self.size)
    }

    /// Span of `height` rows with the given stride: `stride·(h-1) + row_bytes`.
    fn span(stride: usize, height: u32, row_bytes: usize) -> usize {
        if height == 0 {
            0
        } else {
            stride * (height as usize - 1) + row_bytes
        }
    }

    /// Data-view combo label, e.g. `Range SID:0 RID:A0,E-,S0`.
    pub fn label(&self) -> String {
        format!(
            "{} SID:{} RID:{}",
            self.purpose.name(),
            self.source_id,
            self.region_id
        )
    }
}

/// Ordered list of parts of one payload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layout {
    pub parts: Vec<PartDesc>,
}

/// Layout errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error("buffer payload size ({payload} B) is less than image size ({needed} B)")]
    PayloadTooSmall { payload: usize, needed: usize },
    #[error("part {index} ends at byte {end}, beyond the payload size {payload}")]
    PartOutOfBounds {
        index: usize,
        end: usize,
        payload: usize,
    },
}

impl Layout {
    /// Bytes needed to hold every part.
    pub fn required_size(&self) -> usize {
        self.parts
            .iter()
            .map(|p| p.offset + p.size)
            .max()
            .unwrap_or(0)
    }

    /// Checks that every part lies inside a payload of `payload_size` bytes.
    pub fn validate(&self, payload_size: usize) -> Result<(), LayoutError> {
        for (index, p) in self.parts.iter().enumerate() {
            let end = p.offset + p.size;
            if end > payload_size {
                return Err(LayoutError::PartOutOfBounds {
                    index,
                    end,
                    payload: payload_size,
                });
            }
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }
}

fn mono_for_depth(bytes_per_pixel: u32) -> PixelFormat {
    if bytes_per_pixel <= 1 {
        PixelFormat::Mono8
    } else {
        PixelFormat::Mono16
    }
}

/// Node-map values for the legacy interleaved layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyParams {
    pub width: u32,
    pub height: u32,
    /// Image depth in bytes (1 → Mono8 parts, else Mono16).
    pub bytes_per_pixel: u32,
    /// `LinePitch` if the node exists (C4); `None` → `width · bytes_per_pixel` (C3).
    pub line_pitch: Option<u32>,
    /// `NumAois`.
    pub num_aois: u32,
    /// `CameraMode == "Image"`.
    pub image_mode: bool,
    /// `EnableDC0/1/2` (ignored in image mode).
    pub dc_enabled: [bool; 3],
    /// `AoiHeight` for `AoiSelector` = 1..=num_aois (image mode only).
    pub aoi_heights: Vec<u32>,
    /// `ImageModeAoiSelector` (1-based) when present; image mode then shows that AOI only.
    pub image_mode_aoi_selector: Option<u32>,
}

/// Builds the legacy layout. DC0 = Reflectance, DC1 = Scatter, DC2 = Range; disabled channels
/// are skipped. Image mode stacks the AOIs with correctly accumulated offsets.
/// Returns an empty layout when there is nothing to show (no AOIs / no channels); the caller
/// then falls back to [`single_part_layout`].
pub fn legacy_layout(p: &LegacyParams) -> Layout {
    let fmt = mono_for_depth(p.bytes_per_pixel);
    let bpp = p.bytes_per_pixel.max(1) as usize;
    let row = p.width as usize * bpp;
    let mut parts = Vec::new();

    let part = |offset, height, stride, purpose, aoi: u32| PartDesc {
        offset,
        size: PartDesc::span(stride, height, row),
        width: p.width,
        height,
        pixel_format: fmt,
        purpose,
        region_id: RegionId(aoi as u16),
        source_id: 0,
        stride,
        padding: 0,
        offset_x: 0,
        offset_y: 0,
    };

    if p.image_mode {
        if let Some(sel) = p.image_mode_aoi_selector {
            let idx = sel.saturating_sub(1);
            let h = p.aoi_heights.get(idx as usize).copied().unwrap_or(0);
            parts.push(part(0, h, row, Purpose::Intensity, idx));
            return Layout { parts };
        }
        let mut sum_dy = 0usize;
        for a in 0..p.num_aois {
            let h = p.aoi_heights.get(a as usize).copied().unwrap_or(0);
            parts.push(part(row * sum_dy, h, row, Purpose::Intensity, a));
            sum_dy += h as usize;
        }
        return Layout { parts };
    }

    let channels: Vec<Purpose> = [Purpose::Reflectance, Purpose::Scatter, Purpose::Range]
        .into_iter()
        .zip(p.dc_enabled)
        .filter_map(|(purpose, on)| on.then_some(purpose))
        .collect();
    let nd = channels.len();
    let na = p.num_aois as usize;
    if nd == 0 || na == 0 {
        return Layout::default();
    }
    let lp = p.line_pitch.map_or(row, |v| v as usize);
    let h = p.height / (na * nd) as u32;
    let stride = lp * nd * na;
    for a in 0..na {
        for (d, &purpose) in channels.iter().enumerate() {
            let offset = lp * (d + a * nd);
            let mut pd = part(offset, h, stride, purpose, a as u32);
            // Interleaved rows: the "padding" is the other channels' rows, not GVSP padding.
            pd.padding = lp - row.min(lp);
            parts.push(pd);
        }
    }
    Layout { parts }
}

/// One enabled (region, component) pair read from the SFNC selectors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipartComponent {
    /// `RegionSelector` entry value (a [`RegionId`]).
    pub region_value: u16,
    /// `ComponentSelector` entry value (GenDC purpose; 7 = Scatter).
    pub component_value: u16,
    pub width: u32,
    pub height: u32,
    pub offset_x: u32,
    pub offset_y: u32,
    pub pixel_format: PixelFormat,
    /// Number of parts: the count of enabled `Scan3dMultiPeakSelector` entries when
    /// `Scan3dMultiPeakMode` contains "SetFirst", else 1.
    pub multipeak_parts: u32,
}

/// Builds the SFNC multipart layout. Parts are placed back to back in input order (the real
/// offsets come from the GVSP multipart leader; this is the preliminary estimate).
pub fn multipart_layout(components: &[MultipartComponent]) -> Layout {
    let mut parts = Vec::new();
    let mut offset = 0usize;
    for c in components {
        let region_id = RegionId(c.region_value);
        let purpose = if c.component_value == 7 {
            Purpose::Scatter
        } else {
            Purpose::from_id(c.component_value)
        };
        let row = c.pixel_format.row_bytes(c.width as usize);
        let size = c
            .pixel_format
            .bytes_for(c.width as usize * c.height as usize);
        for _ in 0..c.multipeak_parts.max(1) {
            parts.push(PartDesc {
                offset,
                size,
                width: c.width,
                height: c.height,
                pixel_format: c.pixel_format,
                purpose,
                region_id,
                source_id: u32::from(region_id.sensor()),
                stride: row,
                padding: 0,
                offset_x: c.offset_x,
                offset_y: c.offset_y,
            });
            offset += size;
        }
    }
    Layout { parts }
}

/// Inputs for the single-part fallback for unknown cameras.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinglePartParams {
    pub width: u32,
    pub height: u32,
    /// `PixelFormat` value if the node exists.
    pub pixel_format_code: Option<u32>,
    /// `PixelSize` in bits.
    pub pixel_size_bits: u32,
    /// Image depth in bytes, used when the format is not whitelisted.
    pub bytes_per_pixel: u32,
    /// `DeviceScanType == Areascan`.
    pub areascan: bool,
    /// `SensorMode == HighSpeed`.
    pub high_speed: bool,
    pub payload_size: usize,
}

/// One W×H part, Intensity if Areascan else Range. Areascan + HighSpeed yields an empty layout.
pub fn single_part_layout(p: &SinglePartParams) -> Result<Layout, LayoutError> {
    let needed = p.width as usize * p.height as usize * p.pixel_size_bits as usize / 8;
    if p.payload_size < needed {
        return Err(LayoutError::PayloadTooSmall {
            payload: p.payload_size,
            needed,
        });
    }
    if p.areascan && p.high_speed {
        return Ok(Layout::default());
    }
    let fmt = p
        .pixel_format_code
        .and_then(PixelFormat::from_code)
        .filter(|f| f.in_single_part_whitelist())
        .unwrap_or_else(|| mono_for_depth(p.bytes_per_pixel));
    let stride = fmt.row_bytes(p.width as usize);
    Ok(Layout {
        parts: vec![PartDesc {
            offset: 0,
            size: fmt.bytes_for(p.width as usize * p.height as usize),
            width: p.width,
            height: p.height,
            pixel_format: fmt,
            purpose: if p.areascan {
                Purpose::Intensity
            } else {
                Purpose::Range
            },
            region_id: RegionId(0),
            source_id: 0,
            stride,
            padding: 0,
            offset_x: 0,
            offset_y: 0,
        }],
    })
}

/// Chunk ID of the image-info chunk that terminates the trailer walk.
pub const CHUNK_IMAGE_INFO_ID: u32 = 0xA5A5_A5A5;
/// Second terminator ID used by some devices.
pub const CHUNK_IMAGE_INFO_ID_ALT: u32 = 0xA6A6_A6A6;

/// One chunk found by walking the trailer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    pub id: u32,
    /// Offset of the chunk data (the descriptor follows the data).
    pub offset: usize,
    pub len: usize,
}

/// Walks the chunk trailer back from the end of `buf`: each chunk is `data` followed by a
/// big-endian `{u32 id, u32 len}` descriptor. Returns chunks last-first; stops at the start of
/// the buffer or at an inconsistent length.
pub fn parse_chunks(buf: &[u8]) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut pos = buf.len();
    while pos >= 8 {
        pos -= 8;
        let id = u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]);
        let len =
            u32::from_be_bytes([buf[pos + 4], buf[pos + 5], buf[pos + 6], buf[pos + 7]]) as usize;
        if len > pos {
            break;
        }
        pos -= len;
        chunks.push(Chunk {
            id,
            offset: pos,
            len,
        });
        if pos == 0 {
            break;
        }
    }
    chunks
}

/// Metadata span `(offset, size)` covering the trailing chunks up to (excluding) the first
/// image-info chunk (0xA5A5A5A5 / 0xA6A6A6A6): the metadata part of the frame.
pub fn metadata_span(buf: &[u8]) -> Option<(usize, usize)> {
    let mut size = 0usize;
    let mut offset = 0usize;
    for c in parse_chunks(buf) {
        if c.id == CHUNK_IMAGE_INFO_ID || c.id == CHUNK_IMAGE_INFO_ID_ALT {
            break;
        }
        size += c.len + 8;
        offset = c.offset;
    }
    (offset > 0 && size > 0).then_some((offset, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy(image_mode: bool, dc: [bool; 3], aois: u32) -> LegacyParams {
        LegacyParams {
            width: 100,
            height: 120,
            bytes_per_pixel: 2,
            line_pitch: None,
            num_aois: aois,
            image_mode,
            dc_enabled: dc,
            aoi_heights: vec![10, 20, 30],
            image_mode_aoi_selector: None,
        }
    }

    #[test]
    fn legacy_3d_interleave() {
        let l = legacy_layout(&legacy(false, [true, false, true], 2));
        assert_eq!(l.parts.len(), 4);
        let lp = 200;
        // AOI 0: DC0 (Reflectance), DC2 (Range); AOI 1: same
        let exp = [
            (0, Purpose::Reflectance, 0),
            (lp, Purpose::Range, 0),
            (2 * lp, Purpose::Reflectance, 1),
            (3 * lp, Purpose::Range, 1),
        ];
        for (p, (off, purpose, aoi)) in l.parts.iter().zip(exp) {
            assert_eq!(p.offset, off);
            assert_eq!(p.purpose, purpose);
            assert_eq!(p.region_id, RegionId(aoi));
            assert_eq!(p.height, 120 / 4);
            assert_eq!(p.stride, lp * 4);
            assert_eq!(p.pixel_format, PixelFormat::Mono16);
        }
        // last part ends exactly at the payload end
        assert_eq!(l.required_size(), 100 * 120 * 2);
        assert!(l.validate(100 * 120 * 2).is_ok());
    }

    #[test]
    fn legacy_channel_mapping_skips_disabled() {
        let l = legacy_layout(&legacy(false, [false, true, true], 1));
        let purposes: Vec<_> = l.parts.iter().map(|p| p.purpose).collect();
        assert_eq!(purposes, vec![Purpose::Scatter, Purpose::Range]);
        assert!(legacy_layout(&legacy(false, [false; 3], 1)).is_empty());
    }

    #[test]
    fn legacy_line_pitch() {
        let mut p = legacy(false, [false, false, true], 1);
        p.line_pitch = Some(256);
        let l = legacy_layout(&p);
        assert_eq!(l.parts[0].stride, 256);
        assert_eq!(l.parts[0].padding, 56);
    }

    #[test]
    fn legacy_image_mode_accumulates_offsets() {
        let l = legacy_layout(&legacy(true, [false; 3], 3));
        let offs: Vec<_> = l.parts.iter().map(|p| p.offset).collect();
        assert_eq!(offs, vec![0, 200 * 10, 200 * 30]);
        let hs: Vec<_> = l.parts.iter().map(|p| p.height).collect();
        assert_eq!(hs, vec![10, 20, 30]);
        assert!(l.parts.iter().all(|p| p.purpose == Purpose::Intensity));
        assert_eq!(l.required_size(), 200 * 60);
    }

    #[test]
    fn legacy_image_mode_selector() {
        let mut p = legacy(true, [false; 3], 3);
        p.image_mode_aoi_selector = Some(2);
        let l = legacy_layout(&p);
        assert_eq!(l.parts.len(), 1);
        assert_eq!(l.parts[0].height, 20);
        assert_eq!(l.parts[0].offset, 0);
        assert_eq!(l.parts[0].region_id, RegionId(1));
    }

    #[test]
    fn multipart_parts() {
        let comps = [
            MultipartComponent {
                region_value: 0x1100,
                component_value: 4,
                width: 64,
                height: 10,
                offset_x: 8,
                offset_y: 2,
                pixel_format: PixelFormat::Coord3dC16,
                multipeak_parts: 2,
            },
            MultipartComponent {
                region_value: 0x1100,
                component_value: 7,
                width: 64,
                height: 10,
                offset_x: 8,
                offset_y: 2,
                pixel_format: PixelFormat::Coord3dC12p,
                multipeak_parts: 0,
            },
        ];
        let l = multipart_layout(&comps);
        assert_eq!(l.parts.len(), 3);
        assert_eq!(l.parts[0].purpose, Purpose::Range);
        assert_eq!(l.parts[0].source_id, 1);
        assert_eq!(l.parts[1].offset, 1280);
        assert_eq!(l.parts[2].offset, 2560);
        assert_eq!(l.parts[2].purpose, Purpose::Scatter);
        assert_eq!(l.parts[2].size, 960);
        assert_eq!(l.parts[2].stride, 96);
        assert_eq!(l.required_size(), 2560 + 960);
        assert_eq!(l.parts[0].label(), "Range SID:1 RID:A0,Es,S1");
    }

    #[test]
    fn single_part_whitelist() {
        let mut p = SinglePartParams {
            width: 10,
            height: 4,
            pixel_format_code: Some(PixelFormat::Mono12p.code()),
            pixel_size_bits: 12,
            bytes_per_pixel: 2,
            areascan: true,
            high_speed: false,
            payload_size: 60,
        };
        let l = single_part_layout(&p).unwrap();
        assert_eq!(l.parts[0].pixel_format, PixelFormat::Mono12p);
        assert_eq!(l.parts[0].purpose, Purpose::Intensity);
        assert_eq!(l.parts[0].stride, 15);

        p.pixel_format_code = Some(PixelFormat::Mono10.code());
        p.pixel_size_bits = 16;
        p.payload_size = 80;
        p.areascan = false;
        let l = single_part_layout(&p).unwrap();
        assert_eq!(l.parts[0].pixel_format, PixelFormat::Mono16);
        assert_eq!(l.parts[0].purpose, Purpose::Range);

        p.payload_size = 79;
        assert_eq!(
            single_part_layout(&p),
            Err(LayoutError::PayloadTooSmall {
                payload: 79,
                needed: 80
            })
        );

        p.payload_size = 80;
        p.areascan = true;
        p.high_speed = true;
        assert!(single_part_layout(&p).unwrap().is_empty());
    }

    #[test]
    fn validate_detects_overflow() {
        let l = legacy_layout(&legacy(false, [true, true, true], 1));
        assert!(matches!(
            l.validate(100),
            Err(LayoutError::PartOutOfBounds { index: 0, .. })
        ));
    }

    fn chunk(id: u32, data: &[u8]) -> Vec<u8> {
        let mut v = data.to_vec();
        v.extend_from_slice(&id.to_be_bytes());
        v.extend_from_slice(&(data.len() as u32).to_be_bytes());
        v
    }

    #[test]
    fn chunk_trailer() {
        let image = vec![7u8; 32];
        let mut buf = chunk(CHUNK_IMAGE_INFO_ID, &image);
        let c1 = chunk(0x1111, &[1, 2, 3, 4]);
        let c2 = chunk(0x2222, &[5; 8]);
        buf.extend_from_slice(&c1);
        buf.extend_from_slice(&c2);

        let chunks = parse_chunks(&buf);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].id, 0x2222);
        assert_eq!(chunks[0].len, 8);
        assert_eq!(chunks[1].id, 0x1111);
        assert_eq!(chunks[1].offset, 40);
        assert_eq!(chunks[2].id, CHUNK_IMAGE_INFO_ID);
        assert_eq!(chunks[2].offset, 0);

        assert_eq!(metadata_span(&buf), Some((40, c1.len() + c2.len())));
    }

    #[test]
    fn chunk_trailer_garbage() {
        assert!(parse_chunks(&[0u8; 4]).is_empty());
        // length larger than the buffer stops the walk
        let mut buf = vec![0u8; 8];
        buf.extend_from_slice(&0x1234u32.to_be_bytes());
        buf.extend_from_slice(&1000u32.to_be_bytes());
        assert!(parse_chunks(&buf).is_empty());
        assert_eq!(metadata_span(&buf), None);
        // only the image-info chunk → no metadata
        let only = chunk(CHUNK_IMAGE_INFO_ID_ALT, &[0; 16]);
        assert_eq!(metadata_span(&only), None);
    }
}
