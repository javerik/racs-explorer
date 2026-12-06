//! Display range ("window") of the image view: which values map to the first and the last
//! palette colour. Three modes, as in racs-webapp's range control (`ng-racs-core/imaging/range.ts`):
//!
//! * `Full`: the whole value range of the bit depth (`0 ..= 2^depth - 1`).
//! * `Manual`: a fixed `lo ..= hi`, edited by dragging edges / the window over a histogram.
//! * `Auto`: the current image's min ..= max.
//!
//! The histogram behind the control always spans `0 ..= top` in [`HISTOGRAM_BINS`] bins, so the
//! control's scale never moves while the user drags (the old slider rescaled to the data of
//! every frame, which made manual adjustment flicker).

/// Bins of [`histogram`].
pub const HISTOGRAM_BINS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeMode {
    Full,
    Manual,
    #[default]
    Auto,
}

/// Which end of the window a drag holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Lo,
    Hi,
}

/// Largest value of `depth` bits (1..=16).
pub fn top(depth: u8) -> i64 {
    (1i64 << depth.clamp(1, 16)) - 1
}

/// The window in effect: both ends clamped into `0..=top` and at least 1 apart.
pub fn resolve(
    mode: RangeMode,
    manual: (i64, i64),
    data: Option<(u16, u16)>,
    top: i64,
) -> (i64, i64) {
    match mode {
        RangeMode::Full => (0, top),
        RangeMode::Manual => ordered(manual.0, manual.1, top),
        RangeMode::Auto => data.map_or((0, top), |(a, b)| ordered(a.into(), b.into(), top)),
    }
}

fn ordered(lo: i64, hi: i64, top: i64) -> (i64, i64) {
    let (mut a, mut b) = (lo.clamp(0, top), hi.clamp(0, top));
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    if a == b {
        // A flat image still needs a usable step.
        if b < top {
            b += 1;
        } else {
            a -= 1;
        }
    }
    (a, b)
}

/// The value under `frac` (0..1) across the control for `edge`. The `lo` line is drawn at the
/// left of value `lo`, the `hi` line at the right of value `hi`, so the line follows the pointer.
pub fn edge_value(frac: f64, top: i64, edge: Edge) -> i64 {
    let v = (frac.clamp(0.0, 1.0) * (top + 1) as f64).round() as i64;
    match edge {
        Edge::Lo => v,
        Edge::Hi => v - 1,
    }
    .clamp(0, top)
}

/// Moves one edge to `value`, stopping 1 short of the other edge.
pub fn move_edge(win: (i64, i64), edge: Edge, value: i64, top: i64) -> (i64, i64) {
    match edge {
        Edge::Lo => (value.clamp(0, (win.1 - 1).max(0)), win.1),
        Edge::Hi => (win.0, value.clamp((win.0 + 1).min(top), top)),
    }
}

/// Slides the window by `delta`, keeping its width and staying inside `0..=top`.
pub fn shift_window(win: (i64, i64), delta: i64, top: i64) -> (i64, i64) {
    let width = win.1 - win.0;
    let lo = (win.0 + delta).clamp(0, (top - width).max(0));
    (lo, lo + width)
}

/// The edge nearer to `value` (`Lo` on a tie).
pub fn nearest_edge(win: (i64, i64), value: f64) -> Edge {
    if (value - win.0 as f64).abs() <= (value - win.1 as f64).abs() {
        Edge::Lo
    } else {
        Edge::Hi
    }
}

/// Min / max and a [`HISTOGRAM_BINS`]-bin histogram over `0..=top(depth)` in one pass.
/// Zeros are skipped when `include_zeros` is false (invalid range pixels).
pub fn histogram<I: IntoIterator<Item = u16>>(
    values: I,
    depth: u8,
    include_zeros: bool,
) -> (Option<(u16, u16)>, Vec<u32>) {
    let mut hist = vec![0u32; HISTOGRAM_BINS];
    let shift = u32::from(depth.clamp(8, 16)) - 8;
    let mut mm: Option<(u16, u16)> = None;
    for v in values {
        if v == 0 && !include_zeros {
            continue;
        }
        let bin = ((v >> shift) as usize).min(HISTOGRAM_BINS - 1);
        hist[bin] += 1;
        mm = Some(match mm {
            None => (v, v),
            Some((a, b)) => (a.min(v), b.max(v)),
        });
    }
    (mm, hist)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_modes() {
        assert_eq!(top(8), 255);
        assert_eq!(top(12), 4095);
        assert_eq!(
            resolve(RangeMode::Full, (5, 9), Some((1, 2)), 255),
            (0, 255)
        );
        assert_eq!(resolve(RangeMode::Manual, (90, 20), None, 255), (20, 90));
        assert_eq!(
            resolve(RangeMode::Manual, (300, 300), None, 255),
            (254, 255)
        );
        assert_eq!(resolve(RangeMode::Auto, (0, 0), Some((7, 7)), 255), (7, 8));
        assert_eq!(resolve(RangeMode::Auto, (0, 0), None, 4095), (0, 4095));
    }

    #[test]
    fn edges_and_window() {
        assert_eq!(edge_value(0.5, 255, Edge::Lo), 128);
        assert_eq!(edge_value(0.5, 255, Edge::Hi), 127);
        assert_eq!(edge_value(1.5, 255, Edge::Hi), 255);
        assert_eq!(move_edge((10, 20), Edge::Lo, 25, 255), (19, 20));
        assert_eq!(move_edge((10, 20), Edge::Hi, 3, 255), (10, 11));
        assert_eq!(move_edge((10, 20), Edge::Hi, 999, 255), (10, 255));
        assert_eq!(shift_window((10, 20), -50, 255), (0, 10));
        assert_eq!(shift_window((10, 20), 500, 255), (245, 255));
        assert_eq!(nearest_edge((10, 20), 14.0), Edge::Lo);
        assert_eq!(nearest_edge((10, 20), 16.0), Edge::Hi);
    }

    #[test]
    fn histogram_bins() {
        let (mm, h) = histogram([0u16, 1, 255, 255], 8, false);
        assert_eq!(mm, Some((1, 255)));
        assert_eq!((h[0], h[1], h[255]), (0, 1, 2));
        let (mm, h) = histogram([0u16, 4095, 16], 12, true);
        assert_eq!(mm, Some((0, 4095)));
        assert_eq!((h[0], h[1], h[255]), (1, 1, 1));
        assert_eq!(histogram(std::iter::empty(), 16, true).0, None);
    }
}
