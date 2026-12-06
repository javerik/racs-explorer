//! Line / area statistics and whole-image statistics.

use crate::norming::PixelNorming;
use crate::raster::{Line, ProfileError};
use crate::view::DataView;

/// Statistics of a value set. Empty sets yield all zeros.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Stats {
    pub count: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    /// Population standard deviation.
    pub std: f64,
    /// `|max - min|`.
    pub range: f64,
}

impl Stats {
    /// Computes count, min, max, mean, population std and range.
    pub fn of<I: IntoIterator<Item = f64>>(values: I) -> Stats {
        let v: Vec<f64> = values.into_iter().collect();
        if v.is_empty() {
            return Stats::default();
        }
        let n = v.len() as f64;
        let (mut min, mut max, mut sum) = (f64::INFINITY, f64::NEG_INFINITY, 0.0);
        for &x in &v {
            min = min.min(x);
            max = max.max(x);
            sum += x;
        }
        let mean = sum / n;
        let var = v.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / n;
        Stats {
            count: v.len(),
            min,
            max,
            mean,
            std: var.sqrt(),
            range: (max - min).abs(),
        }
    }
}

/// Options for [`line_stats`] / [`rect_stats`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StatsOptions {
    /// Suppress zeros.
    pub no_zeros: bool,
    /// `Some` → statistics of normed z values (`[pixel]`), else raw values.
    pub norming: Option<PixelNorming>,
}

fn prepare(view: &DataView<'_>, line: &Line) -> Result<Line, ProfileError> {
    if view.width() == 0 || view.height() == 0 {
        return Err(ProfileError::InvalidData);
    }
    if !line.is_valid() {
        return Err(ProfileError::InvalidRect);
    }
    Ok(line.clamp_to_size(view.width() as i32, view.height() as i32))
}

fn value(raw: u16, opts: &StatsOptions) -> Option<f64> {
    if opts.no_zeros && raw == 0 {
        return None;
    }
    Some(opts.norming.map_or(f64::from(raw), |n| n.z(f64::from(raw))))
}

/// Statistics along the pixels of a directed line (clamped to the view).
pub fn line_stats(
    view: &DataView<'_>,
    line: &Line,
    opts: &StatsOptions,
) -> Result<Stats, ProfileError> {
    let line = prepare(view, line)?;
    Ok(Stats::of(line.points().filter_map(|p| {
        value(view.get(p.x as usize, p.y as usize).unwrap_or(0), opts)
    })))
}

/// Statistics over the inclusive rectangle spanned by the two corners of `rect` (any
/// direction), clamped to the view.
pub fn rect_stats(
    view: &DataView<'_>,
    rect: &Line,
    opts: &StatsOptions,
) -> Result<Stats, ProfileError> {
    let r = prepare(view, rect)?;
    let (x_lo, x_hi) = (r.start.x.min(r.end.x), r.start.x.max(r.end.x));
    let (y_lo, y_hi) = (r.start.y.min(r.end.y), r.start.y.max(r.end.y));
    Ok(Stats::of((y_lo..=y_hi).flat_map(|y| {
        (x_lo..=x_hi)
            .filter_map(move |x| value(view.get(x as usize, y as usize).unwrap_or(0), opts))
    })))
}

/// Whole-image statistics of a 16-bit view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageStats {
    pub min: u16,
    pub max: u16,
    pub mean: f64,
    /// Population std over all pixels.
    pub std: f64,
    /// Minimum of the column means.
    pub col_mean_min: f64,
    /// Maximum of the column means.
    pub col_mean_max: f64,
    /// Std of the column means around the image mean.
    pub col_mean_std: f64,
}

/// Whole-image statistics of 16-bit views; `None` otherwise or for empty views. Column-mean
/// extremes are kept as `f64`.
pub fn image_stats(view: &DataView<'_>) -> Option<ImageStats> {
    let DataView::U16(v) = view else {
        return None;
    };
    let (w, h) = (v.width, v.height);
    if w == 0 || h == 0 {
        return None;
    }
    let px = |x: usize, y: usize| v.data.get(y * v.stride + x).copied().unwrap_or(0);
    let (mut min, mut max, mut sum) = (u16::MAX, 0u16, 0f64);
    for y in 0..h {
        for x in 0..w {
            let val = px(x, y);
            min = min.min(val);
            max = max.max(val);
            sum += f64::from(val);
        }
    }
    let n = (w * h) as f64;
    let mean = sum / n;
    let (mut var, mut col_var) = (0f64, 0f64);
    let (mut col_min, mut col_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for x in 0..w {
        let mut col = 0f64;
        for y in 0..h {
            let val = f64::from(px(x, y));
            var += (val - mean) * (val - mean);
            col += val;
        }
        col /= h as f64;
        col_min = col_min.min(col);
        col_max = col_max.max(col);
        col_var += (col - mean) * (col - mean);
    }
    Some(ImageStats {
        min,
        max,
        mean,
        std: (var / n).sqrt(),
        col_mean_min: col_min,
        col_mean_max: col_max,
        col_mean_std: (col_var / w as f64).sqrt(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::Point;

    fn l(ax: i32, ay: i32, bx: i32, by: i32) -> Line {
        Line::new(Point::new(ax, ay), Point::new(bx, by))
    }

    #[test]
    fn basic_stats() {
        let s = Stats::of([2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0]);
        assert_eq!(s.count, 8);
        assert_eq!(s.mean, 5.0);
        assert_eq!(s.std, 2.0);
        assert_eq!(s.min, 2.0);
        assert_eq!(s.max, 9.0);
        assert_eq!(s.range, 7.0);
        assert_eq!(Stats::of(std::iter::empty()), Stats::default());
    }

    fn view() -> DataView<'static> {
        // 3x2: [1 0 3; 4 5 6]
        DataView::from_u16(vec![1, 0, 3, 4, 5, 6], 3, 2)
    }

    #[test]
    fn line_and_rect() {
        let v = view();
        let o = StatsOptions::default();
        let s = line_stats(&v, &l(0, 0, 2, 0), &o).unwrap();
        assert_eq!((s.count, s.min, s.max), (3, 0.0, 3.0));
        let nz = StatsOptions {
            no_zeros: true,
            ..o
        };
        let s = line_stats(&v, &l(0, 0, 2, 0), &nz).unwrap();
        assert_eq!((s.count, s.mean), (2, 2.0));

        // rect given bottom-right → top-left
        let s = rect_stats(&v, &l(2, 1, 1, 0), &o).unwrap();
        assert_eq!(s.count, 4);
        assert_eq!(s.mean, 14.0 / 4.0);
        // single pixel rect is fine for statistics
        assert_eq!(rect_stats(&v, &l(1, 1, 1, 1), &o).unwrap().count, 1);
        // clamped
        assert_eq!(rect_stats(&v, &l(0, 0, 50, 50), &o).unwrap().count, 6);

        let normed = StatsOptions {
            norming: Some(PixelNorming::from_scan3d(2.0, 1.0)),
            ..nz
        };
        let s = rect_stats(&v, &l(0, 0, 2, 1), &normed).unwrap();
        assert_eq!(s.count, 5);
        assert_eq!(s.min, 3.0);
        assert_eq!(s.max, 13.0);
        assert!(rect_stats(&v, &l(-1, 0, 1, 1), &o).is_err());
    }

    #[test]
    fn whole_image() {
        let v = view();
        let s = image_stats(&v).unwrap();
        assert_eq!((s.min, s.max), (0, 6));
        assert_eq!(s.mean, 19.0 / 6.0);
        // column means: 2.5, 2.5, 4.5
        assert_eq!(s.col_mean_min, 2.5);
        assert_eq!(s.col_mean_max, 4.5);
        let m = 19.0 / 6.0;
        let exp = (((2.5f64 - m).powi(2) * 2.0 + (4.5f64 - m).powi(2)) / 3.0).sqrt();
        assert!((s.col_mean_std - exp).abs() < 1e-12);
        let payload = [1u8, 2];
        let v8 = DataView::U8(crate::view::View8 {
            data: &payload,
            width: 2,
            height: 1,
            stride: 2,
        });
        assert!(image_stats(&v8).is_none());
    }
}
