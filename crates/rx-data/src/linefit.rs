//! Robust least-squares line fit `y = a·x + b` and detrend.
//!
//! Each iteration fits all remaining points, removes those with |residual| ≥ 5σ and refits, up
//! to 10 times while the accumulated outlier share stays below 10 %. The share uses float
//! division; with integers it would always be 0.

/// Maximum number of refits.
pub const MAX_ITER: u32 = 10;
/// Maximum accumulated outlier share in percent.
pub const MAX_OUTLIER_PERCENT: f64 = 10.0;
/// Outlier threshold in residual standard deviations.
pub const OUTLIER_THRESHOLD_STD: f64 = 5.0;

/// Result of [`fit`].
#[derive(Debug, Clone, PartialEq)]
pub struct LineFit {
    pub slope: f64,
    pub intercept: f64,
    /// Residual std of the last iteration.
    pub residual_std: f64,
    /// Number of refits performed.
    pub iterations: u32,
    /// Accumulated outlier share in percent.
    pub outlier_percent: f64,
    /// Points that survived outlier removal.
    pub inliers: Vec<(f64, f64)>,
}

fn lsq(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    let n = points.len() as f64;
    let (mut sx, mut sy, mut sx2, mut sxy) = (0.0, 0.0, 0.0, 0.0);
    for &(x, y) in points {
        sx += x;
        sy += y;
        sx2 += x * x;
        sxy += x * y;
    }
    let (xm, ym) = (sx / n, sy / n);
    let den = sx2 - xm * sx;
    if den == 0.0 || !den.is_finite() {
        return None;
    }
    let slope = (sxy - ym * sx) / den;
    Some((slope, ym - slope * xm))
}

/// Fits a line to `points`. `None` for fewer than two points or a vertical point set.
pub fn fit(points: &[(f64, f64)]) -> Option<LineFit> {
    if points.len() < 2 {
        return None;
    }
    let mut pts = points.to_vec();
    let mut iterations = 0;
    let mut outlier_percent = 0.0;
    loop {
        let (slope, intercept) = lsq(&pts)?;
        let res: Vec<f64> = pts
            .iter()
            .map(|&(x, y)| y - slope * x - intercept)
            .collect();
        let n = res.len() as f64;
        let mean = res.iter().sum::<f64>() / n;
        let std = (res.iter().map(|r| (r - mean) * (r - mean)).sum::<f64>() / n).sqrt();
        let limit = OUTLIER_THRESHOLD_STD * std;
        // With std == 0 every point lies on the line; the limit 0 would flag all as outliers.
        let keep: Vec<(f64, f64)> = pts
            .iter()
            .zip(&res)
            .filter(|(_, r)| std == 0.0 || r.abs() < limit)
            .map(|(p, _)| *p)
            .collect();
        let num_outliers = pts.len() - keep.len();
        outlier_percent += 100.0 * num_outliers as f64 / pts.len() as f64;
        let input_len = pts.len();
        if keep.len() >= 2 {
            pts = keep;
        }
        if MAX_ITER > iterations
            && MAX_OUTLIER_PERCENT > outlier_percent
            && num_outliers != 0
            && pts.len() < input_len
        {
            iterations += 1;
            continue;
        }
        return Some(LineFit {
            slope,
            intercept,
            residual_std: std,
            iterations,
            outlier_percent,
            inliers: pts,
        });
    }
}

impl LineFit {
    /// `a·x + b`.
    pub fn y_at(&self, x: f64) -> f64 {
        self.slope * x + self.intercept
    }

    /// The fitted line evaluated at the inlier x positions (LinePlot "Linefit" curve).
    pub fn line_points(&self) -> Vec<(f64, f64)> {
        self.inliers
            .iter()
            .map(|&(x, _)| (x, self.y_at(x)))
            .collect()
    }

    /// Detrend: `y - (a·x + b)`, plus `add_mean` when given (usually the profile mean).
    pub fn detrend(&self, points: &[(f64, f64)], add_mean: Option<f64>) -> Vec<(f64, f64)> {
        let m = add_mean.unwrap_or(0.0);
        points
            .iter()
            .map(|&(x, y)| (x, y - self.y_at(x) + m))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_line() {
        let pts: Vec<_> = (0..10).map(|i| (i as f64, 2.0 * i as f64 + 1.0)).collect();
        let f = fit(&pts).unwrap();
        assert!((f.slope - 2.0).abs() < 1e-12);
        assert!((f.intercept - 1.0).abs() < 1e-12);
        assert_eq!(f.iterations, 0);
        assert_eq!(f.inliers.len(), 10);
        assert_eq!(f.outlier_percent, 0.0);
    }

    #[test]
    fn outlier_removed() {
        // gentle noise plus one huge outlier among 100 points (1 % share)
        let mut pts: Vec<_> = (0..100)
            .map(|i| {
                let noise = if i % 2 == 0 { 0.1 } else { -0.1 };
                (i as f64, 0.5 * i as f64 + noise)
            })
            .collect();
        pts[50].1 += 1000.0;
        let f = fit(&pts).unwrap();
        assert!(f.iterations >= 1);
        assert_eq!(f.inliers.len(), 99);
        assert!((f.outlier_percent - 1.0).abs() < 1e-9);
        assert!((f.slope - 0.5).abs() < 1e-3);
    }

    #[test]
    fn degenerate() {
        assert!(fit(&[(1.0, 1.0)]).is_none());
        assert!(fit(&[(1.0, 1.0), (1.0, 2.0)]).is_none());
    }

    #[test]
    fn detrend() {
        let pts = [(0.0, 1.0), (1.0, 4.0), (2.0, 5.0)];
        let f = fit(&pts).unwrap();
        let d = f.detrend(&pts, None);
        let s: f64 = d.iter().map(|p| p.1).sum();
        assert!(s.abs() < 1e-12);
        let dm = f.detrend(&pts, Some(10.0));
        assert!((dm[0].1 - d[0].1 - 10.0).abs() < 1e-12);
        assert_eq!(f.line_points().len(), 3);
    }
}
