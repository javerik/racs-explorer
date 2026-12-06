//! Features window: GenICam features by category with editors (F-201..F-207, F-212). Category rail
//! on the left, one row per feature, details below the opened row. Selectors frame the features
//! they select.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use egui::{Align, Color32, Layout, Role, Sense, Stroke, StrokeKind, WidgetInfo};
use rx_camera::aravis_port::genicam::FeatureInfo;
use rx_camera::feature_model::{
    build_tree, format_value, parse_int_input, short_label, snap_int, CategoryGroup, FeatureState,
    TreeNode, Value, ValueKind,
};
use rx_camera::genicam_meta::{GenicamMeta, NameSpace, Visibility};
use rx_script::HostValue;
use serde::{Deserialize, Serialize};

use crate::scripting::ui_ext::{ContextItem, ScriptClick};

use crate::{icons, theme};

/// Height of a feature row (the click target of its label).
const ROW_H: f32 = 38.0;
/// Width of the value editors, so they line up.
const CONTROL_W: f32 = 140.0;
const RAIL_W: f32 = 150.0;
/// Below this width the category rail becomes a drop-down.
const NARROW: f32 = 480.0;

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct FeaturePanelSettings {
    pub visibility: VisibilitySetting,
    /// Features on the Favourites page, in order.
    pub favourites: Vec<String>,
    /// Open category; `None` = Favourites.
    pub page: Option<String>,
}

impl Default for FeaturePanelSettings {
    fn default() -> Self {
        Self {
            visibility: VisibilitySetting::Beginner,
            favourites: [
                "ExposureTime",
                "AcquisitionFrameRate",
                "SensorGain",
                "Width",
                "Height",
                "PixelFormat",
                "TriggerMode",
                "LightBrightness",
                "DeviceTemperature",
            ]
            .map(String::from)
            .to_vec(),
            page: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisibilitySetting {
    Beginner,
    Expert,
    Guru,
}

impl VisibilitySetting {
    fn level(self) -> Visibility {
        match self {
            Self::Beginner => Visibility::Beginner,
            Self::Expert => Visibility::Expert,
            Self::Guru => Visibility::Guru,
        }
    }

    /// The setting that shows features of visibility `v`.
    fn showing(v: Visibility) -> Self {
        match v {
            Visibility::Beginner => Self::Beginner,
            Visibility::Expert => Self::Expert,
            _ => Self::Guru,
        }
    }
}

/// Requests the panel makes of the camera worker.
pub enum FeatureRequest {
    Read(Vec<String>, bool),
    Write(String, Value),
}

#[derive(Default)]
pub struct FeaturePanel {
    pub settings: FeaturePanelSettings,
    /// Streaming (set by the app every frame).
    pub live: bool,
    /// Features the device locks while streaming; still editable live, the worker restarts the
    /// stream around the write (`Session::stream_locked`).
    pub stream_locked: std::sync::Arc<HashSet<String>>,
    meta: Option<std::sync::Arc<GenicamMeta>>,
    tree: Vec<TreeNode>,
    /// Features whose values are kept up to date: the tree, the favourites and the features
    /// that lock others.
    names: Vec<String>,
    pub states: HashMap<String, FeatureState>,
    pub search: String,
    /// Feature (or category) to show once a device is open (`--feature-open`).
    pub open_at_start: Option<String>,
    /// Feature whose details are shown below its row.
    opened: Option<String>,
    /// Text being edited, per editor.
    edit_text: HashMap<egui::Id, String>,
    /// Slider value being dragged per feature, written on release.
    edit_num: HashMap<String, f64>,
    poll_due: HashMap<String, Instant>,
    /// Navigation requested while drawing, applied after the frame.
    goto: Option<String>,
    scroll_to: Option<String>,
    pub requests: Vec<FeatureRequest>,
    /// Script context entries and clicks of this panel (#20), set by the app.
    pub script_menu: Vec<ContextItem>,
    pub script_events: Vec<ScriptClick>,
}

impl FeaturePanel {
    pub fn set_meta(&mut self, meta: Option<std::sync::Arc<GenicamMeta>>) {
        self.meta = meta;
        self.states.clear();
        self.edit_text.clear();
        self.edit_num.clear();
        self.poll_due.clear();
        self.opened = None;
        self.rebuild();
        if let (Some(meta), Some(name)) = (self.meta.clone(), self.open_at_start.take()) {
            self.show_feature(&meta, &name);
        }
    }

    /// Rebuild the tree for the current visibility and request all its values.
    pub fn rebuild(&mut self) {
        self.tree.clear();
        self.names.clear();
        if let Some(meta) = &self.meta {
            self.tree = build_tree(meta, self.settings.visibility.level(), &|_| true);
            let mut names = Vec::new();
            collect(&self.tree, &mut names);
            names.extend(
                self.settings
                    .favourites
                    .iter()
                    .filter(|n| meta.get(n).is_some())
                    .cloned(),
            );
            let causes: Vec<String> = names
                .iter()
                .flat_map(|n| meta.locked_by(n).into_iter().chain(meta.available_by(n)))
                .map(String::from)
                .collect();
            names.extend(causes);
            let mut seen = HashSet::new();
            names.retain(|n| seen.insert(n.clone()));
            self.names = names;
        }
        self.request_all(true);
    }

    pub fn request_all(&mut self, invalidate: bool) {
        if !self.names.is_empty() {
            self.requests
                .push(FeatureRequest::Read(self.names.clone(), invalidate));
        }
    }

    pub fn apply_states(&mut self, states: Vec<(String, FeatureState)>) {
        for (n, s) in states {
            self.states.insert(n, s);
        }
    }

    /// Polling of features with a PollingTime (at most every 500 ms).
    pub fn poll(&mut self) -> Option<Duration> {
        let meta = self.meta.as_ref()?;
        let now = Instant::now();
        let mut due = Vec::new();
        let mut next: Option<Instant> = None;
        for n in &self.names {
            let Some(period) = meta
                .get(n)
                .filter(|m| m.is_polled())
                .and_then(|m| m.polling_time_ms)
            else {
                continue;
            };
            let period = Duration::from_millis(period.max(500));
            let at = *self.poll_due.entry(n.clone()).or_insert(now + period);
            if at <= now {
                due.push(n.clone());
                self.poll_due.insert(n.clone(), now + period);
            } else {
                next = Some(next.map_or(at, |x: Instant| x.min(at)));
            }
        }
        if !due.is_empty() {
            self.requests.push(FeatureRequest::Read(due, true));
        }
        next.map(|t| t.saturating_duration_since(now))
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let Some(meta) = self.meta.clone() else {
            ui.centered_and_justified(|ui| ui.weak("No device open"));
            return;
        };
        let tree = std::mem::take(&mut self.tree);
        let before = self.settings.visibility;
        ui.scope(|ui| {
            let ctl = control_border(ui);
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, ctl);
            let narrow = ui.available_width() < NARROW;
            self.header(ui, narrow);
            if narrow {
                self.page_menu(ui, &meta, &tree);
            }
            ui.separator();
            let full = ui.available_rect_before_wrap();
            let mut main = full;
            if !narrow {
                let mut rail = full;
                rail.set_width(RAIL_W);
                main.min.x = rail.max.x + 16.0;
                ui.painter().vline(
                    rail.max.x + 6.0,
                    full.y_range(),
                    Stroke::new(1.0, theme::of(ui).border),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(rail), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("feature_rail")
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.rail(ui, &meta, &tree));
                });
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(main), |ui| {
                // Every page keeps its own scroll position; a new search starts at the top.
                egui::ScrollArea::vertical()
                    .id_salt(("feature_page", &self.settings.page, &self.search))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Keep the values clear of the floating scroll bar.
                        ui.set_max_width(ui.available_width() - 10.0);
                        self.page(ui, &meta, &tree, narrow);
                    });
            });
            ui.advance_cursor_after_rect(full);
        });
        self.tree = tree;
        if before != self.settings.visibility {
            self.rebuild();
        }
        if let Some(name) = self.goto.take() {
            self.show_feature(&meta, &name);
        }
    }

    /// Open the page of a category, or of a feature with its details unfolded.
    fn show_feature(&mut self, meta: &GenicamMeta, name: &str) {
        let Some(page) = pages(meta)
            .into_iter()
            .find(|c| c == name || meta.features_under(c).iter().any(|f| f == name))
        else {
            return;
        };
        self.search.clear();
        if page != name {
            self.opened = Some(name.to_string());
            self.scroll_to = Some(name.to_string());
        }
        self.settings.page = Some(page);
        let needed = meta.get(name).map(|m| m.visibility).unwrap_or_default();
        if !needed.visible_at(self.settings.visibility.level()) {
            self.settings.visibility = VisibilitySetting::showing(needed);
            self.rebuild();
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, narrow: bool) {
        // Levels + refresh button on the right; the search box takes what is left.
        const RIGHT: f32 = 250.0;
        if narrow {
            let w = ui.available_width();
            self.search_box(ui, w);
            ui.horizontal_wrapped(|ui| self.levels(ui));
        } else {
            ui.horizontal(|ui| {
                let w = ui.available_width() - RIGHT;
                self.search_box(ui, w);
                self.levels(ui);
            });
        }
    }

    fn search_box(&mut self, ui: &mut egui::Ui, width: f32) {
        ui.add_sized(
            [width, 30.0],
            egui::TextEdit::singleline(&mut self.search)
                .align(egui::Align2::LEFT_CENTER)
                .hint_text(format!("{}  Search all features", icons::MAGNIFYING_GLASS)),
        );
    }

    fn levels(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (v, label, tip) in [
            (
                VisibilitySetting::Beginner,
                "Beginner",
                "Show Beginner features only",
            ),
            (
                VisibilitySetting::Expert,
                "Expert",
                "Show Beginner and Expert features",
            ),
            (VisibilitySetting::Guru, "Guru", "Show all features"),
        ] {
            let on = self.settings.visibility == v;
            let stroke = Color32::TRANSPARENT;
            if chip(ui, on, label, stroke).on_hover_text(tip).clicked() {
                self.settings.visibility = v;
            }
        }
        if theme::tool_button(ui, icons::ARROWS_CLOCKWISE, "", "Refresh all values").clicked() {
            self.request_all(true);
        }
    }

    /// Categories shown at the current level: (group, page name, title).
    fn page_list(
        &self,
        meta: &GenicamMeta,
        tree: &[TreeNode],
    ) -> Vec<(CategoryGroup, String, String)> {
        let mut out = Vec::new();
        for g in CategoryGroup::ALL {
            for n in tree.iter().filter(|n| n.is_category) {
                if CategoryGroup::of(&n.name) == g {
                    out.push((g, n.name.clone(), category_title(meta, &n.name)));
                }
            }
        }
        if tree.iter().any(|n| !n.is_category) {
            out.push((CategoryGroup::Other, "Root".into(), "General".into()));
        }
        out
    }

    fn open_page(&mut self, page: Option<String>) {
        self.settings.page = page;
        self.search.clear();
        self.opened = None;
    }

    fn rail(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, tree: &[TreeNode]) {
        ui.spacing_mut().item_spacing.y = 1.0;
        let size = egui::vec2(ui.available_width(), 30.0);
        let searching = !self.search.trim().is_empty();
        let on = !searching && self.settings.page.is_none();
        if flat_button(ui, size, "Favourites", "", on, true).clicked() {
            self.open_page(None);
        }
        let mut group = None;
        for (g, name, title) in self.page_list(meta, tree) {
            if group != Some(g) {
                group = Some(g);
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(6.0);
                    let c = theme::of(ui).muted;
                    ui.label(egui::RichText::new(g.title()).small().color(c));
                });
            }
            let on = !searching && self.settings.page.as_deref() == Some(name.as_str());
            if flat_button(ui, size, &title, "", on, true).clicked() {
                self.open_page(Some(name));
            }
        }
    }

    fn page_menu(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, tree: &[TreeNode]) {
        let current = match &self.settings.page {
            None => "Favourites".to_string(),
            Some(p) => category_title(meta, p),
        };
        let mut pick = None;
        egui::ComboBox::from_id_salt("feature_page_menu")
            .width(ui.available_width())
            .height(600.0)
            .selected_text(current)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(self.settings.page.is_none(), "Favourites")
                    .clicked()
                {
                    pick = Some(None);
                }
                let mut group = None;
                for (g, name, title) in self.page_list(meta, tree) {
                    if group != Some(g) {
                        group = Some(g);
                        muted(ui, g.title());
                    }
                    let on = self.settings.page.as_deref() == Some(name.as_str());
                    if ui.selectable_label(on, title).clicked() {
                        pick = Some(Some(name));
                    }
                }
            });
        if let Some(p) = pick {
            self.open_page(p);
        }
    }

    fn page(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, tree: &[TreeNode], narrow: bool) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let query = self.search.trim().to_lowercase();
        if !query.is_empty() {
            self.results(ui, meta, &query);
            return;
        }
        match self.settings.page.clone() {
            None => {
                if !narrow {
                    page_title(ui, "Favourites");
                }
                let names: Vec<String> = self
                    .settings
                    .favourites
                    .iter()
                    .filter(|n| meta.get(n).is_some())
                    .cloned()
                    .collect();
                if names.is_empty() {
                    muted(
                        ui,
                        "Open any feature and choose \"Add to favourites\" to keep it here.",
                    );
                }
                self.flat_rows(ui, meta, &names);
                self.unavailable_list(ui, meta, &names);
            }
            Some(page) => {
                // The drop-down already names the page in a narrow dock.
                if !narrow {
                    page_title(ui, &category_title(meta, &page));
                }
                let loose: Vec<TreeNode>;
                let nodes: &[TreeNode] = if page == "Root" {
                    loose = tree.iter().filter(|n| !n.is_category).cloned().collect();
                    &loose
                } else {
                    match tree.iter().find(|n| n.name == page) {
                        Some(n) => &n.children,
                        None => {
                            muted(ui, "This category has no features at the current level.");
                            return;
                        }
                    }
                };
                let title = category_title(meta, &page);
                self.nodes(ui, meta, nodes, &[&title]);
                let mut names = Vec::new();
                collect(nodes, &mut names);
                self.unavailable_list(ui, meta, &names);
            }
        }
    }

    fn results(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, query: &str) {
        let level = self.settings.visibility.level();
        let mut seen = HashSet::new();
        let mut unavailable = Vec::new();
        let mut higher: Vec<Visibility> = Vec::new();
        let mut found = false;
        for page in pages(meta) {
            let mut names = Vec::new();
            for f in page_features(meta, &page) {
                let Some(m) = meta.get(&f) else { continue };
                if m.visibility == Visibility::Invisible
                    || !(f.to_lowercase().contains(query)
                        || m.display().to_lowercase().contains(query))
                    || !seen.insert(f.clone())
                {
                    continue;
                }
                if !m.visibility.visible_at(level) {
                    higher.push(m.visibility);
                } else if self.available(&f) {
                    names.push(f);
                } else {
                    unavailable.push(f);
                }
            }
            if !names.is_empty() {
                if found {
                    ui.add_space(16.0);
                }
                found = true;
                page_title(ui, &category_title(meta, &page));
                self.flat_rows(ui, meta, &names);
            }
        }
        if !found {
            muted(
                ui,
                &format!(
                    "No available feature at {} level matches \"{}\".",
                    level.as_str(),
                    self.search.trim()
                ),
            );
        }
        if let Some(next) = higher.iter().min().copied() {
            let n = higher.iter().filter(|v| **v == next).count();
            ui.add_space(12.0);
            let text = format!("Show {n} more at {} level", next.as_str());
            if ui.button(text).clicked() {
                self.settings.visibility = VisibilitySetting::showing(next);
            }
        }
        self.unavailable_list(ui, meta, &unavailable);
    }

    fn available(&self, name: &str) -> bool {
        self.states.get(name).is_none_or(|s| s.available())
    }

    /// Rows outside their category: full names, with the selector values they apply to.
    fn flat_rows(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, names: &[String]) {
        for name in names {
            if !self.available(name) {
                continue;
            }
            let mut scope: Vec<String> = meta
                .selectors_of(name)
                .iter()
                .filter(|s| self.entries(meta, s).len() > 1)
                .filter_map(|s| Some(format_value(meta, s, &self.states.get(s)?.value)))
                .collect();
            scope.sort();
            self.row(ui, meta, name, &[], &scope.join(", "));
        }
    }

    /// Plain features first, then selectors with what they select, then sub-categories.
    /// Unavailable features are left out (see `unavailable_list`).
    fn nodes(
        &mut self,
        ui: &mut egui::Ui,
        meta: &GenicamMeta,
        nodes: &[TreeNode],
        context: &[&str],
    ) {
        let plain = |n: &&TreeNode| !n.is_category && n.children.is_empty();
        for n in nodes.iter().filter(plain) {
            if self.available(&n.name) {
                self.row(ui, meta, &n.name, context, "");
            }
        }
        for n in nodes
            .iter()
            .filter(|n| !n.is_category && !n.children.is_empty())
        {
            if self.available(&n.name) {
                self.selector(ui, meta, n, context);
            }
        }
        let subs: Vec<&TreeNode> = nodes.iter().filter(|n| n.is_category).collect();
        for n in &subs {
            let mut names = Vec::new();
            collect(&n.children, &mut names);
            if !names.iter().any(|f| self.available(f)) {
                continue;
            }
            ui.add_space(8.0);
            let reveal = self.scroll_to.as_ref().is_some_and(|t| names.contains(t));
            let title = category_title(meta, &n.name);
            egui::CollapsingHeader::new(egui::RichText::new(&title).color(theme::of(ui).text))
                .id_salt(("cat", &n.name))
                .default_open(subs.len() <= 3)
                .open(reveal.then_some(true))
                .show_unindented(ui, |ui| self.nodes(ui, meta, &n.children, &[&title]));
        }
    }

    fn selector(
        &mut self,
        ui: &mut egui::Ui,
        meta: &GenicamMeta,
        node: &TreeNode,
        context: &[&str],
    ) {
        let display = display_of(meta, &node.name);
        let title = display.strip_suffix(" Selector").unwrap_or(&display);
        let p = theme::of(ui);
        ui.add_space(12.0);
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(p.round(10))
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let entries = self.entries(meta, &node.name);
                let shown = self
                    .states
                    .get(&node.name)
                    .map(|s| format_value(meta, &node.name, &s.value))
                    .unwrap_or_default();
                let editable = self.editable(meta, &node.name);
                let open = self.opened.as_deref() == Some(node.name.as_str());
                let mut pick = None;
                let mut label = None;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    ui.set_min_height(ROW_H);
                    let w = text_width(ui, title) + 12.0;
                    let r = flat_button(ui, egui::vec2(w, 30.0), title, "", open, false);
                    self.reveal(&node.name, &r);
                    if r.clicked() {
                        self.opened = (!open).then(|| node.name.clone());
                    }
                    label = Some(r.on_hover_text(tooltip(
                        meta,
                        &node.name,
                        self.states.get(&node.name),
                    )));
                    if entries.len() == 1 || (!editable && !entries.is_empty()) {
                        muted(ui, &shown);
                    } else if entries.len() > 4 {
                        egui::ComboBox::from_id_salt(("selector", &node.name))
                            .selected_text(&shown)
                            .height(400.0)
                            .show_ui(ui, |ui| {
                                for (n, d) in &entries {
                                    if ui.selectable_label(*d == shown, d).clicked() {
                                        pick = Some(n.clone());
                                    }
                                }
                            });
                    } else {
                        for (n, d) in &entries {
                            let short = d.strip_prefix(title).map(str::trim);
                            let short = short.filter(|s| !s.is_empty()).unwrap_or(d);
                            let on = *d == shown;
                            if chip(ui, on, short, control_border(ui))
                                .on_hover_text(d)
                                .clicked()
                                && !on
                            {
                                pick = Some(n.clone());
                            }
                        }
                    }
                });
                if let (true, Some(label)) = (entries.is_empty(), &label) {
                    // Integer selectors (GevInterfaceSelector).
                    ui.horizontal(|ui| self.value_editor(ui, meta, &node.name, label.id));
                }
                if let Some(n) = pick {
                    self.requests
                        .push(FeatureRequest::Write(node.name.clone(), Value::Enum(n)));
                }
                if open {
                    // The options are in the header already.
                    self.details(ui, meta, &node.name, false, false);
                }
                let mut inner = vec![title];
                inner.extend_from_slice(context);
                self.nodes(ui, meta, &node.children, &inner);
                ui.add_space(4.0);
            });
    }

    /// Scroll to a feature that was jumped to.
    fn reveal(&mut self, name: &str, r: &egui::Response) {
        if self.scroll_to.as_deref() == Some(name) {
            r.scroll_to_me(Some(Align::Center));
            r.request_focus();
            self.scroll_to = None;
        }
    }

    fn row(
        &mut self,
        ui: &mut egui::Ui,
        meta: &GenicamMeta,
        name: &str,
        context: &[&str],
        scope: &str,
    ) {
        let display = display_of(meta, name);
        let open = self.opened.as_deref() == Some(name);
        let editable = self.editable(meta, name);
        let restarts = editable && self.restarts(name);
        let locked = !editable
            && meta.access_mode(name) != "RO"
            && self.states.get(name).is_some_and(|s| s.locked());
        ui.push_id(("row", name), |ui| {
            let width = ui.available_width();
            let control = if editable {
                CONTROL_W.min(width * 0.5)
            } else {
                let shown = self.shown(meta, name);
                (text_width(ui, &shown) + 8.0).max(70.0).min(width * 0.5)
            };
            let mark = if restarts || locked { 22.0 } else { 0.0 };
            let layout = Layout::left_to_right(Align::Center);
            ui.allocate_ui_with_layout(egui::vec2(width, ROW_H), layout, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let size = egui::vec2((width - control - mark - 6.0).max(60.0), ROW_H);
                let label = short_label(&display, context);
                let r = flat_button(ui, size, label, scope, open, false);
                self.reveal(name, &r);
                if r.clicked() {
                    self.opened = (!open).then(|| name.to_string());
                }
                let r = r.on_hover_text(tooltip(meta, name, self.states.get(name)));
                r.context_menu(|ui| self.script_feature_menu(ui, name));
                if restarts {
                    ui.label(egui::RichText::new(icons::ARROWS_CLOCKWISE).color(warn(ui)))
                        .on_hover_text("Changing this restarts the stream");
                } else if locked {
                    let c = theme::of(ui).muted;
                    ui.label(egui::RichText::new(icons::LOCK_SIMPLE).color(c))
                        .on_hover_text("Locked");
                }
                let rest = egui::vec2(ui.available_width(), ROW_H);
                ui.allocate_ui_with_layout(rest, Layout::right_to_left(Align::Center), |ui| {
                    self.value_editor(ui, meta, name, r.id)
                });
            });
            if open {
                self.details(ui, meta, name, locked, true);
            }
            let y = ui.min_rect().bottom();
            let line = Stroke::new(1.0, theme::of(ui).border);
            ui.painter().hline(ui.min_rect().x_range(), y, line);
        });
    }

    /// Script entries of a feature's context menu (#20).
    fn script_feature_menu(&mut self, ui: &mut egui::Ui, name: &str) {
        if self.script_menu.is_empty() {
            return;
        }
        let mut clicked = None;
        for item in &self.script_menu {
            let response = ui
                .button(&item.label)
                .on_hover_text(format!("Added by {}", item.owner));
            if response.clicked() {
                clicked = Some((item.script, item.id));
                ui.close();
            }
        }
        if let Some((script, id)) = clicked {
            let value = HostValue::Map(BTreeMap::from([(
                "feature".to_string(),
                name.to_owned().into(),
            )]));
            self.script_events.push(ScriptClick { script, id, value });
        }
    }

    /// Value as text; booleans read like their switch.
    fn shown(&self, meta: &GenicamMeta, name: &str) -> String {
        match self.states.get(name).map(|s| &s.value) {
            None => "…".into(),
            Some(Value::Bool(b)) => if *b { "On" } else { "Off" }.into(),
            Some(v) => format_value(meta, name, v),
        }
    }

    fn restarts(&self, name: &str) -> bool {
        self.live && self.stream_locked.contains(name)
    }

    fn editable(&self, meta: &GenicamMeta, name: &str) -> bool {
        let Some(state) = self.states.get(name) else {
            return false;
        };
        let fixed = matches!(state.value, Value::Int(_) | Value::Float(_))
            && num_range(state.info.as_ref()).is_some_and(|(a, b)| a == b);
        let kind = meta.get(name).map(|m| ValueKind::of(&m.kind));
        meta.access_mode(name) != "RO"
            && state.available()
            && !fixed
            && kind != Some(ValueKind::Register)
            && (!state.locked() || self.restarts(name))
    }

    /// Selectable entries of an enumeration: (symbolic name, display name).
    fn entries(&self, meta: &GenicamMeta, name: &str) -> Vec<(String, String)> {
        let Some(m) = meta.get(name) else {
            return Vec::new();
        };
        let info = self.states.get(name).and_then(|s| s.info.as_ref());
        let available = info.and_then(|i| i.entries.as_ref());
        m.entries
            .iter()
            .filter(|e| {
                available.is_none_or(|es| es.iter().any(|a| a.available && a.name == e.name))
            })
            .map(|e| (e.name.clone(), e.display().to_string()))
            .collect()
    }

    fn write(&mut self, name: &str, v: Value) {
        self.requests
            .push(FeatureRequest::Write(name.to_string(), v));
    }

    fn value_editor(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, name: &str, label: egui::Id) {
        let Some(m) = meta.get(name) else { return };
        let Some(state) = self.states.get(name).cloned() else {
            muted(ui, "…");
            return;
        };
        let shown = self.shown(meta, name);
        let kind = ValueKind::of(&m.kind);
        if kind == ValueKind::Command {
            let b = egui::Button::new("Execute");
            let enabled = self.editable(meta, name);
            let r = ui.add_enabled(enabled, b).labelled_by(label);
            if r.clicked() {
                self.write(name, Value::Command);
            }
            return;
        }
        if !self.editable(meta, name) {
            let text = egui::RichText::new(&shown).color(theme::of(ui).muted);
            ui.add(egui::Label::new(text).truncate());
            return;
        }
        let size = egui::vec2(CONTROL_W.min(ui.available_width()), 28.0);
        match &state.value {
            Value::Bool(b) => {
                if switch(ui, *b).labelled_by(label).clicked() {
                    self.write(name, Value::Bool(!b));
                }
            }
            Value::Enum(sym) if is_on_off(&m.entries) => {
                let on = sym == "On";
                if switch(ui, on).labelled_by(label).clicked() {
                    let next = if on { "Off" } else { "On" };
                    self.write(name, Value::Enum(next.into()));
                }
            }
            Value::Enum(_) => {
                if menu_button(ui, size, &shown).labelled_by(label).clicked() {
                    let open = self.opened.as_deref() == Some(name);
                    self.opened = (!open).then(|| name.to_string());
                }
            }
            value => {
                // Plain numbers are shown without their unit, which follows the text box's text.
                let repr = m.representation.as_deref();
                let plain = matches!(repr, None | Some("Linear" | "Logarithmic"));
                let number = match value {
                    Value::Int(i) if plain => Some(*i as f64),
                    Value::Float(f) => Some(*f),
                    _ => None,
                };
                let current = match (value, number) {
                    (Value::Str(s), _) => s.clone(),
                    (_, Some(v)) => {
                        let v = self.edit_num.get(name).copied().unwrap_or(v);
                        match value {
                            Value::Int(_) => format!("{v:.0}"),
                            _ => rx_camera::feature_model::format_g6(v),
                        }
                    }
                    _ => shown.clone(),
                };
                let id = ui.scope_id().with("edit");
                let mut text = self.edit_text.remove(&id).unwrap_or(current.clone());
                let mut edit = egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .align(egui::Align2::LEFT_CENTER);
                if let Some(u) = number.and(m.unit.as_deref()).filter(|u| !u.is_empty()) {
                    edit = edit.suffix(egui::RichText::new(u).color(theme::of(ui).muted));
                }
                if number.is_some() {
                    edit = edit.align(egui::Align2::RIGHT_CENTER);
                }
                let resp = ui.add_sized(size, edit).labelled_by(label);
                if resp.has_focus() {
                    self.edit_text.insert(id, text);
                } else if resp.lost_focus() && text != current {
                    let (enter, escape) = ui.input(|i| {
                        (
                            i.key_pressed(egui::Key::Enter),
                            i.key_pressed(egui::Key::Escape),
                        )
                    });
                    if escape || (number.is_none() && !enter) {
                        return;
                    }
                    match parse_input(value, number.is_some(), repr, &text, state.info.as_ref()) {
                        Some(v) => self.write(name, v),
                        None => log::warn!("{name}: cannot parse \"{text}\""),
                    }
                }
            }
        }
    }

    /// Below an opened row: description, why it is locked, slider or options, technical data.
    fn details(
        &mut self,
        ui: &mut egui::Ui,
        meta: &GenicamMeta,
        name: &str,
        locked: bool,
        options: bool,
    ) {
        let Some(m) = meta.get(name) else { return };
        let state = self.states.get(name).cloned();
        egui::Frame::new()
            .inner_margin(egui::Margin {
                left: 6,
                right: 0,
                top: 2,
                bottom: 10,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 8.0;
                if let Some(d) = m.description.as_ref().or(m.tooltip.as_ref()) {
                    muted(ui, d);
                }
                // While streaming every such feature reports "locked", so the cause is only a hint.
                let streaming = self.restarts(name);
                if locked || streaming {
                    let causes = meta.locked_by(name);
                    if !causes.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(if locked {
                                "Locked, depends on"
                            } else {
                                "Depends on"
                            });
                            self.causes(ui, meta, &causes);
                        });
                    }
                }
                if self.editable(meta, name) {
                    if let Some(s) = &state {
                        self.slider(ui, m.kind.as_str(), name, s);
                        if options {
                            self.options(ui, meta, name, s);
                        }
                    }
                    if self.restarts(name) {
                        ui.colored_label(warn(ui), "Changing this restarts the stream.");
                    }
                }
                if let Some(err) = state.as_ref().and_then(|s| s.error.as_ref()) {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(name);
                    let fav = self.settings.favourites.iter().position(|f| f == name);
                    let text = if fav.is_some() {
                        "Remove from favourites"
                    } else {
                        "Add to favourites"
                    };
                    if link(ui, &format!("{} {text}", icons::STAR)).clicked() {
                        match fav {
                            Some(i) => {
                                self.settings.favourites.remove(i);
                            }
                            None => self.settings.favourites.push(name.to_string()),
                        }
                    }
                });
                egui::CollapsingHeader::new("Technical details")
                    .id_salt(("tech", name))
                    .show_unindented(ui, |ui| technical(ui, meta, name, state.as_ref()));
            });
    }

    fn slider(&mut self, ui: &mut egui::Ui, kind: &str, name: &str, state: &FeatureState) {
        let current = match state.value {
            Value::Int(i) => i as f64,
            Value::Float(f) => f,
            _ => return,
        };
        let Some((min, max)) = num_range(state.info.as_ref()) else {
            return;
        };
        // Type limits (e.g. 0..2^32) make no useful slider.
        if max - min > 2e9 {
            return;
        }
        let int = ValueKind::of(kind) == ValueKind::Int;
        let inc = num_inc(state.info.as_ref());
        let mut v = self.edit_num.get(name).copied().unwrap_or(current);
        ui.spacing_mut().slider_width = ui.available_width();
        let mut s = egui::Slider::new(&mut v, min..=max)
            .show_value(false)
            .logarithmic(min > 0.0 && max / min >= 1000.0);
        if int {
            s = s.step_by(inc.unwrap_or(1.0));
        }
        let r = ui.add(s);
        let mut commit = None;
        if r.changed() {
            if r.dragged() {
                self.edit_num.insert(name.to_string(), v);
            } else {
                commit = Some(v);
            }
        }
        if r.drag_stopped() {
            commit = self.edit_num.remove(name).or(commit);
        }
        if let Some(v) = commit.filter(|v| *v != current) {
            let v = if int {
                Value::Int(snap_int(v, Some(min), Some(max), inc))
            } else {
                Value::Float(v)
            };
            self.write(name, v);
        }
        ui.horizontal(|ui| {
            muted(ui, &min.to_string());
            if let Some(i) = inc {
                muted(ui, &format!("step {i}"));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                muted(ui, &max.to_string())
            });
        });
    }

    fn options(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, name: &str, state: &FeatureState) {
        let (Value::Enum(sym), Some(m)) = (&state.value, meta.get(name)) else {
            return;
        };
        if is_on_off(&m.entries) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for (n, d) in self.entries(meta, name) {
                let on = n == *sym;
                let entry = m.entries.iter().find(|e| e.name == n);
                let tip = entry.and_then(|e| e.description.as_ref().or(e.tooltip.as_ref()));
                let r = chip(ui, on, &d, control_border(ui));
                let r = r.on_hover_text(tip.unwrap_or(&n));
                if r.clicked() && !on {
                    self.write(name, Value::Enum(n));
                }
            }
        });
    }

    /// Links to the features that lock a feature or make it unavailable.
    fn causes(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, causes: &[&str]) {
        for c in causes.iter().take(3) {
            let mut text = display_of(meta, c);
            if let Some(s) = self.states.get(*c) {
                let v = match &s.value {
                    Value::None => None,
                    Value::Bool(b) => Some(if *b { "On" } else { "Off" }.to_string()),
                    v => Some(format_value(meta, c, v)),
                };
                if let Some(v) = v {
                    text = format!("{text}: {v}");
                }
            }
            if link(ui, &text).clicked() {
                self.goto = Some(c.to_string());
            }
        }
    }

    fn unavailable_list(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, names: &[String]) {
        let names: Vec<&String> = names.iter().filter(|n| !self.available(n)).collect();
        if names.is_empty() {
            return;
        }
        ui.add_space(12.0);
        let reveal = self.scroll_to.as_ref().is_some_and(|t| names.contains(&t));
        let text = format!("{} unavailable with current settings", names.len());
        egui::CollapsingHeader::new(egui::RichText::new(text).color(theme::of(ui).muted))
            .id_salt("unavailable")
            .open(reveal.then_some(true))
            .show_unindented(ui, |ui| {
                for name in names {
                    ui.horizontal_wrapped(|ui| {
                        ui.set_min_height(28.0);
                        let c = theme::of(ui).muted;
                        let r = ui
                            .label(egui::RichText::new(display_of(meta, name)).color(c))
                            .on_hover_text(tooltip(meta, name, None));
                        if self.scroll_to.as_ref() == Some(name) {
                            r.scroll_to_me(Some(Align::Center));
                            self.scroll_to = None;
                        }
                        let causes = meta.available_by(name);
                        self.causes(ui, meta, &causes);
                    });
                }
            });
        ui.add_space(12.0);
    }
}

fn collect(nodes: &[TreeNode], out: &mut Vec<String>) {
    for n in nodes {
        if !n.is_category {
            out.push(n.name.clone());
        }
        collect(&n.children, out);
    }
}

/// Top-level categories in document order, then `Root` for features outside any category.
fn pages(meta: &GenicamMeta) -> Vec<String> {
    let Some(root) = meta.get("Root") else {
        return Vec::new();
    };
    let is_cat = |n: &&String| meta.get(n).is_some_and(|m| m.kind == "Category");
    let mut out: Vec<String> = root.features.iter().filter(is_cat).cloned().collect();
    out.push("Root".into());
    out
}

fn page_features(meta: &GenicamMeta, page: &str) -> Vec<String> {
    match meta.get("Root") {
        Some(root) if page == "Root" => root
            .features
            .iter()
            .filter(|n| meta.get(n).is_some_and(|m| m.kind != "Category"))
            .cloned()
            .collect(),
        _ => meta.features_under(page),
    }
}

fn display_of(meta: &GenicamMeta, name: &str) -> String {
    meta.get(name)
        .map(|m| m.display().to_string())
        .unwrap_or_else(|| name.to_string())
}

fn category_title(meta: &GenicamMeta, name: &str) -> String {
    if name == "Root" {
        return "General".into();
    }
    let d = display_of(meta, name);
    d.strip_suffix(" Control").map(String::from).unwrap_or(d)
}

fn is_on_off(entries: &[rx_camera::genicam_meta::EnumEntryMeta]) -> bool {
    entries.len() == 2
        && ["On", "Off"]
            .iter()
            .all(|n| entries.iter().any(|e| e.name == *n))
}

fn parse_input(
    value: &Value,
    number: bool,
    repr: Option<&str>,
    text: &str,
    info: Option<&FeatureInfo>,
) -> Option<Value> {
    match value {
        Value::Str(_) => Some(Value::Str(text.to_string())),
        Value::Int(_) if !number => parse_int_input(repr, text).map(Value::Int),
        _ => {
            let v: f64 = text.trim().replace(',', ".").parse().ok()?;
            if !v.is_finite() {
                return None;
            }
            let (min, max) = num_range(info).unzip();
            Some(match value {
                Value::Int(_) => Value::Int(snap_int(v, min, max, num_inc(info))),
                _ => Value::Float(v.max(min.unwrap_or(f64::MIN)).min(max.unwrap_or(f64::MAX))),
            })
        }
    }
}

fn technical(ui: &mut egui::Ui, meta: &GenicamMeta, name: &str, state: Option<&FeatureState>) {
    let Some(m) = meta.get(name) else { return };
    let ns = if m.namespace == NameSpace::Standard {
        "Std"
    } else {
        "Cust"
    };
    let mut lines = vec![
        format!("{ns}::{name}"),
        format!("Type: {}", m.kind),
        format!("Access: {}", meta.access_mode(name)),
        format!("Visibility: {}", m.visibility.as_str()),
    ];
    if let Some(c) = &m.cachable {
        lines.push(format!("Caching: {c}"));
    }
    if m.streamable {
        lines.push("Streamable: yes".into());
    }
    if let Some(p) = m.polling_time_ms {
        lines.push(format!("Polling time: {p} ms"));
    }
    if let Some(i) = state.and_then(|s| s.info.as_ref()) {
        if let (Some(a), Some(b)) = (&i.min, &i.max) {
            lines.push(format!("Range: {a:?} … {b:?}"));
        }
        if let Some(inc) = &i.inc {
            lines.push(format!("Increment: {inc:?}"));
        }
        lines.push(format!("Available: {}  Locked: {}", i.available, i.locked));
    }
    if let Some(len) = m.max_length {
        lines.push(format!("Max length: {len}"));
    }
    for e in &m.entries {
        let v = e.value.unwrap_or_default();
        lines.push(format!("0x{v:X}  {v:>10}  {}", e.name));
    }
    ui.monospace(lines.join("\n"));
}

fn tooltip(meta: &GenicamMeta, name: &str, state: Option<&FeatureState>) -> String {
    let mut s = meta
        .get(name)
        .and_then(|m| m.tooltip.clone().or(m.description.clone()))
        .unwrap_or_else(|| name.to_string());
    if let Some((a, b)) = num_range(state.and_then(|s| s.info.as_ref())) {
        s.push_str(&format!("\nMin: {a}  Max: {b}"));
    }
    s
}

fn as_f64(v: &rx_camera::aravis_port::genicam::Value) -> Option<f64> {
    use rx_camera::aravis_port::genicam::Value as V;
    match v {
        V::Int(i) => Some(*i as f64),
        V::Float(f) => Some(*f),
        #[allow(unreachable_patterns)]
        _ => None,
    }
}

/// Minimum and maximum, when the device reports both.
fn num_range(info: Option<&FeatureInfo>) -> Option<(f64, f64)> {
    let i = info?;
    Some((as_f64(i.min.as_ref()?)?, as_f64(i.max.as_ref()?)?))
}

fn num_inc(info: Option<&FeatureInfo>) -> Option<f64> {
    as_f64(info?.inc.as_ref()?).filter(|v| *v > 0.0)
}

// --- widgets -------------------------------------------------------------------------------

/// Outline of editable controls, ≥ 3:1 against the surfaces (the theme's border is decorative).
fn control_border(ui: &egui::Ui) -> Color32 {
    theme::of(ui).control
}

fn warn(ui: &egui::Ui) -> Color32 {
    theme::of(ui).warn_text
}

fn muted(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let c = theme::of(ui).muted;
    ui.label(egui::RichText::new(text).color(c))
}

fn link(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let c = theme::of(ui).link;
    ui.link(egui::RichText::new(text).color(c))
}

fn page_title(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .size(18.0)
            .color(theme::of(ui).text),
    );
    ui.add_space(6.0);
}

fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(text.to_string(), font, Color32::WHITE)
        .size()
        .x
}

/// Option pill, filled when selected.
fn chip(ui: &mut egui::Ui, on: bool, text: &str, outline: Color32) -> egui::Response {
    let p = theme::of(ui);
    let (fill, color, line) = if on {
        p.selected(p.fill)
    } else {
        (Color32::TRANSPARENT, p.text, outline)
    };
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(color))
            .selected(on)
            .fill(fill)
            .stroke(Stroke::new(1.0, line))
            .min_size(egui::vec2(28.0, 28.0)),
    )
}

/// Focus ring / hover fill shared by the painted buttons below.
fn paint_state(ui: &egui::Ui, rect: egui::Rect, r: &egui::Response, fill: Option<Color32>) {
    let hover = r.hovered().then(|| theme::of(ui).raised);
    if let Some(c) = fill.or(hover) {
        ui.painter().rect_filled(rect, theme::of(ui).round(6), c);
    }
    if r.has_focus() {
        let s = Stroke::new(2.0, theme::of(ui).focus);
        ui.painter()
            .rect_stroke(rect, theme::of(ui).round(6), s, StrokeKind::Inside);
    }
}

fn line_of(
    ui: &egui::Ui,
    text: &str,
    size: f32,
    color: Color32,
    w: f32,
) -> std::sync::Arc<egui::Galley> {
    let font = egui::FontId::proportional(size);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(w);
    ui.painter().layout_job(job)
}

/// Frameless, left-aligned button with an optional second line. `filled` marks the selection
/// with a background (the category rail).
fn flat_button(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    text: &str,
    sub: &str,
    selected: bool,
    filled: bool,
) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    r.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, text));
    if ui.is_rect_visible(rect) {
        let p = theme::of(ui);
        paint_state(ui, rect, &r, (selected && filled).then_some(p.raised));
        let color = p.text;
        let w = rect.width() - 12.0;
        let main = line_of(ui, text, 14.0, color, w);
        let sub = (!sub.is_empty()).then(|| line_of(ui, sub, 11.5, p.muted, w));
        let h = main.size().y + sub.as_ref().map_or(0.0, |s| s.size().y);
        let pos = egui::pos2(rect.left() + 6.0, rect.center().y - h / 2.0);
        let below = pos + egui::vec2(0.0, main.size().y);
        ui.painter().galley(pos, main, color);
        if let Some(s) = sub {
            ui.painter().galley(below, s, p.muted);
        }
    }
    r
}

/// Current value of an enumeration, right-aligned with a caret.
fn menu_button(ui: &mut egui::Ui, size: egui::Vec2, text: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    r.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    if ui.is_rect_visible(rect) {
        let p = theme::of(ui);
        let line = Stroke::new(1.0, control_border(ui));
        ui.painter()
            .rect(rect, p.round(8), p.surface, line, StrokeKind::Inside);
        paint_state(ui, rect, &r, None);
        let caret = line_of(ui, icons::CARET_DOWN, 12.0, p.muted, 20.0);
        let main = line_of(ui, text, 14.0, p.text, rect.width() - 32.0);
        let y = rect.center().y;
        let x = rect.right() - 8.0 - caret.size().x;
        let at = |x: f32, h: f32| egui::pos2(x, y - h / 2.0);
        let main_at = at(x - 6.0 - main.size().x, main.size().y);
        ui.painter().galley(at(x, caret.size().y), caret, p.muted);
        ui.painter().galley(main_at, main, p.text);
    }
    r.on_hover_text(text)
}

/// On/off switch with its state in words.
fn switch(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(72.0, 28.0), Sense::click());
    let enabled = ui.is_enabled();
    let word = if on { "On" } else { "Off" };
    r.widget_info(|| WidgetInfo::selected(Role::Switch, enabled, on, word));
    if ui.is_rect_visible(rect) {
        let p = theme::of(ui);
        paint_state(ui, rect, &r, None);
        let min = egui::pos2(rect.right() - 40.0, rect.center().y - 10.0);
        let track = egui::Rect::from_min_size(min, egui::vec2(36.0, 20.0));
        let (fill, line, knob, x) = if on {
            (
                theme::of(ui).fill,
                theme::of(ui).focus,
                Color32::WHITE,
                track.right() - 10.0,
            )
        } else {
            let c = Color32::TRANSPARENT;
            (c, control_border(ui), p.muted, track.left() + 10.0)
        };
        let line = Stroke::new(1.0, line);
        ui.painter().rect(track, 10, fill, line, StrokeKind::Inside);
        let center = egui::pos2(x, track.center().y);
        ui.painter().circle_filled(center, 6.0, knob);
        let t = line_of(ui, word, 14.0, p.muted, 30.0);
        let pos = egui::pos2(
            track.left() - 6.0 - t.size().x,
            rect.center().y - t.size().y / 2.0,
        );
        ui.painter().galley(pos, t, p.muted);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<RegisterDescription>
  <Category Name="Root"><pFeature>Cat</pFeature></Category>
  <Category Name="Cat"><pFeature>A</pFeature><pFeature>B</pFeature><pFeature>G</pFeature><pFeature>RO</pFeature></Category>
  <Integer Name="RO"><ImposedAccessMode>RO</ImposedAccessMode><Value>4</Value></Integer>
  <Integer Name="A"><Value>1</Value></Integer>
  <Integer Name="B"><Value>2</Value></Integer>
  <Integer Name="G"><Visibility>Guru</Visibility><Value>3</Value></Integer>
</RegisterDescription>"#;

    fn panel() -> FeaturePanel {
        let mut p = FeaturePanel::default();
        p.settings.page = Some("Cat".into());
        p.set_meta(Some(GenicamMeta::parse(XML).unwrap().into()));
        let state = |v| FeatureState {
            value: Value::Int(v),
            info: None,
            error: None,
        };
        p.apply_states(vec![
            ("A".into(), state(1)),
            ("B".into(), state(2)),
            ("RO".into(), state(4)),
        ]);
        p.requests.clear();
        p
    }

    fn frame(ctx: &egui::Context, p: &mut FeaturePanel, events: Vec<egui::Event>) {
        frame_at(ctx, p, events, 640.0);
    }

    fn frame_at(ctx: &egui::Context, p: &mut FeaturePanel, events: Vec<egui::Event>, w: f32) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, 600.0),
            )),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| p.ui(ui)).textures_delta.clear();
    }

    fn click(ctx: &egui::Context, p: &mut FeaturePanel, pos: egui::Pos2) {
        frame(ctx, p, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let e = egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(ctx, p, vec![e]);
        }
        frame(ctx, p, vec![]);
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// y positions of the editors of A and B.
    fn editors(ctx: &egui::Context, p: &mut FeaturePanel) -> [egui::Pos2; 2] {
        let mut found: Vec<(egui::Id, egui::Pos2)> = Vec::new();
        for y in (60..300).step_by(8) {
            let pos = egui::pos2(580.0, y as f32);
            click(ctx, p, pos);
            if let Some(id) = p.edit_text.keys().next() {
                if found.last().is_none_or(|f| f.0 != *id) {
                    found.push((*id, pos));
                }
            }
        }
        click(ctx, p, egui::pos2(400.0, 590.0));
        assert_eq!(found.len(), 2);
        [found[0].1, found[1].1]
    }

    fn writes(p: &mut FeaturePanel) -> Vec<(String, Value)> {
        std::mem::take(&mut p.requests)
            .into_iter()
            .filter_map(|r| match r {
                FeatureRequest::Write(n, v) => Some((n, v)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn typed_numbers_are_written_once_and_escape_discards() {
        let ctx = egui::Context::default();
        let mut p = panel();
        let [a, b] = editors(&ctx, &mut p);
        assert!(writes(&mut p).is_empty(), "focusing writes nothing");

        let type_7 = || vec![key(egui::Key::End), egui::Event::Text("7".into())];
        click(&ctx, &mut p, a);
        frame(&ctx, &mut p, type_7());
        frame(&ctx, &mut p, vec![key(egui::Key::Enter)]);
        frame(&ctx, &mut p, vec![]);
        assert_eq!(writes(&mut p), [("A".to_string(), Value::Int(17))]);

        click(&ctx, &mut p, a);
        frame(&ctx, &mut p, type_7());
        frame(&ctx, &mut p, vec![key(egui::Key::Escape)]);
        frame(&ctx, &mut p, vec![]);
        assert!(writes(&mut p).is_empty());

        // Moving on to another editor commits, in both directions.
        click(&ctx, &mut p, a);
        frame(&ctx, &mut p, type_7());
        click(&ctx, &mut p, b);
        assert_eq!(writes(&mut p), [("A".to_string(), Value::Int(17))]);
        frame(&ctx, &mut p, type_7());
        click(&ctx, &mut p, a);
        assert_eq!(writes(&mut p), [("B".to_string(), Value::Int(27))]);
    }

    #[test]
    fn draws_at_any_dock_width() {
        let ctx = egui::Context::default();
        let mut p = panel();
        p.opened = Some("A".into());
        for w in (20..700).step_by(20) {
            frame_at(&ctx, &mut p, vec![], w as f32);
        }
    }

    #[test]
    fn jumping_to_a_feature_raises_the_level() {
        let mut p = panel();
        p.settings.page = None;
        let meta = p.meta.clone().unwrap();
        p.show_feature(&meta, "G");
        assert_eq!(p.settings.page.as_deref(), Some("Cat"));
        assert_eq!(p.settings.visibility, VisibilitySetting::Guru);
        assert_eq!(p.opened.as_deref(), Some("G"));
    }
}
