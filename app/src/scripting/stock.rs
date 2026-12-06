//! Stock GUI parts that scripts hide and show (`rx.ui.stock`, #31).
//!
//! Every stock part of the main window has a dotted id in [`PARTS`]; a hidden part hides the
//! parts below it (`header` hides `header.menu.file`). A part is hidden while any script hides it
//! or the applied layout does:
//! - each running script has its own set; it is dropped when the script ends ([`tick`]),
//! - the applied layout has one set ([`State::set_layout`]); it is kept across restarts and
//!   replaced by the next layout,
//! - Ctrl+Shift+F12 clears everything ([`restore_shortcut`]); `--reset-gui` starts without the
//!   layout's set and ignores the `hidden` parts of layouts applied later.
//!
//! Draw sites ask [`shown`] (or [`Hidden::shown`] where only a copy of the set is at hand, e.g. in
//! the image view) and leave the part out; the panel state itself (`sidebar`, `features_open`, …)
//! is not changed, so the part comes back as it was.
//!
//! Related modules: the central-area mode and full screen (#34) live in [`State::central`]
//! (`stock_central.rs`) and are dropped in [`tick`] and by the restore key; script widgets in stock
//! bars (#32) live in `stock_slots.rs` with their own `tick`. Script overlays over the image (#33)
//! are in `overlays.rs`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use egui::{Key, KeyboardShortcut, Modifiers};
use rx_script::{HostRequest, HostValue, ScriptId, ScriptState};

use crate::app::ExplorerApp;

/// One stock part: its id and what it is.
#[derive(Debug, Clone, Copy)]
pub struct Part {
    pub id: &'static str,
    pub description: &'static str,
}

const fn part(id: &'static str, description: &'static str) -> Part {
    Part { id, description }
}

/// Every stock part, parents before their children.
pub const PARTS: &[Part] = &[
    part(
        "header",
        "Menu row at the top: logo, menus, panel toggles, theme, camera",
    ),
    part("header.logo", "Logo and name at the left of the menu row"),
    part(
        "header.menu",
        "All menus of the menu row, including scripts' menus",
    ),
    part("header.menu.file", "File menu (and Ctrl+O, Ctrl+Q)"),
    part("header.menu.device", "Device menu"),
    part("header.menu.view", "View menu"),
    part("header.menu.wizards", "Wizards menu"),
    part("header.menu.windows", "Windows menu (and Ctrl+L, Ctrl+E)"),
    part("header.menu.plugins", "Plugins menu"),
    part("header.menu.tools", "Tools menu (scripts' entries)"),
    part("header.menu.help", "Help menu"),
    part(
        "header.toggles",
        "Panel toggles at the right of the menu row",
    ),
    part("header.toggles.chat", "AI Chat toggle"),
    part("header.toggles.details", "Details toggle"),
    part("header.toggles.features", "Features toggle"),
    part("header.toggles.cameras", "Cameras toggle"),
    part("header.settings", "Settings button"),
    part(
        "header.camera",
        "Camera chip: model and address of the open camera",
    ),
    part("stream_bar", "Stream bar below the menu row"),
    part("stream_bar.start", "Start / Stop stream button"),
    part("stream_bar.snapshot", "Snapshot button"),
    part("stream_bar.status", "Live / Idle state with the live time"),
    part(
        "stream_bar.metrics",
        "Metric cards: frame rate, bandwidth, display, frames",
    ),
    part(
        "status_bar",
        "Status bar at the bottom: last log line, AI agent status",
    ),
    part("cameras", "Cameras panel at the left"),
    part("features", "Features panel at the right"),
    part("details", "Details drawer (Info, Log, scripts' tabs)"),
    part("chat", "AI chat panel"),
    part(
        "image.toolbar",
        "Image view toolbar with the range bar below it",
    ),
    part("image.toolbar.palette", "Palette selection"),
    part("image.toolbar.tools", "Select / Area / Line tools"),
    part("image.toolbar.aoi", "Set AOI and Reset AOI buttons"),
    part("image.toolbar.data_view", "Data view (part) selection"),
    part(
        "image.toolbar.scale",
        "Fit / Fill / Original size and the zoom",
    ),
    part(
        "image.toolbar.new_views",
        "New line plot, 3D view and statistics buttons",
    ),
    part("image.toolbar.side", "Views below / beside the image"),
    part(
        "image.toolbar.range",
        "Range bar: Full / Manual / Auto, zeros and the histogram",
    ),
    part("image.readout", "Pixel value under the pointer"),
    part(
        "views.headers",
        "Headers of the analysis views (tabs and buttons)",
    ),
    part("views.close", "Close buttons of the analysis views"),
    part(
        "views.pop_out",
        "Pop-out / dock buttons of the analysis views",
    ),
    part("views.settings", "Settings buttons of the analysis views"),
];

/// The restore shortcut; scripts cannot take it and it cannot be hidden.
pub const RESTORE: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::F12);

/// Whether `id` is in [`PARTS`].
pub fn is_known(id: &str) -> bool {
    PARTS.iter().any(|p| p.id == id)
}

/// The id of a top-level menu by its title; scripts' own menus belong to `header.menu`.
pub fn menu_id(title: &str) -> &'static str {
    match title {
        "File" => "header.menu.file",
        "Device" => "header.menu.device",
        "View" => "header.menu.view",
        "Wizards" => "header.menu.wizards",
        "Windows" => "header.menu.windows",
        "Plugins" => "header.menu.plugins",
        "Tools" => "header.menu.tools",
        "Help" => "header.menu.help",
        _ => "header.menu",
    }
}

/// `id` and the ids above it: `a.b.c`, `a.b`, `a`.
fn lineage(id: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(id), |id| id.rfind('.').map(|dot| &id[..dot]))
}

/// The hidden ids in effect, cheap to copy into the parts that draw without the app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hidden(Arc<BTreeSet<String>>);

impl Hidden {
    /// Whether the part is drawn: neither it nor a part above it is hidden.
    pub fn shown(&self, id: &str) -> bool {
        debug_assert!(is_known(id), "unknown stock id '{id}'");
        self.0.is_empty() || !lineage(id).any(|id| self.0.contains(id))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The hidden ids, sorted.
    pub fn ids(&self) -> Vec<String> {
        self.0.iter().cloned().collect()
    }
}

/// This namespace's part of [`super::ScriptHost`].
#[derive(Debug, Default)]
pub struct State {
    /// What each running script hides.
    by_script: BTreeMap<ScriptId, BTreeSet<String>>,
    /// What the applied layout hides.
    layout: BTreeSet<String>,
    /// `--reset-gui`: layouts do not hide anything in this session.
    ignore_layouts: bool,
    /// The union of the above.
    hidden: Hidden,
    /// Central-area mode and full screen (#34).
    pub central: super::stock_central::State,
}

impl State {
    /// The hidden ids in effect.
    pub fn hidden(&self) -> &Hidden {
        &self.hidden
    }

    /// What the applied layout hides, for saving it.
    pub fn layout_hidden(&self) -> Vec<String> {
        self.layout.iter().cloned().collect()
    }

    /// Replaces what the applied layout hides; returns the ids that are not stock parts, which
    /// are left out. Does nothing after `--reset-gui`.
    pub fn set_layout(&mut self, ids: &[String]) -> Vec<String> {
        let (known, unknown): (Vec<_>, Vec<_>) = ids.iter().cloned().partition(|id| is_known(id));
        if !self.ignore_layouts {
            self.layout = known.into_iter().collect();
            self.update();
        }
        unknown
    }

    /// `--reset-gui`: the standard GUI, whatever layouts say.
    pub fn ignore_layouts(&mut self) {
        self.ignore_layouts = true;
        self.layout.clear();
        self.update();
    }

    pub fn ignores_layouts(&self) -> bool {
        self.ignore_layouts
    }

    /// Clears all hiding (scripts and layout); the scripts keep running.
    pub fn restore(&mut self) {
        self.by_script.clear();
        self.layout.clear();
        self.update();
        self.central.restore();
    }

    fn update(&mut self) {
        let all = self
            .by_script
            .values()
            .flatten()
            .chain(&self.layout)
            .cloned()
            .collect();
        self.hidden = Hidden(Arc::new(all));
    }
}

/// At start: hides what the last applied layout hid, unless `--reset-gui` is given.
pub fn start(app: &mut ExplorerApp, saved: &[String]) {
    if app.state.cli.reset_gui {
        app.scripting.stock.ignore_layouts();
        if !saved.is_empty() {
            app.log_line(format!(
                "--reset-gui: standard GUI, {} hidden stock parts of the layout ignored",
                saved.len()
            ));
        }
    } else {
        app.scripting.stock.set_layout(saved);
    }
}

/// Whether a stock part is drawn. Use it at every draw site: `if stock::shown(self, "x") {…}`.
pub fn shown(app: &ExplorerApp, id: &str) -> bool {
    app.scripting.stock.hidden.shown(id)
}

/// Answers a `stock_*` request of `rx.ui`.
pub fn handle(app: &mut ExplorerApp, _ctx: &egui::Context, req: HostRequest) {
    if req.op == "stock_central" {
        return super::stock_central::handle(app, req);
    }
    let state = &mut app.scripting.stock;
    match req.op.as_str() {
        "stock_list" => {
            let parts = PARTS
                .iter()
                .map(|p| {
                    HostValue::Map(BTreeMap::from([
                        ("id".to_string(), p.id.into()),
                        ("description".to_string(), p.description.into()),
                        ("shown".to_string(), state.hidden.shown(p.id).into()),
                    ]))
                })
                .collect();
            req.reply.ok(vec![HostValue::List(parts)]);
        }
        "stock_hide" | "stock_show" => {
            let mut ids = Vec::new();
            for arg in &req.args {
                match arg {
                    HostValue::Str(id) if is_known(id) => ids.push(id.clone()),
                    HostValue::Str(id) => {
                        return req.reply.fail(format!("unknown stock GUI id '{id}'"));
                    }
                    _ => return req.reply.fail("ids must be strings"),
                }
            }
            let set = state.by_script.entry(req.script).or_default();
            if req.op == "stock_hide" {
                set.extend(ids);
            } else {
                set.retain(|id| !ids.contains(id));
            }
            if set.is_empty() {
                state.by_script.remove(&req.script);
            }
            state.update();
            req.reply.ok(vec![]);
        }
        _ => req.unsupported(),
    }
}

/// Once per frame: what ended scripts hid comes back.
pub fn tick(app: &mut ExplorerApp) {
    let running: HashSet<ScriptId> = app
        .scripting
        .scripts
        .iter()
        .filter(|s| s.state() == ScriptState::Running)
        .map(|s| s.info().id)
        .collect();
    let state = &mut app.scripting.stock;
    state.central.drop_ended(&running);
    let before = state.by_script.len();
    state.by_script.retain(|id, _| running.contains(id));
    if state.by_script.len() != before {
        state.update();
    }
}

/// Ctrl+Shift+F12 restores the standard GUI. Checked before anything else reads the keyboard.
pub fn restore_shortcut(app: &mut ExplorerApp, ctx: &egui::Context) {
    if ctx.input_mut(|i| i.consume_shortcut(&RESTORE)) {
        app.scripting.stock.restore();
        app.log_line(
            "Standard GUI restored (Ctrl+Shift+F12): no stock parts are hidden, no full screen",
        );
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden(ids: &[&str]) -> Hidden {
        Hidden(Arc::new(ids.iter().map(|s| s.to_string()).collect()))
    }

    #[test]
    fn ids_are_unique_and_parents_come_first() {
        let mut seen = HashSet::new();
        for p in PARTS {
            assert!(seen.insert(p.id), "{} twice", p.id);
            for parent in lineage(p.id).skip(1) {
                // Parents that are parts must be listed before their children.
                if is_known(parent) {
                    assert!(seen.contains(parent), "{} before {parent}", p.id);
                }
            }
            assert!(!p.description.is_empty());
        }
    }

    #[test]
    fn a_hidden_parent_hides_its_children() {
        let h = hidden(&["header"]);
        assert!(!h.shown("header"));
        assert!(!h.shown("header.menu.file"));
        assert!(h.shown("stream_bar"));
        let h = hidden(&["header.menu"]);
        assert!(h.shown("header"));
        assert!(!h.shown("header.menu.help"));
        assert!(h.shown("header.settings"));
        // A prefix that is not a parent does not count.
        let h = hidden(&["image.toolbar"]);
        assert!(h.shown("image.readout"));
        assert!(!h.shown("image.toolbar.range"));
    }

    #[test]
    fn scripts_and_layout_combine() {
        let mut state = State::default();
        state
            .by_script
            .insert(ScriptId(1), ["header".to_string()].into());
        state.update();
        assert!(state.set_layout(&["status_bar".into(), "nope".into()]) == ["nope"]);
        assert!(!state.hidden().shown("header.logo"));
        assert!(!state.hidden().shown("status_bar"));
        assert_eq!(state.layout_hidden(), ["status_bar"]);
        state.restore();
        assert!(state.hidden().is_empty());

        state.ignore_layouts();
        state.set_layout(&["status_bar".into()]);
        assert!(state.hidden().shown("status_bar"));
    }

    #[test]
    fn menu_titles_map_to_ids() {
        for title in [
            "File", "Device", "View", "Wizards", "Windows", "Plugins", "Tools", "Help", "Mine",
        ] {
            assert!(is_known(menu_id(title)), "{title}");
        }
    }
}

#[cfg(test)]
mod app_tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use rx_script::{AllowAll, ScriptState};

    use super::*;
    use crate::actions::{AppAction, Panel};
    use crate::scripting::layouts::Layout;
    use crate::scripting::test_rig::ScriptRig;

    const WAIT: Duration = Duration::from_secs(20);

    fn wait(rig: &mut ScriptRig, what: &str, done: impl Fn(&ScriptRig) -> bool) {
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

    fn shown(rig: &ScriptRig, id: &str) -> bool {
        super::shown(&rig.app, id)
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        vec![event(true), event(false)]
    }

    const CTRL: egui::Modifiers = egui::Modifiers {
        alt: false,
        ctrl: true,
        shift: false,
        mac_cmd: false,
        command: true,
    };
    const CTRL_SHIFT: egui::Modifiers = egui::Modifiers {
        shift: true,
        ..CTRL
    };

    fn restore_keys() -> Vec<egui::Event> {
        key(egui::Key::F12, CTRL_SHIFT)
    }

    #[test]
    fn scripts_hide_and_show_and_combine_until_they_stop() {
        let mut rig = ScriptRig::new();
        let a = spawn(
            &mut rig,
            r#"rx.ui.stock.hide{"header.menu", "stream_bar.snapshot"} print("ready") rx.sleep(1e6)"#,
        );
        assert!(!shown(&rig, "header.menu.file"));
        assert!(!shown(&rig, "stream_bar.snapshot"));
        assert!(shown(&rig, "header") && shown(&rig, "header.logo"));

        let b = spawn(
            &mut rig,
            r#"rx.ui.stock.hide("header.menu")
               rx.ui.stock.hide{"status_bar"}
               rx.ui.stock.show("header.menu")
               -- Not this script's: no effect.
               rx.ui.stock.show{"stream_bar.snapshot"}
               local s = {}
               for _, p in ipairs(rx.ui.stock.list()) do s[p.id] = p.shown end
               print("menu", s["header.menu.help"], "status", s.status_bar, "logo", s["header.logo"])
               print("ready") rx.sleep(1e6)"#,
        );
        let out = rig.output_of(b);
        assert!(
            out.contains("menu\tfalse\tstatus\tfalse\tlogo\ttrue"),
            "{out}"
        );
        assert!(!shown(&rig, "stream_bar.snapshot"));

        rig.app.scripting.stop(a);
        wait(&mut rig, "a's parts back", |rig| shown(rig, "header.menu"));
        assert!(shown(&rig, "stream_bar.snapshot"));
        assert!(!shown(&rig, "status_bar"));

        rig.app.scripting.stop(b);
        wait(&mut rig, "b's parts back", |rig| {
            rig.app.scripting.stock.hidden().is_empty()
        });
    }

    #[test]
    fn unknown_ids_are_errors_naming_them() {
        let mut rig = ScriptRig::new();
        let (state, out) = rig.run(r#"rx.ui.stock.hide{"header", "nope.part"}"#);
        assert!(
            matches!(&state, ScriptState::Failed(e) if e.contains("'nope.part'")),
            "{state:?} {out}"
        );
        // Nothing of the call is hidden.
        assert!(rig.app.scripting.stock.hidden().is_empty());

        let (state, _) = rig.run("rx.ui.stock.show(42)");
        assert!(matches!(&state, ScriptState::Failed(e) if e.contains("list of strings")));
    }

    #[test]
    fn layouts_hide_until_the_next_layout() {
        let mut rig = ScriptRig::new();
        let (state, out) = rig.run(
            r#"local layout = rx.ui.layout.get()
               print("before", #layout.hidden)
               layout.hidden = {"status_bar", "bogus"}
               rx.ui.layout.apply(layout)
               print("after", rx.ui.layout.get().hidden[1])"#,
        );
        assert_eq!(state, ScriptState::Finished, "{out}");
        assert!(out.contains("before\t0"), "{out}");
        assert!(out.contains("after\tstatus_bar"), "{out}");
        assert!(rig.app.state.log.iter().any(|l| l.contains("'bogus'")));
        // The layout's hiding outlives the script that applied it.
        rig.frame();
        assert!(!shown(&rig, "status_bar"));
        assert_eq!(rig.app.scripting.stock.layout_hidden(), ["status_bar"]);

        // What scripts hide is saved with the layout, too.
        let id = spawn(
            &mut rig,
            r#"rx.ui.stock.hide("cameras") print("ready") rx.sleep(1e6)"#,
        );
        assert_eq!(Layout::get(&rig.app).hidden, ["cameras", "status_bar"]);
        rig.app.scripting.stop(id);

        let mut plain = Layout::get(&rig.app);
        plain.hidden.clear();
        plain.apply(&mut rig.app, &rig.ctx);
        assert!(shown(&rig, "status_bar"));
    }

    #[test]
    fn hidden_parts_are_not_drawn() {
        type Check<'a> = (&'static str, &'a dyn Fn(&str) -> bool);
        let mut rig = ScriptRig::new();
        rig.open_fake();
        rig.dispatch(AppAction::Snapshot).expect("snapshot");
        wait(&mut rig, "image", |rig| rig.app.state.shown.is_some());

        let title = rig.app.state.views.map[&1].title();
        let file = |t: &str| t == "File";
        let snapshot = |t: &str| t.ends_with("  Snapshot");
        let palette = |t: &str| t.ends_with("  grey");
        let status = |t: &str| t.starts_with(crate::icons::TERMINAL_WINDOW);
        let view = |t: &str| t == title;
        let cameras = |t: &str| t == format!("{}  Cameras", crate::icons::SIDEBAR_SIMPLE);
        let checks: [Check<'_>; 6] = [
            ("File menu", &file),
            ("Snapshot", &snapshot),
            ("palette", &palette),
            ("status", &status),
            ("view tab", &view),
            ("Cameras toggle", &cameras),
        ];
        let drawn = |texts: &[(String, egui::Rect)], f: &dyn Fn(&str) -> bool| {
            texts.iter().any(|(t, r)| f(t) && r.is_positive())
        };
        let texts = rig.drawn_texts(Vec::new());
        for (what, f) in &checks {
            assert!(drawn(&texts, *f), "{what} is not drawn: {texts:?}");
        }

        let id = spawn(
            &mut rig,
            r#"rx.ui.stock.hide{"header.menu", "stream_bar.snapshot", "image.toolbar.palette",
                                "status_bar", "views.headers", "header.toggles"}
               print("ready") rx.sleep(1e6)"#,
        );
        let texts = rig.drawn_texts(Vec::new());
        for (what, f) in &checks {
            assert!(!drawn(&texts, *f), "{what} is drawn");
        }
        // The rest is still there.
        assert!(texts.iter().any(|(t, _)| t == "racs-explorer"));
        assert!(texts.iter().any(|(t, _)| t.ends_with("Start stream")));

        // Ctrl+Shift+F12 brings everything back; the script keeps running.
        rig.drawn_texts(restore_keys());
        assert!(rig.app.scripting.stock.hidden().is_empty());
        assert_eq!(rig.app.scripting.state(id), Some(ScriptState::Running));
        let restored = |l: &String| l.contains("Standard GUI restored");
        assert!(rig.app.state.log.iter().any(restored));
        let texts = rig.drawn_texts(Vec::new());
        for (what, f) in &checks {
            assert!(drawn(&texts, *f), "{what} is not back");
        }
        rig.app.scripting.stop(id);
    }

    #[test]
    fn hidden_panels_stay_hidden_and_keep_their_state() {
        let mut rig = ScriptRig::new();
        let id = spawn(
            &mut rig,
            r#"rx.ui.stock.hide{"cameras", "features"} print("ready") rx.sleep(1e6)"#,
        );
        let (panel, show) = (Panel::Features, true);
        rig.dispatch(AppAction::ShowPanel { panel, show }).unwrap();
        let texts = rig.drawn_texts(Vec::new());
        let (features, cameras, _) = rig.app.panels_shown();
        assert!(features && cameras);
        let heading = |texts: &[(String, egui::Rect)]| texts.iter().any(|(t, _)| t == "Features");
        assert!(!heading(&texts), "{texts:?}");

        rig.app.scripting.stop(id);
        wait(&mut rig, "panels back", |rig| {
            rig.app.scripting.stock.hidden().is_empty()
        });
        assert!(heading(&rig.drawn_texts(Vec::new())));
    }

    #[test]
    fn shortcuts_of_hidden_menus_do_not_fire() {
        let mut rig = ScriptRig::new();
        let id = spawn(
            &mut rig,
            r#"rx.ui.menu{path = "Tools/Probe", shortcut = "Ctrl+Shift+K",
                 on_click = function() print("clicked") end}
               rx.ui.stock.hide{"header.menu.windows", "header.menu.tools"}
               print("ready") rx.sleep(1e6)"#,
        );
        rig.drawn_texts(key(egui::Key::L, CTRL));
        rig.drawn_texts(key(egui::Key::K, CTRL_SHIFT));
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
        assert!(!rig.app.scripting.console.open);
        assert!(!rig.output_of(id).contains("clicked"));

        rig.drawn_texts(restore_keys());
        rig.drawn_texts(key(egui::Key::L, CTRL));
        rig.drawn_texts(key(egui::Key::K, CTRL_SHIFT));
        assert!(rig.app.scripting.console.open);
        wait(&mut rig, "menu shortcut", |rig| {
            rig.output_of(id).contains("clicked")
        });
        rig.app.scripting.stop(id);
    }

    #[test]
    fn scripts_cannot_take_the_restore_shortcut() {
        let mut rig = ScriptRig::new();
        let (state, out) = rig.run(
            "rx.ui.menu{path = 'Tools/X', shortcut = 'Ctrl+Shift+F12', on_click = function() end}",
        );
        assert!(matches!(state, ScriptState::Failed(_)), "{out}");
        assert!(out.contains("Ctrl+Shift+F12"), "{out}");
    }

    #[test]
    fn the_saved_layout_hides_at_start_unless_reset_gui() {
        let saved = ["header".to_string(), "status_bar".to_string()];
        let mut rig = ScriptRig::new();
        start(&mut rig.app, &saved);
        assert!(!shown(&rig, "header.menu.file") && !shown(&rig, "status_bar"));

        let mut rig = ScriptRig::with_args(&["--reset-gui"]);
        start(&mut rig.app, &saved);
        assert!(rig.app.scripting.stock.hidden().is_empty());
        assert!(rig.app.state.log.iter().any(|l| l.contains("--reset-gui")));
        // Layouts applied later do not hide either; scripts still can.
        let mut layout = Layout::get(&rig.app);
        layout.hidden = vec!["status_bar".into()];
        layout.apply(&mut rig.app, &rig.ctx);
        assert!(shown(&rig, "status_bar"));
        let id = spawn(
            &mut rig,
            r#"rx.ui.stock.hide("status_bar") print("ready") rx.sleep(1e6)"#,
        );
        assert!(!shown(&rig, "status_bar"));
        rig.app.scripting.stop(id);
    }
}
