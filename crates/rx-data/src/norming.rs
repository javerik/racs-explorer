//! PixelNorming: raw grey/range value → pixel units, `z = g·scale + offset`.
//!
//! Scale/offset come either from `NumSubPixel` (scale = 1/2^n, offset 0) or from
//! `Scan3dCoordinateScale` / `Scan3dCoordinateOffset` of the extraction whose
//! `Scan3dExtractionSource` matches the region (the lookup itself lives in rx-camera).

/// Linear range norming.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelNorming {
    pub scale: f64,
    pub offset: f64,
}

impl Default for PixelNorming {
    /// Identity (scale 1, offset 0), the default before the device is read.
    fn default() -> Self {
        Self {
            scale: 1.0,
            offset: 0.0,
        }
    }
}

impl PixelNorming {
    /// From `NumSubPixel`: scale = 1 / 2^n, offset 0.
    pub fn from_num_subpixel(n: u32) -> Self {
        Self {
            scale: 1.0 / f64::from(1u32 << n.min(31)),
            offset: 0.0,
        }
    }

    /// From `Scan3dCoordinateScale` / `Scan3dCoordinateOffset`.
    pub fn from_scan3d(scale: f64, offset: f64) -> Self {
        Self { scale, offset }
    }

    /// `z = g·scale + offset`.
    pub fn z(&self, g: f64) -> f64 {
        g * self.scale + self.offset
    }

    /// `(u, v, z)` with u/v unchanged.
    pub fn to_pixel_unit(&self, u: f64, v: f64, g: f64) -> [f64; 3] {
        [u, v, self.z(g)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subpixel() {
        let n = PixelNorming::from_num_subpixel(4);
        assert_eq!(n.scale, 1.0 / 16.0);
        assert_eq!(n.z(32.0), 2.0);
        assert_eq!(PixelNorming::from_num_subpixel(0).z(5.0), 5.0);
    }

    #[test]
    fn scan3d() {
        let n = PixelNorming::from_scan3d(0.5, 10.0);
        assert_eq!(n.z(4.0), 12.0);
        assert_eq!(n.to_pixel_unit(1.0, 2.0, 4.0), [1.0, 2.0, 12.0]);
        assert_eq!(PixelNorming::default().z(7.0), 7.0);
    }
}
