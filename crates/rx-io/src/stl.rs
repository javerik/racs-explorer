//! Binary STL export of a range map.
//!
//! Layout (all little-endian):
//! - 80-byte header: [`HEADER_TEXT`] (never starts with `"solid"`, which marks ASCII files),
//!   zero padded;
//! - `u32` triangle count;
//! - per triangle: normal `[f32; 3]`, three vertices `[f32; 3]`, `u16` attribute = 0 (50 bytes).
//!
//! Every grid cell with corners `A=(x,y)`, `B=(x+1,y)`, `C=(x,y+1)`, `D=(x+1,y+1)` yields up to
//! two triangles, `A-B-C` and `B-D-C`; each is emitted only when its three raw values are non-zero
//! (zero = invalid). A cell with four valid pixels gives two triangles.
//!
//! The normal is `(A-B) x (A-C)` normalised and flipped so that `z >= 0`; a degenerate triangle
//! gets a zero normal instead of NaN.
//!
//! Each triangle maps its own three pixels.
//!
//! Vertex coordinates come from a [`PointMapping`]; [`crate::pixel_mapping`] gives pixel units
//! (x, y, raw), the M7 metric calibration plugs in a closure returning mm.

use std::io::Write;
use std::path::Path;

use crate::{Image16, PointMapping, Result};

/// Text at the start of the 80-byte header.
pub const HEADER_TEXT: &[u8] = b"racs-explorer binary STL";

/// Size in bytes of one triangle record.
pub const TRIANGLE_SIZE: usize = 50;

/// Iterates the pixel triples of all valid triangles in file order.
fn triangles(img: Image16<'_>) -> impl Iterator<Item = [(u32, u32); 3]> + '_ {
    let (w, h) = (img.width, img.height);
    (0..h.saturating_sub(1)).flat_map(move |y| {
        (0..w.saturating_sub(1)).flat_map(move |x| {
            let a = (x, y);
            let b = (x + 1, y);
            let c = (x, y + 1);
            let d = (x + 1, y + 1);
            let valid = move |t: &[(u32, u32); 3]| t.iter().all(|&(px, py)| img.at(px, py) != 0);
            [[a, b, c], [b, d, c]].into_iter().filter(valid)
        })
    })
}

/// Number of triangles [`write_stl`] would write for `img`.
pub fn triangle_count(img: Image16<'_>) -> Result<u32> {
    img.validate()?;
    Ok(triangles(img).count() as u32)
}

/// Unit normal of `(a-b) x (a-c)`, flipped to `z >= 0`; zero for degenerate triangles.
pub fn normal(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let p = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let q = [a[0] - c[0], a[1] - c[1], a[2] - c[2]];
    let n = [
        p[1] * q[2] - p[2] * q[1],
        p[2] * q[0] - p[0] * q[2],
        p[0] * q[1] - p[1] * q[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len == 0.0 || !len.is_finite() {
        return [0.0; 3];
    }
    let s = if n[2] < 0.0 { -len } else { len };
    [n[0] / s, n[1] / s, n[2] / s]
}

fn put_vec3(buf: &mut Vec<u8>, v: [f64; 3]) {
    for c in v {
        buf.extend_from_slice(&(c as f32).to_le_bytes());
    }
}

/// Writes a binary STL of `img` with vertices from `mapping`; returns the triangle count.
pub fn write_stl<W: Write>(mut w: W, img: Image16<'_>, mapping: &impl PointMapping) -> Result<u32> {
    let count = triangle_count(img)?;
    let mut header = [0u8; 80];
    header[..HEADER_TEXT.len()].copy_from_slice(HEADER_TEXT);
    w.write_all(&header)?;
    w.write_all(&count.to_le_bytes())?;

    let mut rec = Vec::with_capacity(TRIANGLE_SIZE);
    for tri in triangles(img) {
        let [a, b, c] = tri.map(|(x, y)| mapping.map(x, y, img.at(x, y)));
        rec.clear();
        put_vec3(&mut rec, normal(a, b, c));
        put_vec3(&mut rec, a);
        put_vec3(&mut rec, b);
        put_vec3(&mut rec, c);
        rec.extend_from_slice(&0u16.to_le_bytes());
        w.write_all(&rec)?;
    }
    w.flush()?;
    Ok(count)
}

/// Saves a binary STL file, see [`write_stl`].
pub fn save_stl(path: &Path, img: Image16<'_>, mapping: &impl PointMapping) -> Result<u32> {
    write_stl(crate::create(path)?, img, mapping)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pixel_mapping;

    fn f32s(bytes: &[u8]) -> Vec<f32> {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect()
    }

    fn write(img: Image16<'_>) -> (Vec<u8>, u32) {
        let mut out = Vec::new();
        let n = write_stl(&mut out, img, &pixel_mapping).unwrap();
        (out, n)
    }

    #[test]
    fn full_quad_two_triangles_golden() {
        // 2x2 plane at height 10.
        let data = [10u16, 10, 10, 10];
        let (out, n) = write(Image16 {
            width: 2,
            height: 2,
            data: &data,
        });
        assert_eq!(n, 2);
        assert_eq!(out.len(), 84 + 2 * TRIANGLE_SIZE);
        assert!(out.starts_with(HEADER_TEXT) && !out.starts_with(b"solid"));
        assert!(out[HEADER_TEXT.len()..80].iter().all(|&b| b == 0));
        assert_eq!(u32::from_le_bytes(out[80..84].try_into().unwrap()), 2);

        let t1 = f32s(&out[84..84 + 48]);
        assert_eq!(
            t1,
            [0., 0., 1., 0., 0., 10., 1., 0., 10., 0., 1., 10.] // N, A, B, C
        );
        assert_eq!(&out[84 + 48..84 + 50], &[0, 0]);
        let t2 = f32s(&out[134..134 + 48]);
        // Second triangle uses its own vertices B, D, C (stale-vertex bug fixed).
        assert_eq!(t2, [0., 0., 1., 1., 0., 10., 1., 1., 10., 0., 1., 10.]);
    }

    #[test]
    fn zeros_skip_triangles() {
        // D invalid -> only A-B-C.
        let (_, n) = write(Image16 {
            width: 2,
            height: 2,
            data: &[1, 1, 1, 0],
        });
        assert_eq!(n, 1);
        // A invalid -> only B-D-C.
        let (out, n) = write(Image16 {
            width: 2,
            height: 2,
            data: &[0, 1, 1, 1],
        });
        assert_eq!(n, 1);
        assert_eq!(&f32s(&out[84 + 12..84 + 24]), &[1., 0., 1.]); // first vertex is B
                                                                  // Fully invalid.
        assert_eq!(
            write(Image16 {
                width: 3,
                height: 3,
                data: &[0; 9]
            })
            .1,
            0
        );
    }

    #[test]
    fn count_matches_grid() {
        let data = vec![5u16; 4 * 3];
        let img = Image16 {
            width: 4,
            height: 3,
            data: &data,
        };
        assert_eq!(triangle_count(img).unwrap(), 2 * 3 * 2);
        let (out, n) = write(img);
        assert_eq!(out.len(), 84 + n as usize * TRIANGLE_SIZE);
        // Single row / column: no cells.
        assert_eq!(
            triangle_count(Image16 {
                width: 1,
                height: 3,
                data: &[1, 1, 1]
            })
            .unwrap(),
            0
        );
    }

    #[test]
    fn normal_flipped_up_and_unit() {
        let n = normal([0., 0., 0.], [0., 1., 0.], [1., 0., 1.]);
        assert!(n[2] >= 0.0);
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-12);
        assert_eq!(normal([0.; 3], [0.; 3], [1., 1., 1.]), [0.0; 3]);
    }

    #[test]
    fn mapping_closure_used() {
        let mm =
            |x: u32, y: u32, z: u16| [f64::from(x) * 0.5, f64::from(y) * 0.5, f64::from(z) / 64.0];
        let mut out = Vec::new();
        write_stl(
            &mut out,
            Image16 {
                width: 2,
                height: 2,
                data: &[64, 64, 64, 64],
            },
            &mm,
        )
        .unwrap();
        assert_eq!(&f32s(&out[84 + 24..84 + 36]), &[0.5, 0., 1.]); // vertex B
    }
}
