#![forbid(unsafe_code)]
//! File formats: TIFF, STL, XYZ, BIN, CSV/JSON profiles, GenDC, .cfg.
//!
//! The crate is pure Rust and has no dependency on the other workspace crates: every module takes
//! small borrowed input types defined here ([`Image8`], [`Image16`], [`profile_export::Profile`]),
//! so callers convert from their own buffers without copying.
//!
//! Every writer comes in two flavours: one that writes into any `std::io::Write` (used by the unit
//! tests and handy for in-memory buffers) and a `save_*` convenience that creates a file.
//!
//! See docs/architecture.md and docs/roadmap.md.

pub mod bin;
pub mod cfg;
pub mod gendc;
pub mod profile_export;
pub mod stl;
pub mod tiff_io;
pub mod xyz;

use std::path::PathBuf;

/// Errors of all rx-io readers and writers.
#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TIFF error: {0}")]
    Tiff(#[from] tiff::TiffError),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// The image buffer is smaller than `width * height`, or the dimensions are zero / too large.
    #[error("invalid image dimensions {width}x{height} for a buffer of {len} pixels")]
    BadDimensions { width: u32, height: u32, len: usize },
    /// The file is valid but uses a layout this crate does not handle (e.g. RGB TIFF).
    #[error("unsupported format: {0}")]
    Unsupported(String),
    /// The file content is malformed.
    #[error("parse error in {path:?} line {line}: {msg}")]
    Parse {
        path: Option<PathBuf>,
        line: usize,
        msg: String,
    },
}

/// Result alias for rx-io.
pub type Result<T> = std::result::Result<T, IoError>;

/// A borrowed, tightly packed (row stride = width) 8-bit grayscale image.
#[derive(Debug, Clone, Copy)]
pub struct Image8<'a> {
    pub width: u32,
    pub height: u32,
    pub data: &'a [u8],
}

/// A borrowed, tightly packed (row stride = width) 16-bit image or range map.
#[derive(Debug, Clone, Copy)]
pub struct Image16<'a> {
    pub width: u32,
    pub height: u32,
    pub data: &'a [u16],
}

/// A borrowed 8- or 16-bit image.
#[derive(Debug, Clone, Copy)]
pub enum ImageRef<'a> {
    U8(Image8<'a>),
    U16(Image16<'a>),
}

impl ImageRef<'_> {
    pub fn width(&self) -> u32 {
        match self {
            ImageRef::U8(i) => i.width,
            ImageRef::U16(i) => i.width,
        }
    }

    pub fn height(&self) -> u32 {
        match self {
            ImageRef::U8(i) => i.height,
            ImageRef::U16(i) => i.height,
        }
    }

    /// Validates the dimensions against the buffer length.
    pub fn validate(&self) -> Result<()> {
        match self {
            ImageRef::U8(i) => i.validate(),
            ImageRef::U16(i) => i.validate(),
        }
    }

    /// Raw value at (x, y), 8-bit values widened; caller guarantees bounds.
    #[inline]
    fn at(&self, x: u32, y: u32) -> u16 {
        match self {
            ImageRef::U8(i) => u16::from(i.data[y as usize * i.width as usize + x as usize]),
            ImageRef::U16(i) => i.at(x, y),
        }
    }
}

/// Checks that `len >= width * height` and both dimensions are non-zero; returns the pixel count.
fn check_dims(width: u32, height: u32, len: usize) -> Result<usize> {
    let n = (width as usize)
        .checked_mul(height as usize)
        .filter(|&n| n > 0 && n <= len);
    n.ok_or(IoError::BadDimensions { width, height, len })
}

impl Image8<'_> {
    /// Validates the dimensions against the buffer length.
    pub fn validate(&self) -> Result<()> {
        check_dims(self.width, self.height, self.data.len()).map(|_| ())
    }
}

impl Image16<'_> {
    /// Validates the dimensions against the buffer length.
    pub fn validate(&self) -> Result<()> {
        check_dims(self.width, self.height, self.data.len()).map(|_| ())
    }

    /// Pixel at (x, y); caller guarantees bounds.
    #[inline]
    fn at(&self, x: u32, y: u32) -> u16 {
        self.data[y as usize * self.width as usize + x as usize]
    }
}

/// Maps a pixel (column, row, raw value) to a 3D point. Used by the STL and XYZ writers so the
/// metric (mm) conversion of M7 can be plugged in; [`pixel_mapping`] is the uncalibrated identity.
pub trait PointMapping {
    fn map(&self, x: u32, y: u32, raw: u16) -> [f64; 3];
}

impl<F: Fn(u32, u32, u16) -> [f64; 3]> PointMapping for F {
    fn map(&self, x: u32, y: u32, raw: u16) -> [f64; 3] {
        self(x, y, raw)
    }
}

/// Identity mapping: `(x, y, raw) -> [x, y, raw]` in pixel / raw units.
pub fn pixel_mapping(x: u32, y: u32, raw: u16) -> [f64; 3] {
    [f64::from(x), f64::from(y), f64::from(raw)]
}

/// Creates a buffered file writer.
fn create(path: &std::path::Path) -> Result<std::io::BufWriter<std::fs::File>> {
    Ok(std::io::BufWriter::new(std::fs::File::create(path)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dims_checked() {
        assert!(Image8 {
            width: 2,
            height: 2,
            data: &[0; 4]
        }
        .validate()
        .is_ok());
        assert!(Image8 {
            width: 2,
            height: 3,
            data: &[0; 4]
        }
        .validate()
        .is_err());
        assert!(Image16 {
            width: 0,
            height: 3,
            data: &[0; 4]
        }
        .validate()
        .is_err());
    }

    #[test]
    fn closure_is_mapping() {
        let m = |x: u32, y: u32, z: u16| [f64::from(x) * 2.0, f64::from(y), f64::from(z)];
        assert_eq!(m.map(1, 2, 3), [2.0, 2.0, 3.0]);
        assert_eq!(pixel_mapping.map(1, 2, 3), [1.0, 2.0, 3.0]);
    }
}
