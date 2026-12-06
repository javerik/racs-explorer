//! Statistics view: Mean, Minimum, Maximum, Std
//! Deviation, Range and Count of a line or rectangle on the active part.
//!
//! Used standalone (dock with its own buttons) or embedded in a [`crate::lineplot::LinePlot`]
//! (fields only, options mirrored from the plot).

use rx_data::norming::PixelNorming;
use rx_data::raster::{sample_profile, Line, ProfileOptions};
use rx_data::stats::{line_stats, rect_stats, Stats, StatsOptions};
use rx_data::view::DataView;

use crate::lineplot::{process_points, PlotMode};
use crate::settings::widgets;
use crate::{icons, theme};

/// Region the statistics are computed over. The draw mode at creation decides the variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsShape {
    /// Pixels along a directed line.
    Line(Line),
    /// Inclusive rectangle spanned by two corners (any direction).
    Rect(Line),
}

/// Statistics view options (buttons).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StatsSettings {
    /// Suppress Zeros.
    pub no_zeros: bool,
    /// `[pixel]`: statistics of normed values (PixelNorming).
    pub pixel_unit: bool,
    /// Fit: statistics of the fitted line instead of the raw profile (line mode only).
    pub fit: bool,
    /// AutoUpdate: the caller recomputes on every new frame.
    pub auto_update: bool,
    /// Show Region: the caller draws the shape in the image view.
    pub show_region: bool,
}

/// Statistics view state.
pub struct StatsView {
    pub settings: StatsSettings,
    pub shape: StatsShape,
    /// DTrend mirrored from an embedding LinePlot (no own button).
    pub dtrend: bool,
    result: Option<Stats>,
    /// Whether `result` was computed in pixel units (decides the number format).
    result_pixel_unit: bool,
    error: Option<String>,
}

impl StatsView {
    pub fn new(shape: StatsShape, settings: StatsSettings) -> Self {
        Self {
            settings,
            shape,
            dtrend: false,
            result: None,
            result_pixel_unit: false,
            error: None,
        }
    }

    #[cfg(test)]
    /// Last result, `None` before the first successful update.
    pub fn stats(&self) -> Option<&Stats> {
        self.result.as_ref()
    }

    /// Recompute from the active part (caller decides when).
    pub fn update(&mut self, view: &DataView<'_>, norming: PixelNorming) {
        let s = &self.settings;
        let norming = s.pixel_unit.then_some(norming);
        let mode = if self.dtrend {
            PlotMode::DTrend
        } else if s.fit {
            PlotMode::Linefit
        } else {
            PlotMode::Raw
        };
        let result = match self.shape {
            StatsShape::Line(line) if mode != PlotMode::Raw => {
                let opts = ProfileOptions {
                    absolute: false,
                    no_zeros: s.no_zeros,
                    norming,
                };
                sample_profile(view, &line, &opts).map(|p| {
                    let pts: Vec<(f64, f64)> = p.iter().map(|p| (p.x, p.z)).collect();
                    Stats::of(process_points(&pts, mode).into_iter().map(|p| p.1))
                })
            }
            StatsShape::Line(line) => line_stats(
                view,
                &line,
                &StatsOptions {
                    no_zeros: s.no_zeros,
                    norming,
                },
            ),
            // No detrend: fitting a line to an area is meaningless.
            StatsShape::Rect(rect) => rect_stats(
                view,
                &rect,
                &StatsOptions {
                    no_zeros: s.no_zeros,
                    norming,
                },
            ),
        };
        match result {
            Ok(st) => {
                self.result = Some(st);
                self.result_pixel_unit = s.pixel_unit;
                self.error = None;
            }
            Err(e) => {
                self.result = None;
                self.error = Some(e.to_string());
            }
        }
    }

    /// Full widget with its buttons (standalone dock). Returns true when a setting changed
    /// (caller then calls update once).
    pub fn ui(&mut self, ui: &mut egui::Ui) -> bool {
        let before = self.settings.clone();
        ui.horizontal_wrapped(|ui| {
            let s = &mut self.settings;
            theme::tool_toggle(
                ui,
                &mut s.auto_update,
                icons::ARROWS_CLOCKWISE,
                "",
                "AutoUpdate: recompute on every new frame",
            );
            theme::divider(ui);
            theme::tool_toggle(
                ui,
                &mut s.no_zeros,
                icons::PROHIBIT,
                "Zeros",
                "Suppress Zeros: ignore zero values",
            );
            let is_line = matches!(self.shape, StatsShape::Line(_));
            ui.add_enabled_ui(is_line, |ui| {
                theme::tool_toggle(
                    ui,
                    &mut s.fit,
                    icons::TREND_UP,
                    "Fit",
                    "Fit: statistics of the fitted line",
                )
                .on_disabled_hover_text("Fit: only available for lines");
            });
            theme::divider(ui);
            ui.add_enabled(
                false,
                egui::Button::selectable(
                    false,
                    egui::RichText::new(format!("{}  mm", icons::RULER)).size(15.0),
                ),
            )
            .on_disabled_hover_text("Statistics in mm: needs calibration (M7)");
            theme::tool_toggle(
                ui,
                &mut s.pixel_unit,
                icons::GRID_FOUR,
                "px",
                "[pixel]: values in pixel units (PixelNorming)",
            );
            theme::divider(ui);
            theme::tool_toggle(
                ui,
                &mut s.show_region,
                icons::EYE,
                "Region",
                "Show Region: draw the region in the image view",
            );
        });
        ui.separator();
        self.ui_fields(ui);
        before != self.settings
    }

    /// The settings page of the view, below its values. True if they have to be computed again.
    pub fn settings_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let before = self.settings.clone();
        let is_line = matches!(self.shape, StatsShape::Line(_));
        let s = &mut self.settings;
        ui.set_max_width(600.0);
        widgets::switch_row(ui, &mut s.no_zeros, "Suppress zero values", "");
        widgets::switch_row(ui, &mut s.pixel_unit, "Values in pixel units", "");
        ui.add_enabled_ui(is_line, |ui| {
            let why = "Only for lines. This view measures an area.";
            let why = if is_line { "" } else { why };
            widgets::switch_row(ui, &mut s.fit, "Use the fitted line", why);
        });
        widgets::switch_row(ui, &mut s.auto_update, "Update on every new frame", "");
        widgets::switch_row(ui, &mut s.show_region, "Show the shape in the image", "");
        before != self.settings
    }

    /// One row of values below a line plot (selectable, so they can be copied).
    pub fn ui_line(&mut self, ui: &mut egui::Ui) {
        let Some(st) = self.result else {
            ui.weak(self.error.as_deref().unwrap_or("No statistics"));
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
            ui.spacing_mut().interact_size.y = 16.0;
            let values = format_stats(&st, self.result_pixel_unit);
            for (label, value) in FIELD_LABELS.iter().zip(values) {
                let text = format!("{label} {value}");
                ui.add(egui::Label::new(egui::RichText::new(text).size(12.5)).extend());
                ui.add_space(6.0);
            }
        });
    }

    /// Fields only, no buttons.
    pub fn ui_fields(&mut self, ui: &mut egui::Ui) {
        let fields = self
            .result
            .map(|st| format_stats(&st, self.result_pixel_unit))
            .unwrap_or_default();
        let p = theme::of(ui);
        let per_row = ((ui.available_width() / 165.0) as usize).clamp(1, 3);
        egui::Grid::new(ui.scope_id().with(("stats_fields", per_row)))
            .num_columns(per_row * 2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                for (i, (label, value)) in FIELD_LABELS.iter().zip(fields.iter()).enumerate() {
                    ui.label(p.name(label));
                    ui.monospace(value);
                    if (i + 1) % per_row == 0 {
                        ui.end_row();
                    }
                }
            });
        if let Some(e) = &self.error {
            ui.colored_label(ui.visuals().warn_fg_color, e);
        }
    }
}

const FIELD_LABELS: [&str; 6] = [
    "Mean",
    "Minimum",
    "Maximum",
    "Std Deviation",
    "Range",
    "Count",
];

/// Field texts in [`FIELD_LABELS`] order: pixel/metric values with 4 decimals, raw values as
/// integers with the std at 2 decimals.
pub fn format_stats(st: &Stats, pixel_unit: bool) -> [String; 6] {
    let (d, d_std) = if pixel_unit { (4, 4) } else { (0, 2) };
    [
        format!("{:.d$}", st.mean),
        format!("{:.d$}", st.min),
        format!("{:.d$}", st.max),
        format!("{:.d_std$}", st.std),
        format!("{:.d$}", st.range),
        st.count.to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rx_data::raster::Point;

    fn l(ax: i32, ay: i32, bx: i32, by: i32) -> Line {
        Line::new(Point::new(ax, ay), Point::new(bx, by))
    }

    #[test]
    fn formats() {
        let st = Stats {
            count: 3,
            min: 1.0,
            max: 4.0,
            mean: 2.333333,
            std: 1.247219,
            range: 3.0,
        };
        assert_eq!(format_stats(&st, false), ["2", "1", "4", "1.25", "3", "3"]);
        assert_eq!(
            format_stats(&st, true),
            ["2.3333", "1.0000", "4.0000", "1.2472", "3.0000", "3"]
        );
    }

    #[test]
    fn line_rect_fit() {
        // 4x2: row 0 = 0 2 4 7, row 1 = 1 1 1 1
        let v = DataView::from_u16(vec![0, 2, 4, 7, 1, 1, 1, 1], 4, 2);
        let mut sv = StatsView::new(StatsShape::Line(l(0, 0, 3, 0)), StatsSettings::default());
        sv.update(&v, PixelNorming::default());
        assert_eq!(sv.stats().unwrap().count, 4);
        sv.settings.no_zeros = true;
        sv.update(&v, PixelNorming::default());
        assert_eq!(sv.stats().unwrap().count, 3);
        assert_eq!(sv.stats().unwrap().min, 2.0);

        sv.settings.pixel_unit = true;
        sv.update(&v, PixelNorming::from_scan3d(0.5, 0.0));
        assert_eq!(sv.stats().unwrap().max, 3.5);

        // fit of 2,4,7 at x = 1,2,3 → slope 2.5; mean of the fitted line = mean of the data
        sv.settings.pixel_unit = false;
        sv.settings.fit = true;
        sv.update(&v, PixelNorming::default());
        let st = *sv.stats().unwrap();
        assert!((st.mean - 13.0 / 3.0).abs() < 1e-9);
        assert!((st.range - 5.0).abs() < 1e-9);

        let mut sr = StatsView::new(StatsShape::Rect(l(3, 1, 0, 0)), StatsSettings::default());
        sr.update(&v, PixelNorming::default());
        assert_eq!(sr.stats().unwrap().count, 8);

        let mut bad = StatsView::new(StatsShape::Line(l(-1, 0, 1, 0)), StatsSettings::default());
        bad.update(&v, PixelNorming::default());
        assert!(bad.stats().is_none());
        assert!(bad.error.is_some());
    }
}
