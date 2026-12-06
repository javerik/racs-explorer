//! Directed line rasterisation and profile sampling.
//!
//! A line is directed (start → end) and must never be normalised: the direction is the
//! sample order of the profile plot.

use crate::norming::PixelNorming;
use crate::view::DataView;

/// Integer pixel position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// Directed line from `start` to `end`, both endpoints inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Line {
    pub start: Point,
    pub end: Point,
}

/// Integer division rounding half away from zero; `d > 0`.
pub fn div_round(n: i64, d: i64) -> i64 {
    if n >= 0 {
        (n + d / 2) / d
    } else {
        -((-n + d / 2) / d)
    }
}

impl Line {
    pub const fn new(start: Point, end: Point) -> Self {
        Self { start, end }
    }

    /// False for lines with negative coordinates (e.g. never-set settings values).
    pub fn is_valid(&self) -> bool {
        self.start.x >= 0 && self.start.y >= 0 && self.end.x >= 0 && self.end.y >= 0
    }

    /// Pixels visited, both endpoints included.
    pub fn count(&self) -> usize {
        let dx = (i64::from(self.end.x) - i64::from(self.start.x)).abs();
        let dy = (i64::from(self.end.y) - i64::from(self.start.y)).abs();
        dx.max(dy) as usize + 1
    }

    /// True when y is the driving axis (|dy| ≥ |dx|).
    pub fn y_major(&self) -> bool {
        (i64::from(self.end.y) - i64::from(self.start.y)).abs()
            >= (i64::from(self.end.x) - i64::from(self.start.x)).abs()
    }

    /// The i-th pixel of the walk, `0 ≤ i < count()`. The driving axis advances exactly one
    /// pixel per step, the other axis rounds half away from zero (Bresenham-equivalent).
    pub fn point_at(&self, i: usize) -> Point {
        let dx = i64::from(self.end.x) - i64::from(self.start.x);
        let dy = i64::from(self.end.y) - i64::from(self.start.y);
        let n = dx.abs().max(dy.abs());
        if n == 0 {
            return self.start;
        }
        let i = i as i64;
        Point::new(
            (i64::from(self.start.x) + div_round(dx * i, n)) as i32,
            (i64::from(self.start.y) + div_round(dy * i, n)) as i32,
        )
    }

    /// All pixels of the walk in order.
    pub fn points(&self) -> impl Iterator<Item = Point> + '_ {
        (0..self.count()).map(|i| self.point_at(i))
    }

    /// Clamps both endpoints into `[0,w-1]×[0,h-1]` individually (keeps the direction).
    pub fn clamp_to_size(&self, w: i32, h: i32) -> Line {
        if w <= 0 || h <= 0 {
            return *self;
        }
        let c = |p: Point| Point::new(p.x.clamp(0, w - 1), p.y.clamp(0, h - 1));
        Line::new(c(self.start), c(self.end))
    }

    /// Brings a line back inside a `w×h` image after a size change: translate as a whole while
    /// it fits, clamp the endpoints only when it is longer than the image, never collapse to a
    /// single point.
    pub fn fit_to_size(&self, w: i32, h: i32) -> Line {
        if w <= 0 || h <= 0 {
            return *self;
        }
        let (max_x, max_y) = (w - 1, h - 1);
        let (mut a, mut b) = (self.start, self.end);
        let (x_lo, x_hi) = (a.x.min(b.x), a.x.max(b.x));
        let (y_lo, y_hi) = (a.y.min(b.y), a.y.max(b.y));
        let mut tx = 0;
        let mut ty = 0;
        if x_hi - x_lo <= max_x {
            if x_lo < 0 {
                tx = -x_lo;
            } else if x_hi > max_x {
                tx = max_x - x_hi;
            }
        }
        if y_hi - y_lo <= max_y {
            if y_lo < 0 {
                ty = -y_lo;
            } else if y_hi > max_y {
                ty = max_y - y_hi;
            }
        }
        a = Point::new((a.x + tx).clamp(0, max_x), (a.y + ty).clamp(0, max_y));
        b = Point::new((b.x + tx).clamp(0, max_x), (b.y + ty).clamp(0, max_y));
        if a == b {
            if a.x < max_x {
                b.x = a.x + 1;
            } else if a.x > 0 {
                b.x = a.x - 1;
            } else if a.y < max_y {
                b.y = a.y + 1;
            } else if a.y > 0 {
                b.y = a.y - 1;
            }
        }
        Line::new(a, b)
    }
}

/// Profile sampling errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    #[error("view has no data")]
    InvalidData,
    #[error("line is invalid or shorter than two pixels")]
    InvalidRect,
}

/// Profile sampling options (LinePlot toolbar).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ProfileOptions {
    /// Absolute x (pixel coordinate on the driving axis) instead of relative position/distance.
    pub absolute: bool,
    /// Drop zero values.
    pub no_zeros: bool,
    /// `Some` → pixel units via norming (`[pixel]`), `None` → raw values.
    pub norming: Option<PixelNorming>,
}

/// One sampled point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfilePoint {
    /// Plot x (see [`ProfileOptions::absolute`]).
    pub x: f64,
    /// Plot y: raw value or normed z.
    pub z: f64,
    /// Pixel the sample came from.
    pub pixel: Point,
    /// Raw value.
    pub raw: u16,
}

/// Samples `line` (clamped locally to the view) from `view`.
///
/// * raw, relative: x = step index (counted also for dropped zeros);
/// * raw, absolute: x = coordinate on the driving axis;
/// * normed, relative: x = Euclidean pixel distance from the start pixel;
/// * normed, absolute: x = coordinate on the driving axis.
///
/// Normed zeros (when kept) are normed too, so raw and normed values never mix.
pub fn sample_profile(
    view: &DataView<'_>,
    line: &Line,
    opts: &ProfileOptions,
) -> Result<Vec<ProfilePoint>, ProfileError> {
    let (w, h) = (view.width(), view.height());
    if w == 0 || h == 0 {
        return Err(ProfileError::InvalidData);
    }
    if !line.is_valid() {
        return Err(ProfileError::InvalidRect);
    }
    let line = line.clamp_to_size(w as i32, h as i32);
    let n = line.count();
    if n <= 1 {
        return Err(ProfileError::InvalidRect);
    }
    let y_major = line.y_major();
    let mut out = Vec::with_capacity(n);
    for (i, p) in line.points().enumerate() {
        let raw = view.get(p.x as usize, p.y as usize).unwrap_or(0);
        if opts.no_zeros && raw == 0 {
            continue;
        }
        let axis = f64::from(if y_major { p.y } else { p.x });
        let (x, z) = match opts.norming {
            Some(nm) => {
                let x = if opts.absolute {
                    axis
                } else {
                    let dx = f64::from(p.x - line.start.x);
                    let dy = f64::from(p.y - line.start.y);
                    (dx * dx + dy * dy).sqrt()
                };
                (x, nm.z(f64::from(raw)))
            }
            None => (if opts.absolute { axis } else { i as f64 }, f64::from(raw)),
        };
        out.push(ProfilePoint {
            x,
            z,
            pixel: p,
            raw,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(ax: i32, ay: i32, bx: i32, by: i32) -> Line {
        Line::new(Point::new(ax, ay), Point::new(bx, by))
    }

    #[test]
    fn div_round_half_away() {
        assert_eq!(div_round(5, 2), 3);
        assert_eq!(div_round(-5, 2), -3);
        assert_eq!(div_round(4, 3), 1);
        assert_eq!(div_round(-4, 3), -1);
        assert_eq!(div_round(0, 7), 0);
    }

    #[test]
    fn walk_x_major() {
        let line = l(0, 0, 4, 2);
        assert_eq!(line.count(), 5);
        assert!(!line.y_major());
        let pts: Vec<_> = line.points().map(|p| (p.x, p.y)).collect();
        // y = round_half_away(2*i/4): 0, 0.5→1, 1, 1.5→2, 2
        assert_eq!(pts, vec![(0, 0), (1, 1), (2, 1), (3, 2), (4, 2)]);
    }

    #[test]
    fn walk_directed_reverse() {
        let line = l(4, 2, 0, 0);
        let pts: Vec<_> = line.points().map(|p| (p.x, p.y)).collect();
        // -0.5 → -1 (away from zero): start at the given end, mirrored rounding
        assert_eq!(pts, vec![(4, 2), (3, 1), (2, 1), (1, 0), (0, 0)]);
    }

    #[test]
    fn walk_y_major_and_degenerate() {
        let line = l(1, 0, 2, 3);
        assert!(line.y_major());
        let pts: Vec<_> = line.points().map(|p| (p.x, p.y)).collect();
        assert_eq!(pts, vec![(1, 0), (1, 1), (2, 2), (2, 3)]);
        let dot = l(3, 3, 3, 3);
        assert_eq!(dot.count(), 1);
        assert_eq!(dot.point_at(0), Point::new(3, 3));
        // 45° counts as y-major
        assert!(l(0, 0, 3, 3).y_major());
    }

    #[test]
    fn large_coordinates_do_not_overflow() {
        let line = l(0, 0, 65535, 65534);
        assert_eq!(line.point_at(65535), Point::new(65535, 65534));
    }

    #[test]
    fn clamp_and_fit() {
        assert_eq!(l(-1, 5, 20, 2).clamp_to_size(10, 4), l(0, 3, 9, 2));
        // translated as a whole, direction kept
        assert_eq!(l(12, 1, 8, 2).fit_to_size(10, 4), l(9, 1, 5, 2));
        // longer than the image → clamp endpoints
        assert_eq!(l(0, 0, 20, 0).fit_to_size(10, 4), l(0, 0, 9, 0));
        // collapse prevention
        assert_eq!(l(15, 0, 15, 0).fit_to_size(10, 4), l(9, 0, 8, 0));
        assert!(!l(-1, 0, 2, 2).is_valid());
    }

    fn view() -> DataView<'static> {
        // 4x3 image, value = 10*y + x, with a zero at (2,0)
        let mut d: Vec<u16> = (0..3)
            .flat_map(|y| (0..4).map(move |x| 10 * y + x))
            .collect();
        d[2] = 0;
        DataView::from_u16(d, 4, 3)
    }

    #[test]
    fn profile_raw() {
        let v = view();
        let opts = ProfileOptions::default();
        let p = sample_profile(&v, &l(0, 0, 3, 0), &opts).unwrap();
        let xy: Vec<_> = p.iter().map(|p| (p.x, p.z)).collect();
        assert_eq!(xy, vec![(0.0, 0.0), (1.0, 1.0), (2.0, 0.0), (3.0, 3.0)]);

        let nz = ProfileOptions {
            no_zeros: true,
            ..opts
        };
        let p = sample_profile(&v, &l(0, 0, 3, 0), &nz).unwrap();
        let xy: Vec<_> = p.iter().map(|p| (p.x, p.z)).collect();
        // relative position keeps counting across dropped zeros
        assert_eq!(xy, vec![(1.0, 1.0), (3.0, 3.0)]);

        let abs = ProfileOptions {
            absolute: true,
            ..opts
        };
        let p = sample_profile(&v, &l(1, 2, 1, 0), &abs).unwrap();
        let xy: Vec<_> = p.iter().map(|p| (p.x, p.z)).collect();
        assert_eq!(xy, vec![(2.0, 21.0), (1.0, 11.0), (0.0, 1.0)]);
    }

    #[test]
    fn profile_normed() {
        let v = view();
        let opts = ProfileOptions {
            norming: Some(PixelNorming::from_scan3d(0.5, 1.0)),
            ..Default::default()
        };
        let p = sample_profile(&v, &l(0, 0, 2, 2), &opts).unwrap();
        assert_eq!(p.len(), 3);
        assert!((p[2].x - 8f64.sqrt()).abs() < 1e-12);
        assert_eq!(p[2].z, 22.0 * 0.5 + 1.0);
    }

    #[test]
    fn profile_errors_and_clamp() {
        let v = view();
        let o = ProfileOptions::default();
        assert_eq!(
            sample_profile(&v, &l(-1, 0, 2, 0), &o),
            Err(ProfileError::InvalidRect)
        );
        assert_eq!(
            sample_profile(&v, &l(1, 1, 1, 1), &o),
            Err(ProfileError::InvalidRect)
        );
        let p = sample_profile(&v, &l(0, 1, 100, 1), &o).unwrap();
        assert_eq!(p.len(), 4);
        let empty = DataView::from_u16(vec![], 0, 0);
        assert_eq!(
            sample_profile(&empty, &l(0, 0, 1, 0), &o),
            Err(ProfileError::InvalidData)
        );
    }
}
