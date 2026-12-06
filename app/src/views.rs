//! Analysis views (LinePlot / 3D / Statistics): which shapes each view owns,
//! auto-update bookkeeping, the overlays they put into the image view and persistence.
//!
//! A view recomputes when its data is stale: on every new displayed frame while Auto Update is
//! on, once after a shape or setting changed, and on its explicit "Update" request.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use rx_camera::acquisition::Frame;

use crate::image_view::{decode, Decoded, NewViewKind, Overlay};
use crate::lineplot::{ExportKind, LinePlot, LinePlotSettings, PlotInput, PlotPart};
use crate::shapes::{Shape, ShapeKind};
use crate::stats_view::{StatsSettings, StatsShape, StatsView};
use crate::view3d::{SurfaceInput, View3d, View3dSettings};
use crate::{icons, theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewKind {
    LinePlot,
    Plot3d,
    Statistics,
}

impl From<NewViewKind> for ViewKind {
    fn from(k: NewViewKind) -> Self {
        match k {
            NewViewKind::LinePlot => ViewKind::LinePlot,
            NewViewKind::Plot3d => ViewKind::Plot3d,
            NewViewKind::Statistics => ViewKind::Statistics,
        }
    }
}

/// Per-kind persisted settings.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum ViewSettings {
    LinePlot(LinePlotSettings),
    /// 3D settings plus the caller-side Auto Update flag.
    Plot3d(View3dSettings, bool),
    Statistics(StatsSettings),
}

/// Persisted part of a view.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ViewRecord {
    pub id: u32,
    /// Given by the user; empty = the default title.
    #[serde(default)]
    pub name: String,
    pub shapes: Vec<Shape>,
    pub settings: ViewSettings,
}

enum Body {
    LinePlot(Box<LinePlot>),
    Plot3d {
        view: Box<View3d>,
        auto_update: bool,
        /// Data the surface was last built from (kept while Auto Update is off) and its key.
        data: Option<(Arc<Decoded>, u64)>,
    },
    Statistics(StatsView),
}

/// Image-view state the views draw with.
pub struct DrawCtx<'a> {
    pub range: (i64, i64),
    pub palette: &'a [[u8; 3]],
}

pub struct AnalysisView {
    pub id: u32,
    /// Given by the user; empty = the default title.
    pub name: String,
    pub shapes: Vec<Shape>,
    body: Body,
    /// Display key of the frame the view was last computed from.
    last_key: Option<u64>,
    needs_update: bool,
    /// Created before there was an image: gets a default shape with the first one.
    wants_shape: bool,
}

fn stats_shape(s: Option<&Shape>) -> StatsShape {
    let s = s
        .copied()
        .unwrap_or(Shape::new(ShapeKind::Rect, [0, 0], [0, 0]));
    match s.kind {
        ShapeKind::Line => StatsShape::Line(s.line()),
        ShapeKind::Rect => StatsShape::Rect(s.line()),
    }
}

/// What a 3D view draws, once it has data and an area.
fn surface<'a>(
    data: Option<&'a (Arc<Decoded>, u64)>,
    shape: Option<&Shape>,
    draw: &DrawCtx<'a>,
) -> Option<SurfaceInput<'a>> {
    let ((d, key), shape) = (data?, shape?);
    Some(SurfaceInput {
        width: d.width,
        height: d.height,
        values: d.values(),
        rect: shape.xywh().map(|v| v.max(0) as usize),
        range: draw.range,
        palette: draw.palette,
        generation: *key,
    })
}

impl AnalysisView {
    fn from_record(rec: ViewRecord) -> Self {
        let lines = rec.shapes.iter().map(Shape::line).collect();
        let body = match rec.settings {
            ViewSettings::LinePlot(s) => Body::LinePlot(Box::new(LinePlot::new(rec.id, lines, s))),
            ViewSettings::Plot3d(s, auto_update) => Body::Plot3d {
                view: Box::new(View3d::new(s)),
                auto_update,
                data: None,
            },
            ViewSettings::Statistics(s) => {
                Body::Statistics(StatsView::new(stats_shape(rec.shapes.first()), s))
            }
        };
        Self {
            id: rec.id,
            name: rec.name,
            wants_shape: rec.shapes.is_empty(),
            shapes: rec.shapes,
            body,
            last_key: None,
            needs_update: true,
        }
    }

    fn record(&self) -> ViewRecord {
        let settings = match &self.body {
            Body::LinePlot(p) => ViewSettings::LinePlot(p.settings.clone()),
            Body::Plot3d {
                view, auto_update, ..
            } => ViewSettings::Plot3d(view.settings.clone(), *auto_update),
            Body::Statistics(s) => ViewSettings::Statistics(s.settings.clone()),
        };
        ViewRecord {
            id: self.id,
            name: self.name.clone(),
            shapes: self.shapes.clone(),
            settings,
        }
    }

    pub fn kind(&self) -> ViewKind {
        match self.body {
            Body::LinePlot(_) => ViewKind::LinePlot,
            Body::Plot3d { .. } => ViewKind::Plot3d,
            Body::Statistics(_) => ViewKind::Statistics,
        }
    }

    pub fn title(&self) -> String {
        match self.name.trim() {
            "" => self.default_title(),
            name => name.into(),
        }
    }

    pub fn default_title(&self) -> String {
        match self.kind() {
            ViewKind::LinePlot => format!("Line plot {}", self.id),
            ViewKind::Plot3d => format!("3D {}", self.id),
            ViewKind::Statistics => format!("Statistics {}", self.id),
        }
    }

    fn show_in_image(&self) -> bool {
        match &self.body {
            Body::LinePlot(p) => p.settings.show_line,
            Body::Plot3d { view, .. } => view.settings.show_rect,
            Body::Statistics(s) => s.settings.show_region,
        }
    }

    /// Lines of a plot have the colour of their curve, other shapes that of the view.
    fn shape_color(&self, index: usize, colors: &theme::Palette) -> egui::Color32 {
        let style = match &self.body {
            Body::LinePlot(p) => p.settings.line_styles.get(index),
            _ => None,
        };
        match style {
            Some(s) => egui::Color32::from_rgb(s.color[0], s.color[1], s.color[2]),
            None => colors.view_color(self.id),
        }
    }

    fn auto_update(&self) -> bool {
        match &self.body {
            Body::LinePlot(p) => p.settings.auto_update,
            Body::Plot3d { auto_update, .. } => *auto_update,
            Body::Statistics(s) => s.settings.auto_update,
        }
    }

    /// Pushes `shapes` into the widget.
    fn sync_shapes(&mut self) {
        match &mut self.body {
            Body::LinePlot(p) => p.set_lines(self.shapes.iter().map(Shape::line).collect()),
            Body::Statistics(s) => s.shape = stats_shape(self.shapes.first()),
            Body::Plot3d { .. } => {}
        }
        self.needs_update = true;
    }

    /// Accepts `shape` in the form this view uses: lines append to a LinePlot, a 3D view and a
    /// statistics view replace their single shape.
    fn attach(&mut self, shape: Shape) {
        match self.kind() {
            ViewKind::LinePlot => self.shapes.push(shape.with_kind(ShapeKind::Line)),
            ViewKind::Plot3d => self.shapes = vec![shape.with_kind(ShapeKind::Rect)],
            ViewKind::Statistics => self.shapes = vec![shape],
        }
        self.wants_shape = false;
        self.sync_shapes();
    }

    fn recompute(&mut self, frame: &Frame, key: u64, active: usize, current: &Arc<Decoded>) {
        self.last_key = Some(key);
        self.needs_update = false;
        match &mut self.body {
            Body::LinePlot(p) => {
                let parts: Vec<Decoded> = (0..frame.layout.parts.len())
                    .map(|i| {
                        if i == active {
                            (**current).clone()
                        } else {
                            decode(frame, i).unwrap_or_else(|| (**current).clone())
                        }
                    })
                    .collect();
                let plot_parts: Vec<PlotPart<'_>> = parts
                    .iter()
                    .map(|d| PlotPart {
                        label: &d.label,
                        view: &d.view,
                        norming: d.norming,
                    })
                    .collect();
                p.update(&PlotInput {
                    parts: &plot_parts,
                    active: active.min(plot_parts.len().saturating_sub(1)),
                    frame_id: current.frame_id,
                });
            }
            Body::Plot3d { data, .. } => *data = Some((current.clone(), key)),
            Body::Statistics(s) => s.update(&current.view, current.norming),
        }
    }

    /// Settings and the name as a JSON object, for scripts.
    fn settings_json(&self) -> Option<serde_json::Value> {
        let mut value = match &self.body {
            Body::LinePlot(p) => serde_json::to_value(&p.settings),
            Body::Plot3d {
                view, auto_update, ..
            } => {
                let mut value = serde_json::to_value(&view.settings).ok()?;
                value["auto_update"] = (*auto_update).into();
                Ok(value)
            }
            Body::Statistics(s) => serde_json::to_value(&s.settings),
        }
        .ok()?;
        value["name"] = self.name.as_str().into();
        Some(value)
    }

    /// Applies a settings patch; keys not given keep their value.
    fn apply_settings(&mut self, value: serde_json::Value) -> Result<(), String> {
        let name = match value.get("name") {
            Some(name) => name.as_str().ok_or("`name` must be a string")?.to_string(),
            None => self.name.clone(),
        };
        match &mut self.body {
            Body::LinePlot(p) => {
                p.set_settings(serde_json::from_value(value).map_err(|e| e.to_string())?);
            }
            Body::Plot3d {
                view, auto_update, ..
            } => {
                let serde_json::Value::Object(mut fields) = value else {
                    return Err("the settings must be a table".into());
                };
                let auto = fields.remove("auto_update");
                view.settings = serde_json::from_value(serde_json::Value::Object(fields))
                    .map_err(|e| e.to_string())?;
                if let Some(auto) = auto {
                    *auto_update = auto
                        .as_bool()
                        .ok_or_else(|| "`auto_update` must be a boolean".to_string())?;
                }
            }
            Body::Statistics(s) => {
                s.settings = serde_json::from_value(value).map_err(|e| e.to_string())?;
            }
        }
        self.name = name;
        self.needs_update = true;
        Ok(())
    }

    /// What the view shows, without its toolbar.
    pub fn preview_ui(&mut self, ui: &mut egui::Ui, draw: &DrawCtx<'_>) {
        match &mut self.body {
            Body::LinePlot(p) => p.content_ui(ui, false),
            Body::Statistics(s) => s.ui_fields(ui),
            Body::Plot3d { view, data, .. } => {
                view.ui(ui, surface(data.as_ref(), self.shapes.first(), draw));
            }
        }
    }

    /// Names of the settings, for the search.
    pub fn setting_names(&self) -> &'static [&'static str] {
        match self.kind() {
            ViewKind::LinePlot => &[
                "Name of the view",
                "Line names",
                "Line colors",
                "Values: Raw, Linefit, DTrend",
                "Overlay",
                "Draw as line or dots",
                "Suppress zero values",
                "Update on every new frame",
                "Show the lines in the image",
                "Autoscale",
                "Axis ranges",
                "Pixel coordinates on x",
                "Values in pixel units",
                "Same scale on both axes",
                "Legend",
                "Statistics below the plot",
                "Parts",
            ],
            ViewKind::Plot3d => &[
                "Name of the view",
                "Draw as points, mesh or filled",
                "Grid",
                "Show invalid (zero) pixels",
                "Update on every new frame",
                "Scale",
                "Height scale",
                "Stretch to a square",
                "Coordinate axes",
                "Show the area in the image",
            ],
            ViewKind::Statistics => &[
                "Name of the view",
                "Suppress zero values",
                "Values in pixel units",
                "Use the fitted line",
                "Update on every new frame",
                "Show the shape in the image",
            ],
        }
    }

    pub fn settings_ui(&mut self, ui: &mut egui::Ui) {
        self.needs_update |= match &mut self.body {
            Body::LinePlot(p) => p.settings_ui(ui),
            Body::Statistics(s) => s.settings_ui(ui),
            Body::Plot3d {
                view, auto_update, ..
            } => {
                view.settings_ui(ui, auto_update);
                false
            }
        };
    }

    /// Default settings; the names stay.
    pub fn restore_defaults(&mut self) {
        let defaults = Views::default_settings(self.kind());
        match (&mut self.body, defaults) {
            (Body::LinePlot(p), ViewSettings::LinePlot(new)) => {
                let names = std::mem::take(&mut p.settings.line_styles);
                p.set_settings(new);
                for (style, old) in p.settings.line_styles.iter_mut().zip(names) {
                    style.name = old.name;
                }
            }
            (
                Body::Plot3d {
                    view, auto_update, ..
                },
                ViewSettings::Plot3d(new, auto),
            ) => (view.settings, *auto_update) = (new, auto),
            (Body::Statistics(s), ViewSettings::Statistics(new)) => s.settings = new,
            _ => {}
        }
        self.needs_update = true;
    }

    /// Export of a line plot, see [`LinePlot::export`].
    pub fn export(
        &mut self,
        kind: ExportKind,
        path: Option<PathBuf>,
    ) -> Result<Option<PathBuf>, String> {
        match &mut self.body {
            Body::LinePlot(p) => p.export(kind, path),
            _ => Err(format!("{} is not a line plot", self.title())),
        }
    }

    /// Returns the export the user asked for.
    pub fn ui(&mut self, ui: &mut egui::Ui, draw: &DrawCtx<'_>) -> Option<ExportKind> {
        match &mut self.body {
            Body::LinePlot(p) => {
                let resp = p.ui(ui);
                if resp.needs_update {
                    self.needs_update = true;
                }
                return resp.export;
            }
            Body::Statistics(s) => {
                if s.ui(ui) {
                    self.needs_update = true;
                }
            }
            Body::Plot3d {
                view,
                auto_update,
                data,
            } => {
                let narrow = ui.available_width() < 900.0;
                ui.horizontal_wrapped(|ui| {
                    theme::tool_toggle(
                        ui,
                        auto_update,
                        icons::ARROWS_CLOCKWISE,
                        "",
                        "Auto Update: rebuild the surface on every new frame",
                    );
                    if theme::tool_button(
                        ui,
                        icons::ARROW_CLOCKWISE,
                        "",
                        "Update: rebuild the surface from the current frame once",
                    )
                    .clicked()
                    {
                        self.needs_update = true;
                    }
                    theme::divider(ui);
                    view.toolbar(ui, narrow);
                });
                view.ui(ui, surface(data.as_ref(), self.shapes.first(), draw));
            }
        }
        None
    }
}

/// All open analysis views, keyed by id (the number in the tab title).
#[derive(Default)]
pub struct Views {
    pub map: BTreeMap<u32, AnalysisView>,
}

impl Views {
    pub fn from_records(recs: Vec<ViewRecord>) -> Self {
        Self {
            map: recs
                .into_iter()
                .map(|r| (r.id, AnalysisView::from_record(r)))
                .collect(),
        }
    }

    /// Settings of a view as a JSON object, for scripts.
    pub fn settings_json(&self, id: u32) -> Option<serde_json::Value> {
        self.map.get(&id)?.settings_json()
    }

    /// Applies a settings patch to a view; keys not given keep their value.
    pub fn update_settings_json(
        &mut self,
        id: u32,
        patch: serde_json::Value,
    ) -> Result<(), String> {
        let mut value = self
            .settings_json(id)
            .ok_or_else(|| format!("no view {id}"))?;
        let serde_json::Value::Object(patch) = patch else {
            return Err("the settings must be a table".into());
        };
        let serde_json::Value::Object(fields) = &mut value else {
            return Err("the view has no settings table".into());
        };
        for key in patch.keys() {
            if !fields.contains_key(key) {
                return Err(format!("unknown setting '{key}'"));
            }
        }
        fields.extend(patch);
        let view = self
            .map
            .get_mut(&id)
            .ok_or_else(|| format!("no view {id}"))?;
        view.apply_settings(value)
    }

    pub fn records(&self) -> Vec<ViewRecord> {
        self.map.values().map(AnalysisView::record).collect()
    }

    fn default_settings(kind: ViewKind) -> ViewSettings {
        match kind {
            ViewKind::LinePlot => ViewSettings::LinePlot(LinePlotSettings::default()),
            ViewKind::Plot3d => ViewSettings::Plot3d(View3dSettings::default(), true),
            ViewKind::Statistics => ViewSettings::Statistics(StatsSettings {
                show_region: true,
                auto_update: true,
                ..Default::default()
            }),
        }
    }

    /// Creates a view; returns its id.
    pub fn create(&mut self, id: u32, kind: ViewKind, shape: Option<Shape>) -> u32 {
        let mut v = AnalysisView::from_record(ViewRecord {
            id,
            name: String::new(),
            shapes: Vec::new(),
            settings: Self::default_settings(kind),
        });
        if let Some(s) = shape {
            v.attach(s);
        }
        self.map.insert(id, v);
        id
    }

    /// Demo mode: every view follows the live image.
    pub fn set_auto_update_all(&mut self, on: bool) {
        for v in self.map.values_mut() {
            match &mut v.body {
                Body::LinePlot(p) => p.settings.auto_update = on,
                Body::Plot3d { auto_update, .. } => *auto_update = on,
                Body::Statistics(s) => s.settings.auto_update = on,
            }
        }
    }

    /// Takes a closed view out (it can be put back into `map`).
    pub fn remove(&mut self, id: u32) -> Option<AnalysisView> {
        self.map.remove(&id)
    }

    /// Newest line plot: a drawn line can be added to it directly.
    pub fn last_line_plot(&self) -> Option<(u32, String)> {
        let mut views = self.map.values().rev();
        let v = views.find(|v| v.kind() == ViewKind::LinePlot)?;
        Some((v.id, v.title()))
    }

    /// Gives a view a shape; false if there is no such view.
    pub fn attach(&mut self, id: u32, shape: Shape) -> bool {
        let view = self.map.get_mut(&id);
        view.map(|v| v.attach(shape)).is_some()
    }

    /// Removes this line from every line plot; returns the plots that had it.
    pub fn remove_line(&mut self, line: Shape) -> Vec<u32> {
        let mut changed = Vec::new();
        for v in self.map.values_mut() {
            if v.kind() == ViewKind::LinePlot {
                let keep: Vec<bool> = v.shapes.iter().map(|x| *x != line).collect();
                if keep.contains(&false) {
                    // The other lines keep their names and colours.
                    if let Body::LinePlot(p) = &mut v.body {
                        let mut kept = keep.iter();
                        let styles = &mut p.settings.line_styles;
                        styles.retain(|_| kept.next().copied().unwrap_or(true));
                    }
                    v.shapes.retain(|x| *x != line);
                    v.sync_shapes();
                    changed.push(v.id);
                }
            }
        }
        changed
    }

    /// Replaces one shape of a view; false if it does not exist.
    pub fn move_shape(&mut self, id: u32, index: usize, shape: Shape) -> bool {
        let Some(v) = self.map.get_mut(&id) else {
            return false;
        };
        let Some(slot) = v.shapes.get_mut(index) else {
            return false;
        };
        *slot = shape;
        v.sync_shapes();
        true
    }

    /// Overlays for the image view and the attach targets.
    pub fn overlays(&self, colors: &theme::Palette) -> (Vec<Overlay>, Vec<(u32, String)>) {
        let overlays = self
            .map
            .values()
            .filter(|v| v.show_in_image())
            .flat_map(|v| {
                v.shapes.iter().enumerate().map(|(index, &shape)| Overlay {
                    view: v.id,
                    index,
                    shape,
                    color: v.shape_color(index, colors),
                })
            })
            .collect();
        let targets = self.map.values().map(|v| (v.id, v.title())).collect();
        (overlays, targets)
    }

    /// Recomputes stale views. `key` identifies the displayed frame, `active` is the image
    /// view's part, `current` its decoded pixels.
    pub fn refresh(
        &mut self,
        frame: Option<&Arc<Frame>>,
        key: u64,
        active: usize,
        current: Option<&Arc<Decoded>>,
    ) {
        let (Some(frame), Some(current)) = (frame, current) else {
            return;
        };
        for v in self.map.values_mut() {
            if v.wants_shape {
                v.attach(match v.kind() {
                    ViewKind::LinePlot => Shape::middle_line(current.width, current.height),
                    _ => Shape::full_rect(current.width, current.height),
                });
            }
            let new_frame = v.last_key != Some(key);
            if v.needs_update || (v.auto_update() && new_frame) {
                v.recompute(frame, key, active, current);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styles(views: &Views) -> Vec<(String, [u8; 3])> {
        let Body::LinePlot(p) = &views.map[&1].body else {
            panic!("no line plot");
        };
        let styles = p.settings.line_styles.iter();
        styles.map(|s| (s.name.clone(), s.color)).collect()
    }

    #[test]
    fn lines_keep_their_names_and_colours() {
        let line = |y| Shape::new(ShapeKind::Line, [0, y], [9, y]);
        let mut views = Views::default();
        views.create(1, ViewKind::LinePlot, Some(line(0)));
        views.attach(1, line(1));
        views.attach(1, line(2));
        let names = serde_json::json!({"name": "Seam", "line_styles": [
            {"name": "a", "color": [1, 2, 3]}, {"color": [4, 5, 6]}, {"name": "c", "color": [7, 8, 9]},
        ]});
        views.update_settings_json(1, names).unwrap();
        assert_eq!(views.map[&1].title(), "Seam");
        assert_eq!(views.settings_json(1).unwrap()["name"], "Seam");

        assert_eq!(views.remove_line(line(1)), [1]);
        let expected = [("a".into(), [1, 2, 3]), ("c".into(), [7, 8, 9])];
        assert_eq!(styles(&views), expected);
        // The image shows them in the same colours.
        let colors: Vec<_> = views
            .overlays(theme::palettes(crate::actions::Theme::Dark)[0])
            .0
            .iter()
            .map(|o| o.color)
            .collect();
        let rgb = egui::Color32::from_rgb;
        assert_eq!(colors, [rgb(1, 2, 3), rgb(7, 8, 9)]);

        let restored = Views::from_records(views.records());
        assert_eq!(restored.map[&1].title(), "Seam");
        assert_eq!(styles(&restored), expected);

        views.map.get_mut(&1).unwrap().restore_defaults();
        let names: Vec<_> = styles(&views).into_iter().map(|s| s.0).collect();
        assert_eq!(names, ["a", "c"]);
        assert_ne!(styles(&views)[0].1, styles(&views)[1].1);
    }
}
