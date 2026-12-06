//! Read the node map into rx-data's layout builders. aravis-port v0.3.0 does not expose multi-part
//! part infos (gap A.2-6), so the layout comes from the node map and is validated against
//! PayloadSize.

use aravis_port::Device;
use rx_data::layout::{
    legacy_layout, multipart_layout, single_part_layout, Layout, LegacyParams, MultipartComponent,
    SinglePartParams,
};
use rx_data::norming::PixelNorming;
use rx_data::pixel::PixelFormat;

use crate::apptree::AppTree;
use crate::feature_model::{Value, ValueKind};
use crate::genicam_meta::GenicamMeta;

const SCCFG0: u32 = 0x0D24;
const MULTIPART: u32 = 0x40;

/// How the layout was derived (for the log / info pane).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutSource {
    Multipart,
    Legacy,
    SinglePart,
}

struct Reader<'a> {
    tree: &'a AppTree,
    dev: &'a Device,
    meta: &'a GenicamMeta,
}

impl Reader<'_> {
    fn has(&self, n: &str) -> bool {
        self.meta.get(n).is_some()
    }
    fn int(&self, n: &str) -> Option<i64> {
        if !self.has(n) {
            return None;
        }
        match self.tree.read(self.dev, n, ValueKind::Int) {
            Ok(Value::Int(v)) => Some(v),
            _ => None,
        }
    }
    fn bool(&self, n: &str) -> Option<bool> {
        if !self.has(n) {
            return None;
        }
        match self.tree.read(self.dev, n, ValueKind::Bool) {
            Ok(Value::Bool(v)) => Some(v),
            _ => None,
        }
    }
    fn en(&self, n: &str) -> Option<String> {
        if !self.has(n) {
            return None;
        }
        match self.tree.read(self.dev, n, ValueKind::Enum) {
            Ok(Value::Enum(v)) => Some(v),
            _ => None,
        }
    }
    fn float(&self, n: &str) -> Option<f64> {
        if !self.has(n) {
            return None;
        }
        match self.tree.read(self.dev, n, ValueKind::Float) {
            Ok(Value::Float(v)) => Some(v),
            Ok(Value::Int(v)) => Some(v as f64),
            _ => None,
        }
    }
    fn set_en(&self, n: &str, v: &str) -> bool {
        self.tree
            .write(self.dev, n, &Value::Enum(v.to_string()))
            .is_ok()
    }
    fn set_int(&self, n: &str, v: i64) -> bool {
        self.tree.write(self.dev, n, &Value::Int(v)).is_ok()
    }
    /// Available entries (name, value) of an enumeration.
    fn entries(&self, n: &str) -> Vec<(String, i64)> {
        self.tree
            .info(self.dev, n)
            .ok()
            .and_then(|i| i.entries)
            .map(|es| {
                es.into_iter()
                    .filter(|e| e.available)
                    .map(|e| (e.name, e.value))
                    .collect()
            })
            .unwrap_or_default()
    }
    fn pixel_format(&self) -> Option<PixelFormat> {
        self.en("PixelFormat")
            .and_then(|n| PixelFormat::from_name(&n))
    }
}

/// Build the expected layout of the next frames. Never fails: falls back to a single part.
pub fn build_layout(tree: &AppTree, dev: &Device, meta: &GenicamMeta) -> (Layout, LayoutSource) {
    let r = Reader { tree, dev, meta };
    let payload = r.int("PayloadSize").unwrap_or(0).max(0) as usize;
    let multipart = dev.read_register(SCCFG0).is_ok_and(|v| v & MULTIPART != 0);

    if multipart && r.has("RegionSelector") && r.has("ComponentSelector") {
        let l = multipart_from_nodes(&r);
        if !l.is_empty() && l.validate(payload).is_ok() {
            return (l, LayoutSource::Multipart);
        }
        log::warn!("multi-part layout from the node map does not fit PayloadSize {payload}; using a single part");
    } else if r.has("NumAois") && r.has("CameraMode") {
        let l = legacy_from_nodes(&r);
        if !l.is_empty() && l.validate(payload).is_ok() {
            return (l, LayoutSource::Legacy);
        }
        log::warn!("legacy layout does not fit PayloadSize {payload}; using a single part");
    }
    (single_from_nodes(&r, payload), LayoutSource::SinglePart)
}

fn single_from_nodes(r: &Reader<'_>, payload: usize) -> Layout {
    let pf = r.pixel_format();
    let width = r.int("Width").unwrap_or(0).max(0) as u32;
    let height = r.int("Height").unwrap_or(0).max(0) as u32;
    let bits = pf.map(|p| p.bits_per_pixel()).unwrap_or(8);
    let p = SinglePartParams {
        width,
        height,
        pixel_format_code: pf.map(|p| p.code()),
        pixel_size_bits: bits,
        bytes_per_pixel: bits.div_ceil(8),
        areascan: r.en("DeviceScanType").as_deref() != Some("Linescan"),
        high_speed: r.en("SensorMode").as_deref() == Some("HighSpeed"),
        payload_size: payload.max(width as usize * height as usize * bits as usize / 8),
    };
    single_part_layout(&p).unwrap_or_default()
}

/// Single-part layout from a frame's leader (`ImageInfo`) when the node-map layout doesn't fit.
pub fn layout_from_image_info(info: &aravis_port::memory::ImageInfo, payload: usize) -> Layout {
    let pf = PixelFormat::from_code(info.pixel_format);
    let bits = pf.map(|p| p.bits_per_pixel()).unwrap_or(8);
    let p = SinglePartParams {
        width: info.width,
        height: info.height,
        pixel_format_code: Some(info.pixel_format),
        pixel_size_bits: bits,
        bytes_per_pixel: bits.div_ceil(8),
        areascan: true,
        high_speed: false,
        payload_size: payload,
    };
    single_part_layout(&p).unwrap_or_default()
}

fn legacy_from_nodes(r: &Reader<'_>) -> Layout {
    let width = r.int("Width").unwrap_or(0).max(0) as u32;
    let height = r.int("Height").unwrap_or(0).max(0) as u32;
    let bits = r.pixel_format().map(|p| p.bits_per_pixel()).unwrap_or(8);
    let num_aois = r.int("NumAois").unwrap_or(1).max(1) as u32;
    let image_mode = r.en("CameraMode").as_deref() == Some("Image");
    let dc = |n| r.bool(n).unwrap_or(false);
    let mut aoi_heights = Vec::new();
    if image_mode && r.has("AoiSelector") {
        let saved = r.int("AoiSelector");
        for a in 1..=num_aois {
            r.set_int("AoiSelector", a as i64);
            aoi_heights.push(r.int("AoiHeight").unwrap_or(0).max(0) as u32);
        }
        if let Some(s) = saved {
            r.set_int("AoiSelector", s);
        }
    }
    legacy_layout(&LegacyParams {
        width,
        height,
        bytes_per_pixel: bits.div_ceil(8),
        line_pitch: r.int("LinePitch").map(|v| v.max(0) as u32),
        num_aois,
        image_mode,
        dc_enabled: [dc("EnableDC0"), dc("EnableDC1"), dc("EnableDC2")],
        aoi_heights,
        image_mode_aoi_selector: r.int("ImageModeAoiSelector").map(|v| v.max(0) as u32),
    })
}

fn multipart_from_nodes(r: &Reader<'_>) -> Layout {
    let linescan = r.en("DeviceScanType").as_deref() == Some("Linescan");
    if !linescan && r.en("SensorMode").as_deref() == Some("HighSpeed") {
        return Layout::default();
    }
    let saved: Vec<(&str, Option<String>)> = [
        "RegionSelector",
        "ComponentSelector",
        "Scan3dExtractionSelector",
    ]
    .into_iter()
    .map(|n| (n, r.en(n)))
    .collect();

    let mut comps = Vec::new();
    for (region, region_value) in r.entries("RegionSelector") {
        let wanted = if linescan {
            region.contains("Scan3dExtraction")
        } else {
            region.contains("Region")
        };
        if !wanted || !r.set_en("RegionSelector", &region) {
            continue;
        }
        if r.has("RegionMode") && r.en("RegionMode").as_deref() == Some("Off") {
            continue;
        }
        let mut multipeak = 1u32;
        if linescan && r.has("Scan3dExtractionSelector") {
            // Extraction selector entries are named like the region.
            r.set_en("Scan3dExtractionSelector", &region);
            if r.en("Scan3dMultiPeakMode")
                .is_some_and(|m| m.contains("SetFirst"))
            {
                let peaks = r.entries("Scan3dMultiPeakSelector");
                let mut n = 0;
                for (p, _) in &peaks {
                    if r.set_en("Scan3dMultiPeakSelector", p)
                        && r.bool("Scan3dMultiPeakEnable").unwrap_or(false)
                    {
                        n += 1;
                    }
                }
                multipeak = n.max(1);
            }
        }
        for (comp, comp_value) in r.entries("ComponentSelector") {
            if !r.set_en("ComponentSelector", &comp) || !r.bool("ComponentEnable").unwrap_or(false)
            {
                continue;
            }
            let Some(pixel_format) = r.pixel_format() else {
                continue;
            };
            comps.push(MultipartComponent {
                region_value: region_value as u16,
                component_value: comp_value as u16,
                width: r.int("Width").unwrap_or(0).max(0) as u32,
                height: r.int("Height").unwrap_or(0).max(0) as u32,
                offset_x: r.int("OffsetX").unwrap_or(0).max(0) as u32,
                offset_y: r.int("OffsetY").unwrap_or(0).max(0) as u32,
                pixel_format,
                multipeak_parts: multipeak,
            });
        }
    }
    for (n, v) in saved {
        if let Some(v) = v {
            r.set_en(n, &v);
        }
    }
    multipart_layout(&comps)
}

/// PixelNorming per part of `layout`:
/// `NumSubPixel` → scale 1/2^n for every part; else per part the `Scan3dCoordinateScale/Offset`
/// of the extraction whose `Scan3dExtractionSource` equals the part's region ID; else identity.
pub fn build_norming(
    tree: &AppTree,
    dev: &Device,
    meta: &GenicamMeta,
    layout: &Layout,
) -> Vec<PixelNorming> {
    let r = Reader { tree, dev, meta };
    if let Some(n) = r.int("NumSubPixel") {
        return vec![PixelNorming::from_num_subpixel(n.clamp(0, 31) as u32); layout.parts.len()];
    }
    let mut by_source: Vec<(i64, PixelNorming)> = Vec::new();
    if r.has("Scan3dExtractionSelector") {
        let saved = r.en("Scan3dExtractionSelector");
        let all_sources = r.entries("Scan3dExtractionSource");
        for (ext, _) in r.entries("Scan3dExtractionSelector") {
            if !r.set_en("Scan3dExtractionSelector", &ext) {
                continue;
            }
            let src = r
                .en("Scan3dExtractionSource")
                .and_then(|name| all_sources.iter().find(|(n, _)| *n == name).map(|e| e.1))
                .or_else(|| r.int("Scan3dExtractionSource"));
            let (Some(src), Some(scale)) = (src, r.float("Scan3dCoordinateScale")) else {
                continue;
            };
            let offset = r.float("Scan3dCoordinateOffset").unwrap_or(0.0);
            by_source.push((src, PixelNorming::from_scan3d(scale, offset)));
        }
        if let Some(v) = saved {
            r.set_en("Scan3dExtractionSelector", &v);
        }
    }
    if by_source.is_empty() {
        // Single extraction without a selector (e.g. the fake camera's Linescan3D mode).
        if let Some(scale) = r.float("Scan3dCoordinateScale") {
            let n =
                PixelNorming::from_scan3d(scale, r.float("Scan3dCoordinateOffset").unwrap_or(0.0));
            return vec![n; layout.parts.len()];
        }
    }
    layout
        .parts
        .iter()
        .map(|p| {
            by_source
                .iter()
                .find(|(s, _)| *s == i64::from(p.region_id.0))
                .map(|e| e.1)
                .unwrap_or_default()
        })
        .collect()
}
