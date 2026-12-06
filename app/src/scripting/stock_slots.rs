//! Script widgets in stock bars (`rx.ui.stock.insert`, #32).
//!
//! A script puts an `rx.ui` widget tree into a slot: the menu row (`header`, after the menus), the
//! stream bar (`stream_bar`, after Snapshot), the status bar (`status_bar`, right part) or the image
//! view toolbar (`image.toolbar`, at its end). Each slot is a [`Bar`]: the inserts in the order they
//! came, drawn with the `script_ui` widget code, and the events of their widgets, which [`tick`]
//! hands to `ui_ext`'s outbox (window `stock:<id>`, like `ext:<id>` of panel sections).
//!
//! A slot is drawn inside its stock part, so it is hidden with it (`rx.ui.stock.hide`).
//! Ctrl+Shift+F12 does not remove inserts: they are additions, like script menus. They are dropped
//! when their script ends.
//!
//! The image view cannot reach the app, so the `image.toolbar` bar lives in the view
//! (`ImageView::script_slot`); the others are in [`State`].

use std::collections::HashSet;

use egui::Ui;
use rx_script::api::ui::{apply, UiEvent, UiNode, UiPatch};
use rx_script::api::ui_stock::{InsertSpec, WINDOW_PREFIX};
use rx_script::{HostRequest, HostValue, ScriptId, ScriptState};

use crate::app::ExplorerApp;
use crate::scripting::script_ui::{self, Local};

/// A place in a stock bar for script widgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Header,
    StreamBar,
    StatusBar,
    ImageToolbar,
}

impl Slot {
    pub const ALL: [Slot; 4] = [
        Slot::Header,
        Slot::StreamBar,
        Slot::StatusBar,
        Slot::ImageToolbar,
    ];

    /// Its name in `insert{at = …}`, which is also the id of the stock part that holds it.
    pub fn name(self) -> &'static str {
        match self {
            Slot::Header => "header",
            Slot::StreamBar => "stream_bar",
            Slot::StatusBar => "status_bar",
            Slot::ImageToolbar => "image.toolbar",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|slot| slot.name() == name)
    }
}

/// One `insert` of a script.
struct Insert {
    script: ScriptId,
    id: i64,
    tree: UiNode,
    local: Local,
}

/// The script widgets of one slot, in the order they were inserted.
#[derive(Default)]
pub struct Bar {
    items: Vec<Insert>,
    /// Events of the widgets, until [`tick`] sends them.
    events: Vec<(ScriptId, UiEvent)>,
}

impl Bar {
    /// Draws the widgets into the bar's row, left to right.
    pub fn draw(&mut self, ui: &mut Ui) {
        if self.items.is_empty() {
            return;
        }
        let time = ui.input(|i| i.time);
        for item in &mut self.items {
            if item.tree.flag("visible", true) {
                // A scope, so that a disabled insert does not disable the rest of the bar.
                ui.push_id(("stock_slot", item.script.0, item.id), |ui| {
                    script_ui::draw_tree(ui, &mut item.tree, &mut item.local)
                });
            }
            for (widget, event, value) in item.local.finish_events(&mut item.tree, time) {
                let event = UiEvent {
                    window: format!("{WINDOW_PREFIX}{}", item.id),
                    instance: 0,
                    id: widget,
                    event: event.into(),
                    value,
                };
                self.events.push((item.script, event));
            }
        }
        if !self.events.is_empty() {
            // `tick` sends them.
            ui.ctx().request_repaint();
        }
    }

    /// Draws the widgets at the right end of the row (by last frame's width, like the metric
    /// cards of the stream bar).
    pub fn draw_right(&mut self, ui: &mut Ui) {
        if self.items.is_empty() {
            return;
        }
        let id = ui.scope_id().with("stock_slot_width");
        let last: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
        let spare = ui.available_width() - last;
        if spare > 0.0 {
            ui.add_space(spare);
        }
        let width = ui.horizontal(|ui| self.draw(ui)).response.rect.width();
        if (width - last).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(id, width));
            ui.ctx().request_discard("script widgets of the status bar");
        }
    }

    fn find_mut(&mut self, script: ScriptId, id: i64) -> Option<&mut Insert> {
        self.items
            .iter_mut()
            .find(|item| item.script == script && item.id == id)
    }
}

/// This namespace's part of [`super::ScriptHost`]; the image toolbar's bar is in the image view.
#[derive(Default)]
pub struct State {
    pub header: Bar,
    pub stream_bar: Bar,
    pub status_bar: Bar,
}

fn bar_mut(app: &mut ExplorerApp, slot: Slot) -> &mut Bar {
    match slot {
        Slot::Header => &mut app.scripting.stock_slots.header,
        Slot::StreamBar => &mut app.scripting.stock_slots.stream_bar,
        Slot::StatusBar => &mut app.scripting.stock_slots.status_bar,
        Slot::ImageToolbar => &mut app.state.image.script_slot,
    }
}

/// The `header` slot, after the menus (and scripts' toolbar buttons) of the menu row.
pub fn header(app: &mut ExplorerApp, ui: &mut Ui) {
    app.scripting.stock_slots.header.draw(ui);
}

/// The `status_bar` slot, at the right end of the status bar.
pub fn status_bar(app: &mut ExplorerApp, ui: &mut Ui) {
    app.scripting.stock_slots.status_bar.draw_right(ui);
}

/// Answers a `stock_slot_*` request of `rx.ui.stock`.
pub fn handle(app: &mut ExplorerApp, _ctx: &egui::Context, mut req: HostRequest) {
    let script = req.script;
    let payload = req.payload.take();
    match (req.op.as_str(), req.args.first()) {
        ("stock_slot_insert", _) => {
            let Some(Ok(spec)) = payload.map(|p| p.downcast::<InsertSpec>()) else {
                return req.reply.fail("no widgets");
            };
            let Some(slot) = Slot::from_name(&spec.at) else {
                let names: Vec<_> = Slot::ALL.iter().map(|s| s.name()).collect();
                return req.reply.fail(format!(
                    "unknown slot '{}' (slots: {})",
                    spec.at,
                    names.join(", ")
                ));
            };
            bar_mut(app, slot).items.push(Insert {
                script,
                id: spec.id,
                tree: spec.tree,
                local: Local::default(),
            });
        }
        ("stock_slot_patch", Some(HostValue::Int(id))) => {
            let Some(Ok(patches)) = payload.map(|p| p.downcast::<Vec<UiPatch>>()) else {
                return req.reply.fail("no patches");
            };
            for slot in Slot::ALL {
                if let Some(item) = bar_mut(app, slot).find_mut(script, *id) {
                    for patch in *patches {
                        item.local.forget(&patch);
                        apply(&mut item.tree, patch);
                    }
                    break;
                }
            }
        }
        ("stock_slot_remove", Some(HostValue::Int(id))) => {
            for slot in Slot::ALL {
                let bar = bar_mut(app, slot);
                bar.items.retain(|i| i.script != script || i.id != *id);
                bar.events
                    .retain(|(s, e)| *s != script || e.window != format!("{WINDOW_PREFIX}{id}"));
            }
        }
        _ => return req.unsupported(),
    }
    req.reply.ok(Vec::new());
}

/// Once per frame, before `ui_ext` delivers its outbox: drops the inserts of ended scripts and
/// passes the widgets' events on.
pub fn tick(app: &mut ExplorerApp) {
    let running: HashSet<ScriptId> = app
        .scripting
        .scripts
        .iter()
        .filter(|s| s.state() == ScriptState::Running)
        .map(|s| s.info().id)
        .collect();
    for slot in Slot::ALL {
        let bar = bar_mut(app, slot);
        bar.items.retain(|item| running.contains(&item.script));
        let events = std::mem::take(&mut bar.events);
        for (script, event) in events {
            if running.contains(&script) {
                super::ui_ext::queue_event(app, script, event);
            }
        }
    }
}

/// The inserts of a slot: `(script, id)` in drawing order (tests).
#[cfg(test)]
fn inserts(app: &mut ExplorerApp, slot: Slot) -> Vec<(ScriptId, i64)> {
    let bar = bar_mut(app, slot);
    bar.items.iter().map(|i| (i.script, i.id)).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use rx_script::AllowAll;

    use super::*;
    use crate::actions::AppAction;
    use crate::scripting::test_rig::ScriptRig;

    const WAIT: Duration = Duration::from_secs(20);

    type Texts = Vec<(String, egui::Rect)>;

    fn wait(rig: &mut ScriptRig, what: &str, done: impl Fn(&mut ScriptRig) -> bool) {
        let start = Instant::now();
        while !done(rig) {
            assert!(start.elapsed() < WAIT, "{what}");
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
    }

    fn spawn(rig: &mut ScriptRig, source: &str) -> ScriptId {
        let id = rig.spawn_with(source, Arc::new(AllowAll));
        wait(rig, "script ready", |rig| {
            rig.output_of(id).contains("ready")
        });
        id
    }

    /// The visible rect of a drawn text.
    fn rect(texts: &Texts, text: &str) -> Option<egui::Rect> {
        texts
            .iter()
            .find(|(t, r)| t == text && r.is_positive())
            .map(|(_, r)| *r)
    }

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    /// Draws frames until the text is on screen.
    fn drawn(rig: &mut ScriptRig, text: &str) -> egui::Rect {
        let start = Instant::now();
        loop {
            let texts = rig.drawn_texts(Vec::new());
            if let Some(rect) = rect(&texts, text) {
                return rect;
            }
            assert!(start.elapsed() < WAIT, "{text} is not drawn: {texts:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn no_inserts(rig: &mut ScriptRig) -> bool {
        Slot::ALL
            .into_iter()
            .all(|slot| inserts(&mut rig.app, slot).is_empty())
    }

    const SLOTS: &str = r#"
        local a
        a = rx.ui.stock.insert{at = "stream_bar", children = {
          rx.ui.button{text = "SLOT_BTN", on_click = function()
            print("clicked")
            print("updated", a:update("lbl", {text = "SLOT_A2"}))
          end},
          rx.ui.label{id = "lbl", text = "SLOT_A"}}}
        rx.ui.stock.insert{at = "stream_bar", children = {rx.ui.label{text = "SLOT_B"}}}
        rx.ui.stock.insert{at = "header", children = {rx.ui.label{text = "SLOT_HEADER"}}}
        rx.ui.stock.insert{at = "status_bar", children = {rx.ui.label{text = "SLOT_STATUS"}}}
        local img
        img = rx.ui.stock.insert{at = "image.toolbar", children = {
          rx.ui.checkbox{id = "chk", text = "SLOT_CHECK", on_change = function(on)
            print("check", on, img:value("chk"))
          end}}}
        print("ready") rx.sleep(1e6)
    "#;

    #[test]
    fn inserts_are_drawn_in_their_slots_and_their_events_reach_the_script() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        rig.dispatch(AppAction::Snapshot).expect("snapshot");
        wait(&mut rig, "image", |rig| rig.app.state.shown.is_some());
        let id = spawn(&mut rig, SLOTS);
        assert_eq!(inserts(&mut rig.app, Slot::StreamBar).len(), 2);

        drawn(&mut rig, "SLOT_STATUS");
        let texts = rig.drawn_texts(Vec::new());
        let at = |text: &str| rect(&texts, text).unwrap_or_else(|| panic!("{text}: {texts:?}"));
        let ending = |end: &str| {
            let found = texts
                .iter()
                .find(|(t, r)| t.ends_with(end) && r.is_positive());
            found.map(|(_, r)| *r).unwrap_or_else(|| panic!("{end}"))
        };
        let (snapshot, palette, help) = (ending("  Snapshot"), ending("  grey"), at("Help"));
        // Stream bar: after Snapshot, in the order of the inserts.
        let (button, a, b) = (at("SLOT_BTN"), at("SLOT_A"), at("SLOT_B"));
        assert!(snapshot.max.x < button.min.x, "{snapshot:?} {button:?}");
        assert!(button.max.x < a.min.x && a.max.x < b.min.x);
        assert!((button.center().y - snapshot.center().y).abs() < 10.0);
        // Menu row: after the menus, in the same row.
        let header = at("SLOT_HEADER");
        assert!(header.min.x > help.max.x);
        assert!((header.center().y - help.center().y).abs() < 10.0);
        // Status bar: at the right, at the bottom.
        let status = at("SLOT_STATUS");
        assert!(status.max.x > 1100.0 && status.min.y > 700.0, "{status:?}");
        // Image toolbar: at its end, after the palette selection; at 1280 points the toolbar
        // wraps into a second row.
        let check = at("SLOT_CHECK");
        let rows = palette.center().y - 10.0..palette.center().y + 60.0;
        let same_row = (check.center().y - palette.center().y).abs() < 10.0;
        assert!(
            rows.contains(&check.center().y) && (!same_row || check.min.x > palette.max.x),
            "{check:?} {palette:?}"
        );

        // A click reaches the script; its update is drawn.
        rig.drawn_texts(click(button.center()));
        wait(&mut rig, "click", |rig| {
            rig.output_of(id).contains("updated\ttrue")
        });
        drawn(&mut rig, "SLOT_A2");
        // An input reports its value, and `value` knows it.
        rig.drawn_texts(click(check.center()));
        wait(&mut rig, "check", |rig| {
            rig.output_of(id).contains("check\ttrue\ttrue")
        });

        rig.app.scripting.stop(id);
        wait(&mut rig, "removal", no_inserts);
        let texts = rig.drawn_texts(Vec::new());
        assert!(rect(&texts, "SLOT_A2").is_none() && rect(&texts, "SLOT_CHECK").is_none());
    }

    #[test]
    fn inserts_are_removed_and_their_children_replaced() {
        let mut rig = ScriptRig::new();
        let id = spawn(
            &mut rig,
            r#"local a = rx.ui.stock.insert{at = "header", children = {rx.ui.label{text = "SLOT_1"}}}
               local b = rx.ui.stock.insert{at = "header", children = {rx.ui.label{text = "SLOT_2"}}}
               b:set_children("stock" .. b.id, {rx.ui.label{text = "SLOT_NEW"}})
               a:remove()
               print("after", a:update("stock" .. a.id, {visible = false}), a:value("x"))
               print("ready") rx.sleep(1e6)"#,
        );
        let out = rig.output_of(id);
        assert!(out.contains("after\tfalse\tnil"), "{out}");
        assert_eq!(inserts(&mut rig.app, Slot::Header).len(), 1);
        let texts = rig.drawn_texts(Vec::new());
        assert!(rect(&texts, "SLOT_NEW").is_some(), "{texts:?}");
        assert!(rect(&texts, "SLOT_1").is_none() && rect(&texts, "SLOT_2").is_none());
        rig.app.scripting.stop(id);
        wait(&mut rig, "removal", no_inserts);
    }

    #[test]
    fn inserts_are_hidden_with_their_bar_and_stay_on_restore() {
        let mut rig = ScriptRig::new();
        let id = spawn(
            &mut rig,
            r#"rx.ui.stock.insert{at = "status_bar", children = {rx.ui.label{text = "SLOT_S"}}}
               rx.ui.stock.insert{at = "stream_bar", children = {rx.ui.label{text = "SLOT_T"}}}
               rx.ui.stock.hide{"status_bar", "stream_bar.snapshot"}
               print("ready") rx.sleep(1e6)"#,
        );
        let texts = rig.drawn_texts(Vec::new());
        assert!(rect(&texts, "SLOT_S").is_none());
        // Only the bar of the slot counts, not the part next to it.
        assert!(rect(&texts, "SLOT_T").is_some(), "{texts:?}");

        let f12 = |pressed| egui::Event::Key {
            key: egui::Key::F12,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers {
                alt: false,
                ctrl: true,
                shift: true,
                mac_cmd: false,
                command: true,
            },
        };
        rig.drawn_texts(vec![f12(true), f12(false)]);
        assert!(rig.app.scripting.stock.hidden().is_empty());
        drawn(&mut rig, "SLOT_S");
        rig.app.scripting.stop(id);
    }

    #[test]
    fn an_unknown_slot_is_an_error_naming_it() {
        let mut rig = ScriptRig::new();
        let (state, out) =
            rig.run(r#"rx.ui.stock.insert{at = "footer", children = {rx.ui.label{text = "x"}}}"#);
        assert!(
            matches!(&state, ScriptState::Failed(e) if e.contains("'footer'")),
            "{state:?} {out}"
        );
        assert!(no_inserts(&mut rig));
        let (state, _) = rig.run(r#"rx.ui.stock.insert{children = {}}"#);
        assert!(matches!(&state, ScriptState::Failed(e) if e.contains("at is required")));
    }
}
