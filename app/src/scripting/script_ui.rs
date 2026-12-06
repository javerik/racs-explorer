//! Host side of `rx.ui` (#16): draws the windows and panels of scripts from its own copy of their
//! widget trees and sends events back. A window disappears when its script is no longer running.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use egui::{Align, Color32, ColorImage, Layout, Response, RichText, TextureHandle, Ui};
use rx_script::api::ui::{apply, Kind, UiApi, UiChild, UiEvent, UiNode, UiPatch};
use rx_script::api::ui_ext::UiExtApi;
use rx_script::api::ui_stock::UiStockApi;
use rx_script::{ApiModule, HookEvent, HostRequest, HostValue, Origin, ScriptId, ScriptState};

use crate::app::ExplorerApp;
use crate::icons;

/// Shortest time between two `change` events of a widget while the user drags or types.
const CHANGE_INTERVAL: f64 = 0.1;

/// The `rx_script::ApiModule`s of this namespace.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    vec![Arc::new(UiApi), Arc::new(UiExtApi), Arc::new(UiStockApi)]
}

/// This namespace's part of [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    windows: Vec<ScriptWindow>,
    /// Events for scripts, kept while a script's queue is full.
    outbox: VecDeque<(ScriptId, HookEvent)>,
}

/// A window or panel of a script.
pub struct ScriptWindow {
    pub script: ScriptId,
    /// Name of the script or plugin, part of the title.
    pub owner: String,
    instance: i64,
    tree: UiNode,
    local: Local,
}

impl State {
    /// Every open window and panel, for the plugin manager.
    pub fn windows(&self) -> &[ScriptWindow] {
        &self.windows
    }

    /// Mutable access for applying a saved layout (#20).
    pub(crate) fn windows_mut(&mut self) -> &mut Vec<ScriptWindow> {
        &mut self.windows
    }

    /// Draws the docked panels or the floating windows; `draw` returns `false` when the user closes
    /// one.
    fn show(&mut self, docked: bool, time: f64, mut draw: impl FnMut(&mut ScriptWindow) -> bool) {
        let outbox = &mut self.outbox;
        self.windows.retain_mut(|w| {
            // A script's central-area tree (#34) is drawn by `draw_central`.
            if docked != (w.side() != "float") || w.is_central() {
                return true;
            }
            let open = !w.tree.flag("visible", true) || draw(w);
            w.local.finish(&mut w.tree, time);
            if !open {
                let id = w.tree.id.clone();
                w.local.events.push((id, "close", HostValue::Nil));
            }
            w.send_events(outbox);
            open
        });
    }

    /// Draws a script's central-area tree (#34) into `ui`; `false` if the script has none.
    pub(crate) fn draw_central(&mut self, ui: &mut Ui, script: ScriptId) -> bool {
        let time = ui.input(|i| i.time);
        let waiting = self.outbox.len();
        let central = self
            .windows
            .iter_mut()
            .find(|w| w.script == script && w.is_central());
        let Some(w) = central else {
            return false;
        };
        if w.tree.flag("visible", true) {
            w.body(ui);
        }
        w.local.finish(&mut w.tree, time);
        w.send_events(&mut self.outbox);
        if self.outbox.len() > waiting {
            // `tick` sends them.
            ui.ctx().request_repaint();
        }
        true
    }
}

impl ScriptWindow {
    pub fn title(&self) -> String {
        match self.tree.text("title") {
            "" => self.owner.clone(),
            title => format!("{title} — {}", self.owner),
        }
    }

    /// The window holds the script's tree for the central area (#34), not a window.
    pub(crate) fn is_central(&self) -> bool {
        self.tree.id == super::stock_central::WINDOW
    }

    /// Queues the events of this frame for the script.
    fn send_events(&mut self, outbox: &mut VecDeque<(ScriptId, HookEvent)>) {
        for (id, event, value) in self.local.events.drain(..) {
            let event = UiEvent {
                window: self.tree.id.clone(),
                instance: self.instance,
                id,
                event: event.into(),
                value,
            };
            outbox.push_back((self.script, event.into_hook()));
        }
    }

    /// The tree the script described (for layouts, #20).
    pub(crate) fn tree(&self) -> &UiNode {
        &self.tree
    }

    /// `left`, `right`, `bottom` or `float`
    pub(crate) fn side(&self) -> &str {
        match (self.tree.kind, self.tree.text("side")) {
            (Kind::Panel, "") => "right",
            (Kind::Panel, side) => side,
            _ => "float",
        }
    }

    /// Puts a script panel where a saved layout (#20) had it.
    pub(crate) fn apply_layout(&mut self, side: &str, width: Option<f32>, height: Option<f32>) {
        if self.tree.kind == Kind::Panel && ["left", "right", "bottom", "float"].contains(&side) {
            self.tree.props.insert("side".into(), side.into());
        }
        if let Some(width) = width {
            self.tree
                .props
                .insert("width".into(), HostValue::Float(width as f64));
        }
        if let Some(height) = height {
            self.tree
                .props
                .insert("height".into(), HostValue::Float(height as f64));
        }
    }

    fn egui_id(&self) -> egui::Id {
        egui::Id::unique(("script_ui", self.script.0, &self.tree.id))
    }

    fn size(&self, name: &str, default: f32) -> f32 {
        size(&self.tree, name).unwrap_or(default)
    }

    fn body(&mut self, ui: &mut Ui) {
        if !self.tree.flag("enabled", true) {
            ui.disable();
        }
        children_ui(ui, &mut self.tree, &mut self.local);
    }
}

/// Answers a request of this namespace.
pub fn handle(app: &mut ExplorerApp, ctx: &egui::Context, mut req: HostRequest) {
    if !matches!(req.op.as_str(), "open" | "patch" | "close") {
        return super::ui_ext::handle(app, ctx, req);
    }
    let script = req.script;
    let payload = req.payload.take();
    let owner = app
        .scripting
        .script(script)
        .map(|s| match &s.info().origin {
            Origin::File(path) => path.file_name().unwrap_or_default().display().to_string(),
            _ => s.info().name.clone(),
        });
    let windows = &mut app.scripting.ui.windows;
    match (req.op.as_str(), req.args.first()) {
        ("open", Some(HostValue::Int(instance))) => {
            let Some(Ok(tree)) = payload.map(|p| p.downcast::<UiNode>()) else {
                return req.reply.fail("no widget tree");
            };
            // The user may have closed a window of this id, and the script does not know yet.
            windows.retain(|w| w.script != script || w.tree.id != tree.id);
            windows.push(ScriptWindow {
                script,
                owner: owner.unwrap_or_default(),
                instance: *instance,
                tree: *tree,
                local: Local::default(),
            });
        }
        ("patch", Some(HostValue::Str(id))) => {
            let Some(Ok(patches)) = payload.map(|p| p.downcast::<Vec<UiPatch>>()) else {
                return req.reply.fail("no patches");
            };
            // No error if it is gone: the script learns that from the `close` event.
            let window = windows
                .iter_mut()
                .find(|w| w.script == script && w.tree.id == *id);
            if let Some(w) = window {
                for patch in *patches {
                    w.local.forget(&patch);
                    apply(&mut w.tree, patch);
                }
            }
        }
        ("close", Some(HostValue::Str(id))) => {
            windows.retain(|w| w.script != script || w.tree.id != *id);
        }
        _ => return req.unsupported(),
    }
    req.reply.ok(Vec::new());
}

/// Once per frame: floating windows, events, windows of scripts that ended.
pub fn tick(app: &mut ExplorerApp, ctx: &egui::Context) {
    let mut state = std::mem::take(&mut app.scripting.ui);
    let running = |id| app.scripting.state(id) == Some(ScriptState::Running);
    state.windows.retain(|w| running(w.script));

    state.show(false, ctx.input(|i| i.time), |w| {
        let mut open = true;
        let size = egui::vec2(w.size("width", 340.0), w.size("height", 200.0));
        // Several windows of a script do not cover each other completely.
        let shift = egui::Vec2::splat(24.0 * (w.instance % 8) as f32);
        egui::Window::new(w.title())
            .id(w.egui_id())
            .open(&mut open)
            .default_pos(ctx.content_rect().center() - size / 2.0 + shift)
            .default_size(size)
            .show(ctx, |ui| w.body(ui));
        open
    });

    // Events of a script stay in order: after one that does not fit, the others wait too.
    let mut full = HashSet::new();
    state.outbox.retain(|(id, event)| {
        let Some(script) = app.scripting.script(*id) else {
            return false;
        };
        if full.contains(id) || !script.deliver(event.clone()) {
            full.insert(*id);
            return running(*id);
        }
        false
    });
    if !state.outbox.is_empty() {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    app.scripting.ui = state;
}

/// Docked panels, drawn before the central panel takes the remaining space.
pub fn panels(app: &mut ExplorerApp, ui: &mut Ui) {
    let pal = crate::theme::of(ui);
    let frame = egui::Frame::new()
        .fill(pal.surface)
        .inner_margin(egui::Margin::same(10))
        .stroke(egui::Stroke::new(1.0, pal.border));
    let state = &mut app.scripting.ui;
    let waiting = state.outbox.len();
    state.show(true, ui.input(|i| i.time), |w| {
        let (panel, size) = match w.side() {
            "left" => (egui::Panel::left(w.egui_id()), w.size("width", 300.0)),
            "bottom" => (egui::Panel::bottom(w.egui_id()), w.size("height", 200.0)),
            _ => (egui::Panel::right(w.egui_id()), w.size("width", 300.0)),
        };
        let mut open = true;
        let panel = panel.resizable(true).default_size(size).frame(frame);
        panel.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(w.title()).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if crate::theme::tool_button(ui, icons::X, "", "Close").clicked() {
                        open = false;
                    }
                });
            });
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| w.body(ui));
        });
        open
    });
    if state.outbox.len() > waiting {
        // `tick` sends them.
        ui.ctx().request_repaint();
    }
}

/// What the GUI keeps for a window besides the script's tree.
#[derive(Default)]
pub(crate) struct Local {
    /// Inputs the user is changing, by widget id.
    edits: HashMap<String, Edit>,
    images: HashMap<String, Image>,
    /// Widget id, event, value
    events: Vec<(String, &'static str, HostValue)>,
}

struct Edit {
    value: HostValue,
    /// The script does not know `value` yet.
    unsent: bool,
    sent: f64,
    /// The widget was drawn in this frame and the user is still at it.
    active: bool,
}

enum Image {
    Loading(Receiver<Option<ColorImage>>),
    Ready(TextureHandle),
    Failed,
}

impl Local {
    /// The value to show: the user's while they edit, else the script's.
    fn value<'a>(&'a self, node: &'a UiNode) -> Option<&'a HostValue> {
        let edit = self.edits.get(&node.id).map(|edit| &edit.value);
        edit.or_else(|| node.props.get("value"))
    }

    fn number(&self, node: &UiNode) -> f64 {
        match self.value(node) {
            Some(HostValue::Int(v)) => *v as f64,
            Some(HostValue::Float(v)) => *v,
            _ => 0.0,
        }
    }

    /// A choice that is final at once.
    fn set(&mut self, node: &mut UiNode, value: HostValue) {
        node.props.insert("value".into(), value.clone());
        self.events.push((node.id.clone(), "change", value));
    }

    /// An input that changes continuously; `value` is new if there is one.
    fn edit(&mut self, node: &UiNode, value: Option<HostValue>, active: bool) {
        if let Some(value) = value {
            let edit = self.edits.entry(node.id.clone()).or_insert(Edit {
                value: HostValue::Nil,
                unsent: false,
                sent: f64::NEG_INFINITY,
                active,
            });
            edit.value = value;
            edit.unsent = true;
        }
        if let Some(edit) = self.edits.get_mut(&node.id) {
            edit.active = active;
        }
    }

    /// After drawing: reports edits that are due, and ends those of widgets that are no longer
    /// active or were not drawn (e.g. on a hidden tab).
    fn finish(&mut self, tree: &mut UiNode, time: f64) {
        let events = &mut self.events;
        self.edits.retain(|id, edit| {
            let Some(node) = tree.find_mut(id) else {
                return false;
            };
            if edit.unsent && (!edit.active || time - edit.sent >= CHANGE_INTERVAL) {
                edit.unsent = false;
                edit.sent = time;
                node.props.insert("value".into(), edit.value.clone());
                // Before a `submit` of the same frame.
                events.insert(0, (id.clone(), "change", edit.value.clone()));
            }
            std::mem::take(&mut edit.active)
        });
    }

    /// Reports the edits of this frame and returns the events to send.
    pub(crate) fn finish_events(&mut self, tree: &mut UiNode, time: f64) -> Vec<Event> {
        self.finish(tree, time);
        std::mem::take(&mut self.events)
    }

    /// Drops what belongs to widgets a patch replaces.
    pub(crate) fn forget(&mut self, patch: &UiPatch) {
        match patch {
            UiPatch::Props { id, props } => {
                if props.contains_key("png") {
                    self.images.remove(id);
                }
            }
            UiPatch::Children { children, .. } => {
                for child in children {
                    if let UiChild::New(node) = child {
                        node.walk(&mut |node| {
                            self.images.remove(&node.id);
                            self.edits.remove(&node.id);
                        });
                    }
                }
            }
        }
    }
}

pub(crate) type Event = (String, &'static str, HostValue);

/// A length in points that egui can work with.
fn size(node: &UiNode, name: &str) -> Option<f32> {
    Some(node.number(name)?.clamp(1.0, 4096.0) as f32)
}

/// Draws a tree that is not a window, e.g. a feature-panel section (#20).
pub(crate) fn draw_tree(ui: &mut Ui, node: &mut UiNode, local: &mut Local) {
    if !node.flag("enabled", true) {
        ui.disable();
    }
    children_ui(ui, node, local);
}

fn children_ui(ui: &mut Ui, node: &mut UiNode, local: &mut Local) {
    for child in &mut node.children {
        node_ui(ui, child, local);
    }
}

fn node_ui(ui: &mut Ui, node: &mut UiNode, local: &mut Local) {
    if !node.flag("visible", true) {
        return;
    }
    let salt = egui::IdSalt::new(&node.id);
    let response = ui
        .push_id(salt, |ui| {
            if !node.flag("enabled", true) {
                ui.disable();
            }
            widget_ui(ui, node, local)
        })
        .inner;
    let tip = node.text("tooltip");
    if !tip.is_empty() {
        response.on_hover_text(tip).on_disabled_hover_text(tip);
    }
}

fn widget_ui(ui: &mut Ui, node: &mut UiNode, local: &mut Local) -> Response {
    match node.kind {
        Kind::Window | Kind::Panel | Kind::Vertical => {
            ui.vertical(|ui| children_ui(ui, node, local)).response
        }
        Kind::Horizontal => ui.horizontal(|ui| children_ui(ui, node, local)).response,
        Kind::Grid => {
            let columns = node.number("columns").unwrap_or(2.0).clamp(1.0, 100.0) as usize;
            let grid = egui::Grid::new("grid").num_columns(columns);
            let visible = |n: &&mut UiNode| n.flag("visible", true);
            grid.show(ui, |ui| {
                for (i, child) in node.children.iter_mut().filter(visible).enumerate() {
                    if i > 0 && i % columns == 0 {
                        ui.end_row();
                    }
                    node_ui(ui, child, local);
                }
            })
            .response
        }
        Kind::Group => {
            let group = ui.group(|ui| {
                if !node.text("title").is_empty() {
                    ui.strong(node.text("title"));
                }
                children_ui(ui, node, local);
            });
            group.response
        }
        Kind::Collapsing => {
            egui::CollapsingHeader::new(node.text("title"))
                .id_salt("collapsing")
                .default_open(node.flag("open", false))
                .show(ui, |ui| children_ui(ui, node, local))
                .header_response
        }
        Kind::Scroll => {
            let area = egui::ScrollArea::vertical()
                .max_height(size(node, "height").unwrap_or(200.0))
                .auto_shrink([false, true]);
            let inner = ui.scope(|ui| area.show(ui, |ui| children_ui(ui, node, local)));
            inner.response
        }
        Kind::Tabs => tabs_ui(ui, node, local),
        Kind::Label => ui.label(node.text("text")),
        Kind::Button => {
            let response = ui.button(node.text("text"));
            if response.clicked() {
                let id = node.id.clone();
                local.events.push((id, "click", HostValue::Nil));
            }
            response
        }
        Kind::Checkbox => {
            let mut on = node.flag("value", false);
            let response = ui.checkbox(&mut on, node.text("text"));
            if response.changed() {
                local.set(node, on.into());
            }
            response
        }
        Kind::Slider | Kind::DragValue => number_ui(ui, node, local),
        Kind::TextEdit => text_ui(ui, node, local),
        Kind::Combo | Kind::Radio => choice_ui(ui, node, local),
        Kind::Progress => {
            let value = node.number("value").unwrap_or(0.0) as f32;
            ui.add(egui::ProgressBar::new(value).text(node.text("text")))
        }
        Kind::Separator => ui.separator(),
        Kind::Image => image_ui(ui, node, local),
        Kind::Plot => {
            egui_plot::Plot::new("plot")
                .height(size(node, "height").unwrap_or(200.0))
                .legend(egui_plot::Legend::default())
                .show(ui, |plot| {
                    for (name, points) in node.series() {
                        plot.line(egui_plot::Line::new(name, points));
                    }
                })
                .response
        }
        Kind::Table => table_ui(ui, node),
    }
}

fn tabs_ui(ui: &mut Ui, node: &mut UiNode, local: &mut Local) -> Response {
    let titles = texts(node, "options");
    let current = titles.iter().position(|t| t == node.text("value"));
    let mut current = current.unwrap_or(0);
    let response = ui
        .horizontal_wrapped(|ui| {
            for (i, title) in titles.iter().enumerate() {
                if ui.selectable_label(i == current, title).clicked() && i != current {
                    current = i;
                    local.set(node, title.as_str().into());
                }
            }
        })
        .response;
    if let Some(child) = node.children.get_mut(current) {
        node_ui(ui, child, local);
    }
    response
}

fn number_ui(ui: &mut Ui, node: &UiNode, local: &mut Local) -> Response {
    let integer = node.flag("integer", false);
    let mut value = local.number(node);
    let (min, max, step) = (node.number("min"), node.number("max"), node.number("step"));
    let (response, active) = if node.kind == Kind::Slider {
        let min = min.unwrap_or(0.0);
        let max = max.unwrap_or(if integer { 100.0 } else { 1.0 });
        let mut slider = egui::Slider::new(&mut value, min..=max).text(node.text("text"));
        if integer {
            slider = slider.integer();
        }
        if let Some(step) = step.filter(|step| *step > 0.0) {
            slider = slider.step_by(step);
        }
        let response = ui.add(slider);
        let active = response.dragged();
        (response, active)
    } else {
        let range = min.unwrap_or(f64::NEG_INFINITY)..=max.unwrap_or(f64::INFINITY);
        let mut drag = egui::DragValue::new(&mut value).range(range);
        if integer {
            drag = drag.max_decimals(0);
        }
        if let Some(step) = step.filter(|step| *step > 0.0) {
            drag = drag.speed(step);
        }
        if !node.text("text").is_empty() {
            drag = drag.prefix(format!("{}: ", node.text("text")));
        }
        let response = ui.add(drag);
        let active = response.dragged() || response.has_focus();
        (response, active)
    };
    let new = response.changed().then(|| match integer {
        true => HostValue::Int(value.round() as i64),
        false => HostValue::Float(value),
    });
    local.edit(node, new, active);
    repaint_for_edit(ui, active);
    response
}

fn text_ui(ui: &mut Ui, node: &UiNode, local: &mut Local) -> Response {
    let mut text = match local.value(node) {
        Some(HostValue::Str(text)) => text.clone(),
        _ => String::new(),
    };
    let multiline = node.flag("multiline", false);
    let edit = match multiline {
        true => egui::TextEdit::multiline(&mut text).desired_rows(3),
        false => egui::TextEdit::singleline(&mut text),
    };
    let response = ui.add(edit.hint_text(node.text("hint")));
    let new = response.changed().then(|| text.as_str().into());
    local.edit(node, new, response.has_focus());
    repaint_for_edit(ui, response.has_focus());
    if !multiline && response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        let id = node.id.clone();
        local.events.push((id, "submit", text.into()));
    }
    response
}

/// The last change of a drag or of typing may wait for [`CHANGE_INTERVAL`].
fn repaint_for_edit(ui: &Ui, active: bool) {
    if active {
        let interval = Duration::from_secs_f64(CHANGE_INTERVAL);
        ui.ctx().request_repaint_after(interval);
    }
}

fn choice_ui(ui: &mut Ui, node: &mut UiNode, local: &mut Local) -> Response {
    let options = texts(node, "options");
    let mut value = node.text("value").to_owned();
    let response = if node.kind == Kind::Combo {
        let combo = egui::ComboBox::new("combo", node.text("text")).selected_text(value.as_str());
        let inner = combo.show_ui(ui, |ui| {
            for option in &options {
                ui.selectable_value(&mut value, option.clone(), option);
            }
        });
        inner.response
    } else {
        let inner = ui.horizontal_wrapped(|ui| {
            if !node.text("text").is_empty() {
                ui.label(node.text("text"));
            }
            for option in &options {
                ui.radio_value(&mut value, option.clone(), option);
            }
        });
        inner.response
    };
    if value != node.text("value") {
        local.set(node, value.into());
    }
    response
}

fn texts(node: &UiNode, name: &str) -> Vec<String> {
    let texts = node.list(name).iter().map(|text| match text {
        HostValue::Str(text) => text.clone(),
        _ => String::new(),
    });
    texts.collect()
}

// TODO(#9): images from a part of a `Frame`.
fn image_ui(ui: &mut Ui, node: &UiNode, local: &mut Local) -> Response {
    let image = local.images.entry(node.id.clone()).or_insert_with(|| {
        let Some(HostValue::Bytes(png)) = node.props.get("png") else {
            return Image::Failed;
        };
        // Decoding a large image would hold up the GUI.
        let (png, ctx) = (png.clone(), ui.ctx().clone());
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(crate::wizard::diagrams::decode_png(&png));
            ctx.request_repaint();
        });
        Image::Loading(receive)
    });
    if let Image::Loading(decoded) = image {
        let limit = ui.input(|i| i.max_texture_side);
        match decoded.try_recv() {
            Ok(Some(img)) if img.width().max(img.height()) <= limit => {
                let options = egui::TextureOptions::LINEAR;
                *image = Image::Ready(ui.ctx().load_texture("script_image", img, options));
            }
            Err(TryRecvError::Empty) => {}
            _ => *image = Image::Failed,
        }
    }
    match image {
        Image::Ready(texture) => {
            let original = texture.resolution_vec2();
            let scale = match (size(node, "width"), size(node, "height")) {
                (Some(w), Some(h)) => egui::vec2(w, h) / original,
                (Some(w), None) => egui::Vec2::splat(w / original.x),
                (None, Some(h)) => egui::Vec2::splat(h / original.y),
                (None, None) => egui::Vec2::splat(1.0),
            };
            ui.image((texture.id(), original * scale))
        }
        Image::Loading(_) => ui.spinner(),
        Image::Failed => ui.colored_label(Color32::LIGHT_RED, "The image cannot be shown"),
    }
}

/// Columns of equal width; only the visible rows are laid out.
fn table_ui(ui: &mut Ui, node: &UiNode) -> Response {
    let columns = node.list("columns");
    let rows = node.list("rows");
    let count = columns.len().max(1) as f32;
    let spacing = ui.spacing().item_spacing.x;
    // `horizontal` makes rows at least this high.
    let height = ui.text_style_height(&egui::TextStyle::Body);
    let height = height.max(ui.spacing().interact_size.y);
    let row_ui = |ui: &mut Ui, cells: &[HostValue], strong: bool| {
        ui.horizontal(|ui| {
            let width = ((ui.available_width() - spacing * (count - 1.0)) / count).max(8.0);
            for cell in cells.iter().take(columns.len()) {
                let HostValue::Str(text) = cell else { continue };
                let mut text = RichText::new(text);
                if strong {
                    text = text.strong();
                }
                let layout = Layout::left_to_right(Align::Center);
                ui.allocate_ui_with_layout(egui::vec2(width, height), layout, |ui| {
                    ui.set_min_width(width);
                    ui.add(egui::Label::new(text).truncate());
                });
            }
        });
    };
    let table = ui.vertical(|ui| {
        row_ui(ui, columns, true);
        egui::ScrollArea::vertical()
            .max_height(size(node, "height").unwrap_or(200.0))
            .auto_shrink([false, true])
            .show_rows(ui, height, rows.len(), |ui, range| {
                for row in &rows[range] {
                    if let HostValue::List(cells) = row {
                        row_ui(ui, cells, false);
                    }
                }
            });
    });
    table.response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::test_rig::ScriptRig;
    use rx_script::AllowAll;
    use std::time::Instant;

    /// A frame with input; returns where each text was drawn.
    fn frame(rig: &mut ScriptRig, events: Vec<egui::Event>) -> Vec<(String, egui::Pos2)> {
        let size = egui::vec2(1400.0, 900.0);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let (app, mut f) = (&mut rig.app, eframe::Frame::_new_kittest());
        let mut out = rig.ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut f));
        out.textures_delta.clear();
        let texts = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
            _ => None,
        });
        texts.map(|(text, rect)| (text, rect.center())).collect()
    }

    fn click(rig: &mut ScriptRig, text: &str) {
        // Windows need a few frames to settle.
        (0..5).for_each(|_| drop(frame(rig, vec![])));
        let texts = frame(rig, vec![]);
        let found = texts.iter().find(|(t, _)| t == text);
        let pos = found
            .unwrap_or_else(|| panic!("no '{text}' in {texts:?}"))
            .1;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(rig, vec![egui::Event::PointerMoved(pos)]);
        frame(rig, vec![button(true)]);
        frame(rig, vec![button(false)]);
    }

    fn wait(rig: &mut ScriptRig, what: &str, done: impl Fn(&ScriptRig) -> bool) {
        let start = Instant::now();
        while !done(rig) {
            let output: Vec<_> = rig.app.scripting.output.iter().collect();
            let late = start.elapsed() > Duration::from_secs(10);
            assert!(!late, "{what}: {output:?}");
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
    }

    fn windows(rig: &ScriptRig) -> usize {
        rig.app.scripting.ui.windows().len()
    }

    #[test]
    fn the_demo_draws_every_widget_and_goes_with_its_script() {
        let mut rig = ScriptRig::new();
        let demo = include_str!("../../../docs/scripting/examples/ui_demo.lua");
        let id = rig.spawn_with(demo, Arc::new(AllowAll));
        wait(&mut rig, "windows", |rig| windows(rig) == 2);
        let mut kinds = HashSet::new();
        for w in rig.app.scripting.ui.windows() {
            assert!(w.title().ends_with("— console"));
            w.tree.walk(&mut |node| kinds.extend([node.kind]));
        }
        assert_eq!(kinds.len(), rx_script::api::ui::SPECS.len());

        click(&mut rig, "Count");
        wait(&mut rig, "click handler", |rig| {
            let status = &rig.app.scripting.ui.windows()[0].tree;
            status.find("last").unwrap().text("text") == "Counted to 2"
        });
        for tab in ["Table", "Image", "Plot"] {
            click(&mut rig, tab);
        }
        assert_eq!(rig.output_of(id), "");

        rig.app.scripting.stop(id);
        wait(&mut rig, "removal", |rig| windows(rig) == 0);
    }

    #[test]
    fn the_custom_panel_example_counts() {
        let mut rig = ScriptRig::new();
        let id = rig.spawn_with(
            include_str!("../../../docs/scripting/examples/custom_panel.lua"),
            Arc::new(AllowAll),
        );
        wait(&mut rig, "panel", |rig| {
            rig.app
                .scripting
                .ui
                .windows()
                .iter()
                .any(|w| w.tree.id == "counter")
        });
        let text = |rig: &ScriptRig, id: &str| {
            let panel = rig
                .app
                .scripting
                .ui
                .windows()
                .iter()
                .find(|w| w.tree.id == "counter")
                .expect("counter panel");
            panel.tree.find(id).expect("widget").text("text").to_owned()
        };
        assert_eq!(text(&rig, "count"), "Count: 0");
        click(&mut rig, "+1");
        wait(&mut rig, "increment", |rig| {
            text(rig, "count") == "Count: 1"
        });
        click(&mut rig, "Reset");
        wait(&mut rig, "reset", |rig| text(rig, "count") == "Count: 0");
        rig.app.scripting.stop(id);
        wait(&mut rig, "removal", |rig| windows(rig) == 0);
    }

    #[test]
    fn closing_a_panel_tells_the_script() {
        let mut rig = ScriptRig::new();
        let source = "rx.ui.panel{title = 'P', on_close = function() print('closed') end}";
        let id = rig.spawn_with(source, Arc::new(AllowAll));
        wait(&mut rig, "panel", |rig| windows(rig) == 1);
        rig.app.scripting.ui.show(true, 0.0, |_| false);
        assert_eq!(
            rig.wait_script(id, Duration::from_secs(5)),
            ScriptState::Finished
        );
        assert_eq!(rig.output_of(id), "closed");
    }

    #[test]
    fn a_busy_script_does_not_hold_up_the_gui() {
        let mut rig = ScriptRig::new();
        let source = "rx.ui.window{children = {rx.ui.button{text = 'Press'}}} while true do end";
        let id = rig.spawn_with(source, Arc::new(AllowAll));
        wait(&mut rig, "window", |rig| windows(rig) == 1);
        let start = Instant::now();
        click(&mut rig, "Press");
        assert!(start.elapsed() < Duration::from_secs(5));
        rig.app.scripting.stop(id);
        wait(&mut rig, "removal", |rig| windows(rig) == 0);
    }

    #[test]
    fn edits_are_debounced_and_win_over_the_script() {
        let mut slider = UiNode {
            id: "s".into(),
            kind: Kind::Slider,
            props: Default::default(),
            children: vec![],
        };
        let mut local = Local::default();
        let changes = |local: &mut Local| -> Vec<HostValue> {
            local.events.drain(..).map(|(_, _, value)| value).collect()
        };
        local.edit(&slider, Some(1.0.into()), true);
        local.finish(&mut slider, 0.0);
        assert_eq!(changes(&mut local), [1.0.into()]);
        local.edit(&slider, Some(2.0.into()), true);
        local.finish(&mut slider, 0.05);
        assert_eq!(changes(&mut local), []);
        // The script sets a value during the drag: the user's stays.
        slider.props.insert("value".into(), 9.0.into());
        assert_eq!(local.number(&slider), 2.0);
        // Released.
        local.edit(&slider, None, false);
        local.finish(&mut slider, 0.06);
        assert_eq!(changes(&mut local), [2.0.into()]);
        assert_eq!(slider.number("value"), Some(2.0));
        assert!(local.edits.is_empty());
    }
}
