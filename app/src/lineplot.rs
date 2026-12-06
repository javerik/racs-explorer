//! LinePlot view: profiles along one or more directed
//! lines, for the active part and any other selected parts, with line fit / detrend, an
//! overlay curve, an embedded statistics view and CSV / JSON export.

use std::path::PathBuf;

use egui::Color32;
use egui_plot::{CoordinatesFormatter, Corner, PlotBounds, PlotPoints};
use rx_data::linefit;
use rx_data::norming::PixelNorming;
use rx_data::pixel::ViewDepth;
use rx_data::raster::{sample_profile, Line, ProfileOptions};
use rx_data::stats::Stats;
use rx_data::view::DataView;
use serde::{Deserialize, Serialize};

use crate::settings::widgets;
use crate::stats_view::{StatsSettings, StatsShape, StatsView};
use crate::{icons, theme};

/// Part colours of the legend; they repeat after ten parts.
pub const PALETTE: [[u8; 3]; 10] = [
    [255, 0, 0],
    [255, 128, 0],
    [0, 255, 0],
    [0, 0, 255],
    [255, 0, 255],
    [127, 0, 0],
    [127, 127, 0],
    [0, 127, 0],
    [0, 0, 127],
    [127, 0, 127],
];

/// Colours new lines get, readable on both themes. Red is left to the overlay curve.
pub const LINE_COLORS: [(&str, [u8; 3]); 5] = [
    ("Blue", [79, 124, 255]),
    ("Orange", [217, 119, 6]),
    ("Teal", [13, 148, 136]),
    ("Pink", [219, 39, 119]),
    ("Purple", [139, 92, 246]),
];

/// How one line of the plot looks, in the plot and in the image.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineStyle {
    /// Empty = the default name.
    #[serde(default)]
    pub name: String,
    pub color: [u8; 3],
}

/// Raw / Linefit / DTrend radio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PlotMode {
    #[default]
    #[serde(alias = "raw")]
    Raw,
    /// The fitted line instead of the profile.
    #[serde(alias = "linefit")]
    Linefit,
    /// Residual to the fitted line plus the mean of the fitted line.
    #[serde(alias = "detrend", alias = "dtrend")]
    DTrend,
}

/// Overlay combo (red curve on top of each series).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Overlay {
    #[default]
    None,
    Raw,
    LineFit,
    DTrend,
}

impl Overlay {
    const ALL: [Overlay; 4] = [
        Overlay::None,
        Overlay::Raw,
        Overlay::LineFit,
        Overlay::DTrend,
    ];

    fn label(self) -> &'static str {
        match self {
            Overlay::None => "None",
            Overlay::Raw => "Raw",
            Overlay::LineFit => "Line Fit",
            Overlay::DTrend => "DTrend",
        }
    }

    fn mode(self) -> Option<PlotMode> {
        match self {
            Overlay::None => None,
            Overlay::Raw => Some(PlotMode::Raw),
            Overlay::LineFit => Some(PlotMode::Linefit),
            Overlay::DTrend => Some(PlotMode::DTrend),
        }
    }
}

/// Below this width the toolbar keeps one row; the rest is only on the settings page.
const NARROW: f32 = 760.0;

const MODES: [(PlotMode, &str, &str); 3] = [
    (PlotMode::Raw, "Raw", "Raw: the profile along the line"),
    (
        PlotMode::Linefit,
        "Linefit",
        "Linefit: the fitted line instead of the profile",
    ),
    (
        PlotMode::DTrend,
        "DTrend",
        "DTrend: residual to the fitted line plus the mean of the fitted line",
    ),
];

/// LinePlot options (toolbar and legend). Persisted by the caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinePlotSettings {
    /// Auto Update: the caller calls `update` on every new frame.
    pub auto_update: bool,
    /// Absolute x (pixel coordinate) instead of position along the line.
    pub absolute: bool,
    /// Connect points with lines (else 3 px dots).
    pub lines: bool,
    /// Drop zero values.
    pub no_zeros: bool,
    /// `[pixel]`: normed values (PixelNorming). Metric is M7.
    pub pixel_unit: bool,
    /// Equal data aspect on both axes.
    pub aspect_ratio: bool,
    pub mode: PlotMode,
    /// Show Line: the caller draws the lines in the image view.
    pub show_line: bool,
    /// Autoscale the axes on every update.
    pub autoscale: bool,
    /// Embedded statistics view.
    pub statistics: bool,
    /// Legend panel (part checklist and axis ranges).
    pub legend: bool,
    pub overlay: Overlay,
    /// "Active Part" checked in the legend.
    pub active_part: bool,
    /// Labels of the additionally plotted parts.
    pub parts: Vec<String>,
    /// Name and colour of each line, in the order of the lines.
    pub line_styles: Vec<LineStyle>,
    /// Visible x range (legend x min / max).
    pub x_range: [f64; 2],
    /// Visible z range (legend z min / max).
    pub z_range: [f64; 2],
}

impl Default for LinePlotSettings {
    fn default() -> Self {
        Self {
            auto_update: false,
            absolute: false,
            lines: true,
            no_zeros: true,
            pixel_unit: false,
            aspect_ratio: false,
            mode: PlotMode::Raw,
            show_line: true,
            autoscale: true,
            statistics: true,
            legend: true,
            overlay: Overlay::None,
            active_part: true,
            parts: Vec::new(),
            line_styles: Vec::new(),
            x_range: [0.0, 1.0],
            z_range: [0.0, 1.0],
        }
    }
}

/// One part handed to [`LinePlot::update`].
pub struct PlotPart<'a> {
    pub label: &'a str,
    pub view: &'a DataView<'a>,
    pub norming: PixelNorming,
}

/// Input of [`LinePlot::update`].
pub struct PlotInput<'a> {
    pub parts: &'a [PlotPart<'a>],
    /// index of the image view's active part
    pub active: usize,
    pub frame_id: u64,
}

/// What [`LinePlot::ui`] reports back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinePlotResponse {
    /// a setting changed → caller calls update() once with the current frame
    pub needs_update: bool,
    /// export asked for → caller calls export()
    pub export: Option<ExportKind>,
}

/// One computed curve (one line × one part).
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    /// The line's name or "Active Part #n"; "<part label> #n" for other parts (n = 1-based line
    /// index, or the line's name).
    pub name: String,
    /// The line's colour, or the part's for other parts.
    pub color: [u8; 3],
    pub points: Vec<[f64; 2]>,
    pub overlay: Option<Vec<[f64; 2]>>,
    /// Statistics of `points`' y values.
    pub stats: Stats,
}

enum PendingBounds {
    Auto,
    Fixed(PlotBounds),
}

/// LinePlot widget state.
pub struct LinePlot {
    pub settings: LinePlotSettings,
    lines: Vec<Line>,
    /// The same plot (zoom, axes) wherever it is drawn.
    plot_id: egui::Id,
    series: Vec<Series>,
    part_labels: Vec<String>,
    stats: StatsView,
    /// Active part is 8-bit (y 0..255 without autoscale).
    eight_bit: bool,
    frame_id: Option<u64>,
    pending: Option<PendingBounds>,
    /// Fixed (non-autoscale) bounds must be derived from the next data.
    fixed_needed: bool,
    last_dir: Option<PathBuf>,
    message: Option<String>,
}

impl LinePlot {
    /// `id`: number of the view.
    pub fn new(id: u32, lines: Vec<Line>, settings: LinePlotSettings) -> Self {
        let first = lines.first().copied().unwrap_or_default();
        let mut plot = Self {
            plot_id: egui::Id::unique(("lineplot", id)),
            stats: StatsView::new(StatsShape::Line(first), StatsSettings::default()),
            settings,
            lines: Vec::new(),
            series: Vec::new(),
            part_labels: Vec::new(),
            eight_bit: false,
            frame_id: None,
            pending: None,
            fixed_needed: true,
            last_dir: None,
            message: None,
        };
        plot.set_lines(lines);
        plot
    }

    /// Replaces the lines. New ones get a colour no other line has, if there is one left.
    pub fn set_lines(&mut self, lines: Vec<Line>) {
        let styles = &mut self.settings.line_styles;
        styles.truncate(lines.len());
        while styles.len() < lines.len() {
            let color = LINE_COLORS.map(|(_, color)| color);
            let free = color.iter().find(|c| styles.iter().all(|s| s.color != **c));
            styles.push(LineStyle {
                name: String::new(),
                color: *free.unwrap_or(&color[styles.len() % color.len()]),
            });
        }
        self.lines = lines;
    }

    /// Replaces the settings; every line keeps a style.
    pub fn set_settings(&mut self, settings: LinePlotSettings) {
        self.settings = settings;
        let lines = std::mem::take(&mut self.lines);
        self.set_lines(lines);
    }

    #[cfg(test)]
    /// The computed curves (active part first, then the selected parts; each per line).
    pub fn series(&self) -> &[Series] {
        &self.series
    }

    #[cfg(test)]
    /// Frame id of the last update.
    pub fn frame_id(&self) -> Option<u64> {
        self.frame_id
    }

    /// Recompute all series (one per line × selected part) from the input.
    pub fn update(&mut self, input: &PlotInput<'_>) {
        let s = &self.settings;
        self.frame_id = Some(input.frame_id);
        self.part_labels = input.parts.iter().map(|p| p.label.to_string()).collect();
        self.series.clear();
        let active = input.parts.get(input.active);
        if let (true, Some(p)) = (s.active_part, active) {
            for (i, (line, style)) in self.lines.iter().zip(&s.line_styles).enumerate() {
                if let Some(sr) = compute_series(p.view, p.norming, line, s) {
                    self.series.push(Series {
                        name: match style.name.trim() {
                            "" => default_line_name(i),
                            name => name.into(),
                        },
                        color: style.color,
                        ..sr
                    });
                }
            }
        }
        for (k, p) in input.parts.iter().enumerate() {
            if !s.parts.iter().any(|l| l == p.label) {
                continue;
            }
            for (i, (line, style)) in self.lines.iter().zip(&s.line_styles).enumerate() {
                if let Some(sr) = compute_series(p.view, p.norming, line, s) {
                    self.series.push(Series {
                        name: match style.name.trim() {
                            "" => format!("{} #{}", p.label, i + 1),
                            name => format!("{} {name}", p.label),
                        },
                        color: PALETTE[k % PALETTE.len()],
                        ..sr
                    });
                }
            }
        }
        self.eight_bit = active.is_some_and(|p| p.view.depth() == ViewDepth::U8);

        // Embedded statistics: first line on the active part, options mirrored.
        if let (Some(p), Some(first)) = (active, self.lines.first()) {
            self.stats.shape = StatsShape::Line(*first);
            self.stats.settings.no_zeros = s.no_zeros;
            self.stats.settings.pixel_unit = s.pixel_unit;
            self.stats.settings.fit = s.mode == PlotMode::Linefit;
            self.stats.dtrend = s.mode == PlotMode::DTrend;
            self.stats.update(p.view, p.norming);
        }

        if s.autoscale {
            self.pending = Some(PendingBounds::Auto);
        } else if self.fixed_needed && !self.series.is_empty() {
            let (x, z) = fixed_bounds(&self.series, self.eight_bit, s.pixel_unit);
            self.pending = Some(PendingBounds::Fixed(PlotBounds::from_min_max(
                [x[0], z[0]],
                [x[1], z[1]],
            )));
            self.fixed_needed = false;
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> LinePlotResponse {
        let mut resp = LinePlotResponse::default();
        let before = self.settings.clone();
        let mut export_csv = false;
        let mut export_json = false;

        if ui.ui_contains_pointer() {
            ui.input_mut(|i| {
                use egui::{Key, KeyboardShortcut, Modifiers};
                // Shift variant first: consume_shortcut ignores an extra Shift otherwise.
                export_json = i.consume_shortcut(&KeyboardShortcut::new(
                    Modifiers::COMMAND | Modifiers::SHIFT,
                    Key::E,
                ));
                export_csv = !export_json
                    && i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::E));
            });
        }

        let has_data = !self.series.is_empty();
        let narrow = ui.available_width() < NARROW;
        let divider = |ui: &mut egui::Ui| {
            if !narrow {
                theme::divider(ui);
            }
        };
        ui.horizontal_wrapped(|ui| {
            if narrow {
                ui.spacing_mut().item_spacing.x = 5.0;
            }
            let s = &mut self.settings;
            theme::tool_toggle(
                ui,
                &mut s.auto_update,
                icons::ARROWS_CLOCKWISE,
                "",
                "Auto Update: recompute the plot on every new frame",
            );
            divider(ui);
            theme::segmented(ui, &mut s.mode, &MODES);
            if !narrow {
                display_options(ui, s);
            }
            if theme::tool_button(
                ui,
                icons::ARROW_COUNTER_CLOCKWISE,
                "",
                "Reset View: restore the axis ranges",
            )
            .clicked()
            {
                if s.autoscale {
                    self.pending = Some(PendingBounds::Auto);
                } else {
                    self.fixed_needed = true;
                    resp.needs_update = true;
                }
            }
            divider(ui);
            // Everything else is on the settings page of the view.
            ui.add_enabled_ui(has_data, |ui| {
                ui.menu_button(menu_text(icons::DOWNLOAD_SIMPLE, "Export", narrow), |ui| {
                    export_csv |= ui.button("CSV…  (Ctrl+E)").clicked();
                    export_json |= ui.button("JSON with statistics…  (Ctrl+Shift+E)").clicked();
                })
                .response
                .on_disabled_hover_text("Export: no data yet");
            });
        });
        if let Some(m) = &self.message {
            let mut close = false;
            ui.horizontal(|ui| {
                ui.colored_label(ui.visuals().warn_fg_color, m);
                close = theme::tool_button(ui, icons::X, "", "Dismiss").clicked();
            });
            if close {
                self.message = None;
            }
        }
        ui.separator();
        if before.autoscale != self.settings.autoscale {
            self.autoscale_changed();
        }
        self.content_ui(ui, !narrow);

        if export_csv {
            resp.export = Some(ExportKind::Csv);
        } else if export_json {
            resp.export = Some(ExportKind::Json);
        }
        resp.needs_update |= self.outdated(&before);
        resp
    }

    /// The plot with its side legend and statistics, without the toolbar.
    pub fn content_ui(&mut self, ui: &mut egui::Ui, side_legend: bool) {
        // The plot takes whatever height is left after the embedded statistics (measured last
        // frame); the legend scrolls instead of pushing the plot and the statistics away.
        let stats_id = ui.scope_id().with("embedded_stats_h");
        let stats_h = if self.settings.statistics {
            ui.data(|d| d.get_temp::<f32>(stats_id)).unwrap_or(20.0)
                + ui.spacing().item_spacing.y * 2.0
                + 6.0
        } else {
            0.0
        };
        let plot_h = (ui.available_height() - stats_h).max(60.0);
        let width = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(width, plot_h),
            egui::Layout::left_to_right(egui::Align::Min),
            |ui| {
                ui.set_height(plot_h);
                if self.settings.legend && side_legend {
                    ui.vertical(|ui| {
                        ui.set_width(170.0);
                        egui::ScrollArea::vertical()
                            .id_salt("lineplot_legend")
                            .max_height(plot_h)
                            .show(ui, |ui| self.legend_ui(ui));
                    });
                    ui.separator();
                }
                self.plot_ui(ui, plot_h);
            },
        );
        if self.settings.statistics {
            ui.separator();
            let r = ui.scope(|ui| self.stats.ui_line(ui));
            let h = r.response.rect.height();
            if (ui.data(|d| d.get_temp::<f32>(stats_id)).unwrap_or(0.0) - h).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(stats_id, h));
                ui.ctx().request_repaint();
            }
        }
    }

    fn autoscale_changed(&mut self) {
        if self.settings.autoscale {
            self.pending = Some(PendingBounds::Auto);
        } else {
            self.fixed_needed = true;
        }
    }

    /// Whether the settings changed so that the curves have to be computed again.
    fn outdated(&self, before: &LinePlotSettings) -> bool {
        let s = &self.settings;
        s.absolute != before.absolute
            || s.no_zeros != before.no_zeros
            || s.pixel_unit != before.pixel_unit
            || s.mode != before.mode
            || s.overlay != before.overlay
            || s.active_part != before.active_part
            || s.parts != before.parts
            || s.line_styles != before.line_styles
            || (s.autoscale && !before.autoscale)
            || (s.auto_update && !before.auto_update)
    }

    /// The settings page of the view, below its preview. True if the curves have to be computed
    /// again.
    pub fn settings_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let before = self.settings.clone();
        widgets::group(ui, "Lines");
        for (i, style) in self.settings.line_styles.iter_mut().enumerate() {
            widgets::line(ui);
            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(widgets::ROW);
                let name = egui::TextEdit::singleline(&mut style.name)
                    .hint_text(default_line_name(i))
                    .char_limit(40)
                    .desired_width(280.0);
                ui.add(name);
                ui.add_space(16.0);
                for (name, color) in LINE_COLORS {
                    if widgets::swatch(ui, color, style.color == color, name).clicked() {
                        style.color = color;
                    }
                }
                ui.add_space(8.0);
                ui.weak("Custom");
                ui.color_edit_button_srgb(&mut style.color);
            });
        }
        if self.lines.is_empty() {
            ui.weak("This plot has no lines. Draw one in the image to add it.");
        }
        ui.add_space(20.0);

        widgets::columns(ui, |ui, left| {
            let s = &mut self.settings;
            if left {
                widgets::group(ui, "Curve");
                widgets::row(ui, "Values", "", |ui| {
                    theme::segmented(ui, &mut s.mode, &MODES);
                });
                widgets::row(ui, "Overlay", "Red curve on top of each line", |ui| {
                    overlay_combo(ui, s);
                });
                widgets::row(ui, "Draw as", "", |ui| {
                    let options = [(true, "Line", ""), (false, "Dots", "")];
                    theme::segmented(ui, &mut s.lines, &options);
                });
                widgets::switch_row(ui, &mut s.no_zeros, "Suppress zero values", "");
                widgets::switch_row(ui, &mut s.auto_update, "Update on every new frame", "");
                widgets::switch_row(ui, &mut s.show_line, "Show the lines in the image", "");
            } else {
                widgets::group(ui, "Axes and panels");
                let tip = "Fit the axes to the data on every update";
                if widgets::switch_row(ui, &mut s.autoscale, "Autoscale", tip) {
                    self.autoscale_changed();
                }
                if !self.settings.autoscale {
                    self.ranges_ui(ui);
                    ui.add_space(8.0);
                }
                let s = &mut self.settings;
                let tip = "Otherwise the position along the line";
                widgets::switch_row(ui, &mut s.absolute, "Pixel coordinates on x", tip);
                widgets::switch_row(ui, &mut s.pixel_unit, "Values in pixel units", "");
                widgets::switch_row(ui, &mut s.aspect_ratio, "Same scale on both axes", "");
                widgets::switch_row(ui, &mut s.legend, "Legend", "");
                widgets::switch_row(ui, &mut s.statistics, "Statistics below the plot", "");
            }
        });
        if !self.part_labels.is_empty() {
            ui.add_space(20.0);
            widgets::group(ui, "Parts");
            self.parts_ui(ui);
        }
        self.outdated(&before)
    }

    fn legend_ui(&mut self, ui: &mut egui::Ui) {
        self.parts_ui(ui);
        ui.separator();
        self.ranges_ui(ui);
    }

    fn parts_ui(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.settings;
        ui.checkbox(&mut s.active_part, "Active Part");
        for (k, label) in self.part_labels.iter().enumerate() {
            let [r, g, b] = PALETTE[k % PALETTE.len()];
            let mut on = s.parts.iter().any(|l| l == label);
            let text = egui::RichText::new(label).color(Color32::from_rgb(r, g, b));
            if ui.checkbox(&mut on, text).changed() {
                if on {
                    s.parts.push(label.clone());
                } else {
                    s.parts.retain(|l| l != label);
                }
            }
        }
    }

    fn ranges_ui(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.settings;
        // [x min, x max, z min, z max]
        let mut v = [s.x_range[0], s.x_range[1], s.z_range[0], s.z_range[1]];
        let speeds = [
            ((s.x_range[1] - s.x_range[0]).abs() / 200.0).max(1e-6),
            ((s.z_range[1] - s.z_range[0]).abs() / 200.0).max(1e-6),
        ];
        egui::Grid::new(ui.scope_id().with("lineplot_ranges"))
            .num_columns(2)
            .show(ui, |ui| {
                for (i, (label, val)) in ["x min", "x max", "z min", "z max"]
                    .into_iter()
                    .zip(v.iter_mut())
                    .enumerate()
                {
                    ui.label(label);
                    ui.add(
                        egui::DragValue::new(val)
                            .speed(speeds[i / 2])
                            .max_decimals(4),
                    );
                    ui.end_row();
                }
            });
        let (x, z) = ([v[0], v[1]], [v[2], v[3]]);
        if (x != s.x_range || z != s.z_range) && x[0] < x[1] && z[0] < z[1] {
            // Manual ranges would be overwritten by the next autoscale.
            s.autoscale = false;
            self.fixed_needed = false;
            self.pending = Some(PendingBounds::Fixed(PlotBounds::from_min_max(
                [x[0], z[0]],
                [x[1], z[1]],
            )));
        }
    }

    fn plot_ui(&mut self, ui: &mut egui::Ui, height: f32) {
        let s = &self.settings;
        let mut plot = egui_plot::Plot::new("lineplot")
            .id(self.plot_id)
            .height(height)
            .show_crosshair(true)
            .allow_boxed_zoom(true)
            .allow_double_click_reset(true)
            .coordinates_formatter(Corner::LeftBottom, CoordinatesFormatter::with_decimals(3));
        // A low plot needs the height for the curve.
        if height > 150.0 {
            plot = plot
                .x_axis_label(if s.absolute { "x [px]" } else { "position" })
                .y_axis_label(if s.pixel_unit { "z [px]" } else { "value" });
        }
        if s.aspect_ratio {
            plot = plot.data_aspect(1.0);
        }
        let named = s.line_styles.iter().any(|l| !l.name.trim().is_empty());
        if s.legend && (named || self.series.len() > 1) {
            plot = plot.legend(egui_plot::Legend::default());
        }
        let pending = self.pending.take();
        let lines_style = s.lines;
        let series = &self.series;
        let r = plot.show(ui, |pui| {
            match pending {
                Some(PendingBounds::Auto) => pui.set_auto_bounds(true),
                Some(PendingBounds::Fixed(b)) => pui.set_plot_bounds(b),
                None => {}
            }
            for sr in series {
                let [r, g, b] = sr.color;
                let color = Color32::from_rgb(r, g, b);
                let pts = PlotPoints::new(sr.points.clone());
                if lines_style {
                    pui.line(egui_plot::Line::new(sr.name.clone(), pts).color(color));
                } else {
                    pui.points(
                        egui_plot::Points::new(sr.name.clone(), pts)
                            .color(color)
                            .radius(1.5),
                    );
                }
                if let Some(ov) = &sr.overlay {
                    pui.line(
                        egui_plot::Line::new(
                            format!("{} overlay", sr.name),
                            PlotPoints::new(ov.clone()),
                        )
                        .color(Color32::RED),
                    );
                }
            }
        });
        let b = r.transform.bounds();
        self.settings.x_range = [b.min()[0], b.max()[0]];
        self.settings.z_range = [b.min()[1], b.max()[1]];
    }

    /// Writes the profiles to `path`, or asks where to. `Ok(None)`: the user cancelled. Errors
    /// also show above the plot.
    pub fn export(
        &mut self,
        kind: ExportKind,
        path: Option<PathBuf>,
    ) -> Result<Option<PathBuf>, String> {
        let result = self.try_export(kind, path);
        match &result {
            Ok(None) => {}
            Ok(Some(_)) => self.message = None,
            Err(e) => self.message = Some(e.clone()),
        }
        result
    }

    fn try_export(
        &mut self,
        kind: ExportKind,
        path: Option<PathBuf>,
    ) -> Result<Option<PathBuf>, String> {
        let (title, ext) = match kind {
            ExportKind::Csv => ("Export CSV", "csv"),
            ExportKind::Json => ("Export JSON", "json"),
        };
        if self.series.is_empty() {
            return Err(format!("{title}: no visible lines or no data."));
        }
        let Some(path) = path.or_else(|| self.pick_export(title, ext)) else {
            return Ok(None);
        };
        use rx_io::profile_export as pe;
        let profiles: Vec<pe::Profile> = self
            .series
            .iter()
            .map(|sr| pe::Profile {
                name: sr.name.clone(),
                color: sr.color,
                points: sr.points.clone(),
            })
            .collect();
        let result = match kind {
            ExportKind::Csv => pe::save_csv(&path, &profiles),
            ExportKind::Json => {
                let options = pe::PlotOptions {
                    metric: false,
                    pixel_unit: self.settings.pixel_unit,
                    absolute: self.settings.absolute,
                    no_zeros: self.settings.no_zeros,
                    overlay_mode: match self.settings.mode {
                        PlotMode::Raw => "raw",
                        PlotMode::Linefit => "fit",
                        PlotMode::DTrend => "dTrend",
                    }
                    .into(),
                };
                // A line is stored as the diagonal of a rectangle: start + (end − start).
                let rects: Vec<pe::Rect> = self
                    .lines
                    .iter()
                    .map(|l| pe::Rect {
                        x: l.start.x,
                        y: l.start.y,
                        width: l.end.x - l.start.x,
                        height: l.end.y - l.start.y,
                    })
                    .collect();
                pe::save_json(&path, &profiles, options.to_json(), &rects)
            }
        };
        match result {
            Ok(()) => Ok(Some(path)),
            Err(e) => Err(format!("{title}: could not write {}: {e}", path.display())),
        }
    }

    fn pick_export(&mut self, title: &str, ext: &str) -> Option<PathBuf> {
        let name = format!("{}.{ext}", rx_io::profile_export::default_file_stem_now());
        let mut dlg = rfd::FileDialog::new()
            .set_title(title)
            .set_file_name(name)
            .add_filter(ext.to_uppercase(), &[ext]);
        if let Some(d) = self.last_dir.as_ref().cloned().or_else(home_dir) {
            dlg = dlg.set_directory(d);
        }
        let path = dlg.save_file()?;
        self.last_dir = path.parent().map(PathBuf::from);
        Some(path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportKind {
    Csv,
    Json,
}

fn overlay_combo(ui: &mut egui::Ui, s: &mut LinePlotSettings) {
    egui::ComboBox::from_id_salt("lineplot_overlay")
        .selected_text(format!("{}  {}", icons::STACK, s.overlay.label()))
        .show_ui(ui, |ui| {
            for o in Overlay::ALL {
                ui.selectable_value(&mut s.overlay, o, o.label());
            }
        })
        .response
        .on_hover_text("Overlay: red curve drawn on top of each series");
}

/// Overlay, line / dots, zeros and autoscale, in the toolbar.
fn display_options(ui: &mut egui::Ui, s: &mut LinePlotSettings) {
    overlay_combo(ui, s);
    theme::divider(ui);
    theme::segmented(
        ui,
        &mut s.lines,
        &[
            (true, icons::CHART_LINE, "Line: connect all points"),
            (
                false,
                icons::CHART_SCATTER,
                "Dots: draw each sample as a dot",
            ),
        ],
    );
    theme::tool_toggle(
        ui,
        &mut s.no_zeros,
        icons::PROHIBIT,
        "",
        "NoZeros: suppress zero values",
    );
    theme::divider(ui);
    theme::tool_toggle(
        ui,
        &mut s.autoscale,
        icons::ARROWS_VERTICAL,
        "",
        "Autoscale: fit the axes to the data on every update",
    );
}

/// Name of line `index` (from 0) without one of its own.
fn default_line_name(index: usize) -> String {
    format!("Active Part #{}", index + 1)
}

fn menu_text(icon: &str, text: &str, narrow: bool) -> egui::RichText {
    let text = if narrow {
        icon.to_string()
    } else {
        format!("{icon}  {text}")
    };
    egui::RichText::new(text).size(15.0)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Applies the plot mode to a profile: Raw unchanged, Linefit = the fitted line at the inlier
/// positions, DTrend = residual to the fit plus the mean of the fitted line.
/// Falls back to the raw points when no fit is possible.
pub fn process_points(points: &[(f64, f64)], mode: PlotMode) -> Vec<(f64, f64)> {
    if mode == PlotMode::Raw {
        return points.to_vec();
    }
    let Some(fit) = linefit::fit(points) else {
        return points.to_vec();
    };
    let line = fit.line_points();
    match mode {
        PlotMode::Raw => unreachable!(),
        PlotMode::Linefit => line,
        PlotMode::DTrend => {
            let mean = Stats::of(line.iter().map(|p| p.1)).mean;
            fit.detrend(points, Some(mean))
        }
    }
}

fn compute_series(
    view: &DataView<'_>,
    norming: PixelNorming,
    line: &Line,
    s: &LinePlotSettings,
) -> Option<Series> {
    let opts = ProfileOptions {
        absolute: s.absolute,
        no_zeros: s.no_zeros,
        norming: s.pixel_unit.then_some(norming),
    };
    let raw: Vec<(f64, f64)> = sample_profile(view, line, &opts)
        .ok()?
        .iter()
        .map(|p| (p.x, p.z))
        .collect();
    let pts = process_points(&raw, s.mode);
    let overlay = s.overlay.mode().map(|m| {
        process_points(&raw, m)
            .into_iter()
            .map(|(x, y)| [x, y])
            .collect()
    });
    Some(Series {
        name: String::new(),
        color: [0; 3],
        stats: Stats::of(pts.iter().map(|p| p.1)),
        points: pts.into_iter().map(|(x, y)| [x, y]).collect(),
        overlay,
    })
}

/// Axis ranges without autoscale: x from the minimum to 1.1 × the
/// maximum; raw values from 0 to 1.1 × max (255 for 8-bit parts); pixel-unit values with a
/// ±10 % margin. Returns `([x_min, x_max], [z_min, z_max])`.
pub fn fixed_bounds(series: &[Series], eight_bit: bool, pixel_unit: bool) -> ([f64; 2], [f64; 2]) {
    let pts = series.iter().flat_map(|s| s.points.iter());
    let (mut x0, mut x1, mut z0, mut z1) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    for p in pts {
        x0 = x0.min(p[0]);
        x1 = x1.max(p[0]);
        z0 = z0.min(p[1]);
        z1 = z1.max(p[1]);
    }
    if !x0.is_finite() {
        return ([0.0, 1.0], [0.0, if eight_bit { 255.0 } else { 1.0 }]);
    }
    if z0 == z1 {
        z1 += 1.0;
    }
    let mut x = [x0, 1.1 * x1];
    if x[0] >= x[1] {
        x[1] = x[0] + 1.0;
    }
    let z = if pixel_unit {
        [
            if z0 > 0.0 { 0.9 * z0 } else { 1.1 * z0 },
            if z1 > 0.0 { 1.1 * z1 } else { 0.9 * z1 },
        ]
    } else if eight_bit {
        [0.0, 255.0]
    } else {
        [0.0, (1.1 * z1).max(1.0)]
    };
    (x, z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rx_data::raster::Point;

    fn l(ax: i32, ay: i32, bx: i32, by: i32) -> Line {
        Line::new(Point::new(ax, ay), Point::new(bx, by))
    }

    fn tiny_series() -> Vec<Series> {
        vec![
            Series {
                name: "Active Part #1".into(),
                color: LINE_COLORS[0].1,
                points: vec![[0.0, 1.0], [1.0, 2.5]],
                overlay: None,
                stats: Stats::of([1.0, 2.5]),
            },
            Series {
                name: "Range #1".into(),
                color: PALETTE[1],
                points: vec![[0.0, 3.0]],
                overlay: None,
                stats: Stats::of([3.0]),
            },
        ]
    }

    #[test]
    fn modes() {
        let pts = [(0.0, 1.0), (1.0, 4.0), (2.0, 5.0)];
        assert_eq!(process_points(&pts, PlotMode::Raw), pts.to_vec());
        let fit = process_points(&pts, PlotMode::Linefit);
        assert_eq!(fit.len(), 3);
        assert!((fit[1].1 - 10.0 / 3.0).abs() < 1e-9);
        // residuals sum to 0, plus the mean of the fitted line (= 10/3)
        let dt = process_points(&pts, PlotMode::DTrend);
        let mean = dt.iter().map(|p| p.1).sum::<f64>() / 3.0;
        assert!((mean - 10.0 / 3.0).abs() < 1e-9);
        // no fit possible → raw
        assert_eq!(
            process_points(&pts[..1], PlotMode::DTrend),
            pts[..1].to_vec()
        );
    }

    #[test]
    fn bounds() {
        let s = tiny_series();
        assert_eq!(fixed_bounds(&s, true, false), ([0.0, 1.1], [0.0, 255.0]));
        let (_, z) = fixed_bounds(&s, false, false);
        assert!((z[1] - 3.3).abs() < 1e-12);
        let (_, z) = fixed_bounds(&s, false, true);
        assert!((z[0] - 0.9).abs() < 1e-12 && (z[1] - 3.3).abs() < 1e-12);
        assert_eq!(fixed_bounds(&[], false, false), ([0.0, 1.0], [0.0, 1.0]));
    }

    #[test]
    fn update_series_and_stats() {
        // 4x2 16-bit "Range" and 8-bit "Intensity"
        let range = DataView::from_u16(vec![0, 2, 4, 7, 1, 1, 1, 1], 4, 2);
        let payload = [10u8, 20, 30, 40, 0, 0, 0, 0];
        let inten = DataView::U8(rx_data::view::View8 {
            data: &payload,
            width: 4,
            height: 2,
            stride: 4,
        });
        let parts = [
            PlotPart {
                label: "Range",
                view: &range,
                norming: PixelNorming::default(),
            },
            PlotPart {
                label: "Intensity",
                view: &inten,
                norming: PixelNorming::default(),
            },
        ];
        let settings = LinePlotSettings {
            parts: vec!["Intensity".into()],
            ..Default::default()
        };
        let mut lp = LinePlot::new(1, vec![l(0, 0, 3, 0), l(0, 1, 3, 1)], settings);
        lp.update(&PlotInput {
            parts: &parts,
            active: 0,
            frame_id: 7,
        });
        let names: Vec<_> = lp.series().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Active Part #1",
                "Active Part #2",
                "Intensity #1",
                "Intensity #2"
            ]
        );
        // NoZeros default on: the leading zero is dropped, relative x keeps counting
        assert_eq!(
            lp.series()[0].points,
            vec![[1.0, 2.0], [2.0, 4.0], [3.0, 7.0]]
        );
        assert_eq!(lp.series()[0].color, LINE_COLORS[0].1);
        assert_eq!(lp.series()[1].color, LINE_COLORS[1].1);
        assert_eq!(lp.series()[2].color, PALETTE[1]);
        assert!(lp.series()[3].points.is_empty());
        assert_eq!(lp.stats.stats().unwrap().count, 3);
        assert!(!lp.eight_bit);
        assert_eq!(lp.frame_id(), Some(7));
    }
}
