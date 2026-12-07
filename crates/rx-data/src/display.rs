//! Display-rate bookkeeping for the stream bar: frames shown per second, the screen refresh
//! rate estimated from the GUI's repaint intervals, and whether the display rate is bounded by
//! that refresh rate (a 60 Hz monitor shows at most 60 of a 98 FPS stream; the rest are skipped
//! on purpose, newest frame wins).
//!
//! Times are seconds on any monotonic clock, so the logic is testable without `Instant`.

/// Length of one measuring window in seconds.
pub const WINDOW: f64 = 1.0;
/// Fewer repaints than this in a window give no refresh estimate (the GUI was idle).
const MIN_PAINTS: usize = 10;

#[derive(Debug, Clone, Default)]
pub struct DisplayRate {
    window_start: Option<f64>,
    shown_at_start: u64,
    last_paint: Option<f64>,
    intervals: Vec<f64>,
    rate: f64,
    refresh_hz: Option<f64>,
}

impl DisplayRate {
    /// Call on every repaint with the number of frames shown so far.
    pub fn paint(&mut self, now: f64, shown: u64) {
        if let Some(last) = self.last_paint.replace(now) {
            self.intervals.push(now - last);
        }
        let Some(start) = self.window_start else {
            self.window_start = Some(now);
            self.shown_at_start = shown;
            return;
        };
        let span = now - start;
        if span < WINDOW {
            return;
        }
        self.rate = shown.saturating_sub(self.shown_at_start) as f64 / span;
        self.refresh_hz = median(&mut self.intervals)
            .filter(|_| self.intervals.len() >= MIN_PAINTS)
            .filter(|m| *m > 0.0)
            .map(|m| 1.0 / m);
        self.intervals.clear();
        self.window_start = Some(now);
        self.shown_at_start = shown;
    }

    /// Frames shown per second over the last window.
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Repaints per second while the GUI repainted continuously (≈ the screen refresh rate).
    pub fn refresh_hz(&self) -> Option<f64> {
        self.refresh_hz
    }

    /// The refresh rate, when it is what bounds the display rate below `camera_fps`.
    pub fn limit(&self, camera_fps: f64) -> Option<f64> {
        limited_by_refresh(self.rate, camera_fps, self.refresh_hz)
    }
}

/// `Some(refresh)` when the camera delivers clearly more frames than are shown and the display
/// runs close to the refresh rate: the screen, not the application, is the limit.
pub fn limited_by_refresh(
    display_fps: f64,
    camera_fps: f64,
    refresh_hz: Option<f64>,
) -> Option<f64> {
    let refresh = refresh_hz?;
    let skipping = camera_fps > display_fps * 1.05 + 1.0;
    let at_refresh = display_fps >= refresh * 0.85;
    (skipping && at_refresh).then_some(refresh)
}

fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len() / 2])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Repaints every `period` s for `secs` s, one new frame each `every`-th repaint.
    fn run(d: &mut DisplayRate, period: f64, secs: f64, every: u64) {
        let mut shown = 0;
        let mut i = 0u64;
        while (i as f64) * period <= secs {
            if i.is_multiple_of(every) {
                shown += 1;
            }
            d.paint(i as f64 * period, shown);
            i += 1;
        }
    }

    #[test]
    fn rate_and_refresh_at_60_hz() {
        let mut d = DisplayRate::default();
        run(&mut d, 1.0 / 60.0, 2.5, 1);
        assert!((d.rate() - 60.0).abs() < 1.5, "{}", d.rate());
        assert!((d.refresh_hz().unwrap() - 60.0).abs() < 0.5);
        // A 98 FPS camera on a 60 Hz screen: limited by the screen.
        assert!(d.limit(98.0).is_some());
        // The camera is not faster than the display: no limit to report.
        assert_eq!(d.limit(60.0), None);
    }

    #[test]
    fn slow_rendering_is_not_blamed_on_the_screen() {
        let mut d = DisplayRate::default();
        // Repaints at 60 Hz, but only every third shows a new frame (20 fps).
        run(&mut d, 1.0 / 60.0, 2.5, 3);
        assert!((d.rate() - 20.0).abs() < 1.0, "{}", d.rate());
        assert_eq!(d.limit(98.0), None);
    }

    #[test]
    fn idle_gui_gives_no_refresh_estimate() {
        let mut d = DisplayRate::default();
        run(&mut d, 0.5, 3.0, 1);
        assert_eq!(d.refresh_hz(), None);
        assert_eq!(d.limit(98.0), None);
    }

    #[test]
    fn limit_rule() {
        assert_eq!(limited_by_refresh(56.0, 98.0, Some(60.0)), Some(60.0));
        assert_eq!(limited_by_refresh(56.0, 57.0, Some(60.0)), None);
        assert_eq!(limited_by_refresh(30.0, 98.0, Some(60.0)), None);
        assert_eq!(limited_by_refresh(56.0, 98.0, None), None);
    }
}
