//! Set / Reset AOI from a rectangle drawn in the image view.
//!
//! The rectangle is relative to the current image, so the current offsets are added. Legacy cameras
//! use `NumAois` / `AoiSelector` (1-based) / `AoiHeight` / `AoiOffsetX|Y`; SFNC cameras switch
//! every other region off and use `Region0`. Offsets are set to 0 before the size grows, because a
//! camera may reject a size that does not fit at the old offset. Plain SFNC cameras without AOI or
//! region selectors are supported (`WidthMax` / `HeightMax` stand in for the sensor size).

use aravis_port::Device;

use crate::apptree::AppTree;
use crate::feature_model::{Value, ValueKind};
use crate::genicam_meta::GenicamMeta;

/// Drawn rectangle in image pixels (any sign of width/height).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AoiRequest {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

/// Device facts the AOI math needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AoiLimits {
    pub sensor_width: i64,
    pub sensor_height: i64,
    pub width_min: i64,
    pub width_inc: i64,
    pub height_inc: i64,
    pub x_inc: i64,
    pub y_inc: i64,
    pub cur_x: i64,
    pub cur_y: i64,
    pub reverse_x: bool,
    pub reverse_y: bool,
}

/// Resulting `(width, height, offset_x, offset_y)`.
pub fn compute(req: AoiRequest, l: &AoiLimits) -> (i64, i64, i64, i64) {
    let (mut x, mut y, mut w, mut h) = (req.x, req.y, req.width, req.height);
    if w < 0 {
        x += w;
        w = -w;
    }
    if h < 0 {
        y += h;
        h = -h;
    }
    let step = |v: i64, inc: i64| if inc > 0 { v / inc * inc } else { v };
    let w = step(w.max(l.width_min), l.width_inc);
    let h = step(h, l.height_inc);

    let mut yo = l.cur_y + y;
    if yo + h >= l.sensor_height {
        yo = (l.sensor_height - h).max(0);
    }
    if l.reverse_y {
        yo = l.sensor_height - yo - h;
    }
    let yo = step(yo, l.y_inc);

    let mut xo = step(x + l.cur_x, l.x_inc);
    if xo + w >= l.sensor_width {
        xo = step(l.sensor_width - w, l.x_inc).max(0);
    }
    if l.reverse_x {
        xo = step(l.sensor_width - xo - w, l.x_inc);
    }
    (w, h, xo, yo)
}

struct Nodes<'a> {
    tree: &'a AppTree,
    dev: &'a Device,
    meta: &'a GenicamMeta,
}

impl Nodes<'_> {
    fn exists(&self, n: &str) -> bool {
        self.meta.get(n).is_some()
    }
    fn first<'n>(&self, a: &'n str, b: &'n str) -> &'n str {
        if self.exists(a) {
            a
        } else {
            b
        }
    }
    fn writable(&self, n: &str) -> bool {
        self.exists(n)
            && matches!(self.meta.access_mode(n), "RW" | "WO")
            && self
                .tree
                .info(self.dev, n)
                .is_ok_and(|i| i.available && !i.locked)
    }
    fn int(&self, n: &str) -> Option<i64> {
        if !self.exists(n) {
            return None;
        }
        match self.tree.read(self.dev, n, ValueKind::Int) {
            Ok(Value::Int(v)) => Some(v),
            _ => None,
        }
    }
    fn bool(&self, n: &str) -> bool {
        self.exists(n)
            && matches!(
                self.tree.read(self.dev, n, ValueKind::Bool),
                Ok(Value::Bool(true))
            )
    }
    /// `(min, inc)` of an integer feature.
    fn bounds(&self, n: &str) -> (i64, i64) {
        let as_int = |v: Option<aravis_port::genicam::Value>| match v {
            Some(aravis_port::genicam::Value::Int(i)) => Some(i),
            _ => None,
        };
        self.tree
            .info(self.dev, n)
            .map(|i| (as_int(i.min).unwrap_or(0), as_int(i.inc).unwrap_or(1)))
            .unwrap_or((0, 1))
    }
    fn set_int(&self, n: &str, v: i64) -> Result<(), String> {
        if !self.writable(n) {
            return Ok(());
        }
        self.tree
            .write(self.dev, n, &Value::Int(v))
            .map_err(|e| format!("{n} = {v}: {e}"))
    }
    fn set_enum(&self, n: &str, v: &str) -> Result<(), String> {
        self.tree
            .write(self.dev, n, &Value::Enum(v.to_string()))
            .map_err(|e| format!("{n} = {v}: {e}"))
    }

    /// One AOI: `NumAois=1, AoiSelector=1`, or (SFNC) every region off, then `Region0` on.
    fn single_region(&self) -> Result<(), String> {
        if self.writable("NumAois") {
            self.set_int("NumAois", 1)?;
        }
        if self.exists("AoiSelector") {
            return self.set_int("AoiSelector", 1);
        }
        if !self.exists("RegionSelector") {
            // Plain SFNC area camera: Width/Height/OffsetX/OffsetY only.
            return if self.exists("Width") && self.exists("OffsetX") {
                Ok(())
            } else {
                Err("Camera doesn't support AOIs or Regions.".into())
            };
        }
        if !self.writable("RegionSelector") {
            return Err("Cannot write RegionSelector.".into());
        }
        let entries: Vec<String> = self
            .tree
            .info(self.dev, "RegionSelector")
            .ok()
            .and_then(|i| i.entries)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.available)
            .map(|e| e.name)
            .collect();
        for e in &entries {
            self.set_enum("RegionSelector", e)?;
            if self.writable("RegionMode") {
                self.set_enum("RegionMode", "Off")?;
            }
        }
        let region0 = entries
            .iter()
            .find(|e| *e == "Region0")
            .or(entries.first())
            .ok_or("RegionSelector has no entries")?;
        self.set_enum("RegionSelector", region0)?;
        if self.writable("RegionMode") {
            self.set_enum("RegionMode", "On")?;
        }
        Ok(())
    }
}

/// Applies `req` (Set AOI) or the full sensor (`None`, Reset AOI). Returns the log line.
pub fn apply(
    tree: &AppTree,
    dev: &Device,
    meta: &GenicamMeta,
    req: Option<AoiRequest>,
) -> Result<String, String> {
    let n = Nodes { tree, dev, meta };
    tree.invalidate();
    let sensor_width = n
        .int("SensorWidth")
        .or_else(|| n.int("WidthMax"))
        .ok_or("SensorWidth not readable")?;
    let sensor_height = n
        .int("SensorHeight")
        .or_else(|| n.int("HeightMax"))
        .ok_or("SensorHeight not readable")?;
    n.single_region()?;
    let off_x = n.first("AoiOffsetX", "OffsetX");
    let off_y = n.first("AoiOffsetY", "OffsetY");
    let height = n.first("AoiHeight", "Height");

    let (w, h, xo, yo) = match req {
        None => (sensor_width, sensor_height, 0, 0),
        Some(req) => {
            let (width_min, width_inc) = n.bounds("Width");
            let limits = AoiLimits {
                sensor_width,
                sensor_height,
                width_min,
                width_inc,
                height_inc: n.bounds(height).1,
                x_inc: n.bounds(off_x).1,
                y_inc: n.bounds(off_y).1,
                cur_x: n.int(off_x).unwrap_or(0),
                cur_y: n.int(off_y).unwrap_or(0),
                reverse_x: n.bool("ReverseX"),
                reverse_y: n.bool("ReverseY"),
            };
            compute(req, &limits)
        }
    };
    n.set_int(off_x, 0)?;
    n.set_int(off_y, 0)?;
    n.set_int("Width", w)?;
    n.set_int(height, h)?;
    n.set_int(off_y, yo)?;
    n.set_int(off_x, xo)?;
    tree.invalidate();
    Ok(match req {
        None => "Reset AOI".to_string(),
        Some(_) => format!("Set AOI x = {xo} y = {yo} width = {w} height = {h}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> AoiLimits {
        AoiLimits {
            sensor_width: 1024,
            sensor_height: 512,
            width_min: 64,
            width_inc: 16,
            height_inc: 1,
            x_inc: 8,
            y_inc: 1,
            cur_x: 100,
            cur_y: 10,
            reverse_x: false,
            reverse_y: false,
        }
    }

    fn req(x: i64, y: i64, width: i64, height: i64) -> AoiRequest {
        AoiRequest {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn relative_to_current_offsets_with_increments() {
        assert_eq!(compute(req(13, 5, 100, 50), &limits()), (96, 50, 112, 15));
    }

    #[test]
    fn negative_size_and_min_width() {
        // x = 50-20 = 30 → +100 = 130 → /8*8 = 128; width 20 → min 64.
        assert_eq!(compute(req(50, 40, -20, -30), &limits()), (64, 30, 128, 20));
    }

    #[test]
    fn clamped_at_sensor_edge_and_reversed() {
        let mut l = limits();
        assert_eq!(compute(req(1000, 500, 128, 100), &l), (128, 100, 896, 412));
        l.reverse_x = true;
        l.reverse_y = true;
        // x: 13+100 → 112; reversed 1024-112-96 = 816. y: 15 → 512-15-50 = 447.
        assert_eq!(compute(req(13, 5, 100, 50), &l), (96, 50, 816, 447));
    }
}
