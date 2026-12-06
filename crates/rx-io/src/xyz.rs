//! ASCII `.xyz` point cloud export.
//!
//! One point per line, separated by single spaces, `\n` line ends, pixels in row-major order.
//!
//! - **Mapped** ([`write_xyz`]): `x y z` with 3 decimals from a [`PointMapping`]. Pixels with raw
//!   value 0 are invalid: skipped, or written as `NaN <y> NaN` when `export_nan` is set (the y
//!   coordinate is the mapping of `(x, y, 0)`).
//! - **Uncalibrated** ([`write_xyz_raw`]): integer `x y raw` for *every* pixel including zeros,
//!   for images without calibration.

use std::io::Write;
use std::path::Path;

use crate::{ImageRef, PointMapping, Result};

/// Writes mapped `x y z` lines; returns the number of lines written.
pub fn write_xyz<W: Write>(
    w: W,
    img: ImageRef<'_>,
    mapping: &impl PointMapping,
    export_nan: bool,
) -> Result<u64> {
    img.validate()?;
    let mut w = std::io::BufWriter::new(w);
    let mut lines = 0;
    for y in 0..img.height() {
        for x in 0..img.width() {
            let raw = img.at(x, y);
            if raw != 0 {
                let p = mapping.map(x, y, raw);
                writeln!(w, "{:.3} {:.3} {:.3}", p[0], p[1], p[2])?;
            } else if export_nan {
                let p = mapping.map(x, y, 0);
                writeln!(w, "NaN {:.3} NaN", p[1])?;
            } else {
                continue;
            }
            lines += 1;
        }
    }
    w.flush()?;
    Ok(lines)
}

/// Writes uncalibrated integer `x y raw` lines for all pixels; returns the number of lines.
pub fn write_xyz_raw<W: Write>(w: W, img: ImageRef<'_>) -> Result<u64> {
    img.validate()?;
    let mut w = std::io::BufWriter::new(w);
    for y in 0..img.height() {
        for x in 0..img.width() {
            writeln!(w, "{x} {y} {}", img.at(x, y))?;
        }
    }
    w.flush()?;
    Ok(u64::from(img.width()) * u64::from(img.height()))
}

/// Saves a mapped `.xyz` file, see [`write_xyz`].
pub fn save_xyz(
    path: &Path,
    img: ImageRef<'_>,
    mapping: &impl PointMapping,
    export_nan: bool,
) -> Result<u64> {
    write_xyz(std::fs::File::create(path)?, img, mapping, export_nan)
}

/// Saves an uncalibrated `.xyz` file, see [`write_xyz_raw`].
pub fn save_xyz_raw(path: &Path, img: ImageRef<'_>) -> Result<u64> {
    write_xyz_raw(std::fs::File::create(path)?, img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{pixel_mapping, Image16, Image8};

    const DATA: [u16; 4] = [100, 0, 7, 65535];

    fn img() -> ImageRef<'static> {
        ImageRef::U16(Image16 {
            width: 2,
            height: 2,
            data: &DATA,
        })
    }

    fn mm(x: u32, y: u32, z: u16) -> [f64; 3] {
        [
            f64::from(x) * 0.1,
            f64::from(y) * 0.25 + 1.0,
            f64::from(z) / 3.0,
        ]
    }

    fn run(f: impl FnOnce(&mut Vec<u8>) -> Result<u64>) -> (String, u64) {
        let mut out = Vec::new();
        let n = f(&mut out).unwrap();
        (String::from_utf8(out).unwrap(), n)
    }

    #[test]
    fn mapped_skips_zeros() {
        let (s, n) = run(|o| write_xyz(o, img(), &mm, false));
        assert_eq!(n, 3);
        assert_eq!(
            s,
            "0.000 1.000 33.333\n0.000 1.250 2.333\n0.100 1.250 21845.000\n"
        );
    }

    #[test]
    fn mapped_export_nan() {
        let (s, n) = run(|o| write_xyz(o, img(), &mm, true));
        assert_eq!(n, 4);
        assert_eq!(s.lines().nth(1), Some("NaN 1.000 NaN"));
    }

    #[test]
    fn pixel_mapping_three_decimals() {
        let (s, _) = run(|o| write_xyz(o, img(), &pixel_mapping, false));
        assert_eq!(s.lines().next(), Some("0.000 0.000 100.000"));
    }

    #[test]
    fn raw_writes_all_pixels() {
        let (s, n) = run(|o| write_xyz_raw(o, img()));
        assert_eq!(n, 4);
        assert_eq!(s, "0 0 100\n1 0 0\n0 1 7\n1 1 65535\n");
        let (s, _) = run(|o| {
            write_xyz_raw(
                o,
                ImageRef::U8(Image8 {
                    width: 1,
                    height: 1,
                    data: &[255],
                }),
            )
        });
        assert_eq!(s, "0 0 255\n");
    }
}
