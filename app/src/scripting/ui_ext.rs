//! Host side of the `rx.ui` extensions (#20): script menu entries, toolbar buttons, context
//! menus, feature-panel sections and Details tabs. They use the same widget tree and event path as
//! script windows (`script_ui`) and disappear with their script.
//!
//! Layouts live in [`super::layouts`], stock parts in [`super::stock`] and script widgets in
//! stock bars in [`super::stock_slots`]; requests with a `layout_*`, `stock_*` or `stock_slot_*`
//! operation are passed on.

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use egui::{Key, KeyboardShortcut, Modifiers, Ui};
use rx_script::api::ui::UiEvent;
use rx_script::api::ui_ext::{ContextSpec, MenuSpec, ToolbarSpec, TreeSpec};
use rx_script::{HookEvent, HostRequest, HostValue, ScriptId, ScriptState};

use crate::app::ExplorerApp;
use crate::scripting::script_ui::{self, Local};
use crate::theme;

/// A menu entry contributed by a script.
#[derive(Debug, Clone)]
pub struct MenuItem {
    pub script: ScriptId,
    pub id: i64,
    pub path: Vec<String>,
    pub shortcut: Option<KeyboardShortcut>,
    pub owner: String,
}

#[derive(Debug, Clone)]
pub struct ToolbarItem {
    pub script: ScriptId,
    pub id: i64,
    pub icon: String,
    pub tooltip: String,
    pub owner: String,
}

/// One entry of an image, view or feature context menu.
#[derive(Debug, Clone)]
pub struct ContextItem {
    pub script: ScriptId,
    pub id: i64,
    pub target: String,
    pub label: String,
    pub owner: String,
}

/// A feature-panel section or Details tab of a script.
pub struct TreeItem {
    pub script: ScriptId,
    pub id: i64,
    pub title: String,
    pub owner: String,
    pub tree: rx_script::api::ui::UiNode,
    pub local: Local,
}

/// A context-menu click that still has to reach its script.
#[derive(Debug, Clone)]
pub struct ScriptClick {
    pub script: ScriptId,
    pub id: i64,
    pub value: HostValue,
}

/// This namespace's part of [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    pub menus: Vec<MenuItem>,
    pub toolbar: Vec<ToolbarItem>,
    pub context: Vec<ContextItem>,
    pub sections: Vec<TreeItem>,
    pub tabs: Vec<TreeItem>,
    outbox: VecDeque<(ScriptId, HookEvent)>,
}

/// Answers a request of this namespace, or of the layouts that share it.
pub fn handle(app: &mut ExplorerApp, ctx: &egui::Context, mut req: HostRequest) {
    if req.op.starts_with("layout_") {
        return super::layouts::handle(app, ctx, req);
    }
    if req.op.starts_with("stock_slot_") {
        return super::stock_slots::handle(app, ctx, req);
    }
    if req.op.starts_with("stock_") {
        return super::stock::handle(app, ctx, req);
    }
    let script = req.script;
    let payload = req.payload.take();
    let owner = owner(app, script);
    let state = &mut app.scripting.ui_ext;
    match req.op.as_str() {
        "ext_menu" => {
            let Some(Ok(spec)) = payload.map(|p| p.downcast::<MenuSpec>()) else {
                return req.reply.fail("no menu");
            };
            let shortcut = match spec.shortcut.as_deref().map(parse_shortcut).transpose() {
                Ok(shortcut) => shortcut,
                Err(e) => return req.reply.fail(e),
            };
            if let Some(shortcut) = shortcut {
                if let Some(name) = builtin_shortcut(&shortcut) {
                    app.log_line(format!(
                        "Script {owner} could not add menu '{}': shortcut is used by {name}",
                        spec.path.join("/")
                    ));
                    return req.reply.fail(format!("shortcut is used by {name}"));
                }
            }
            state.menus.push(MenuItem {
                script,
                id: spec.id,
                path: spec.path,
                shortcut,
                owner,
            });
        }
        "ext_toolbar" => {
            let Some(Ok(spec)) = payload.map(|p| p.downcast::<ToolbarSpec>()) else {
                return req.reply.fail("no toolbar button");
            };
            state.toolbar.push(ToolbarItem {
                script,
                id: spec.id,
                icon: spec.icon,
                tooltip: spec.tooltip,
                owner,
            });
        }
        "ext_context" => {
            let Some(Ok(spec)) = payload.map(|p| p.downcast::<ContextSpec>()) else {
                return req.reply.fail("no context entry");
            };
            state.context.push(ContextItem {
                script,
                id: spec.id,
                target: spec.target,
                label: spec.label,
                owner,
            });
        }
        "ext_section" => {
            let Some(Ok(spec)) = payload.map(|p| p.downcast::<TreeSpec>()) else {
                return req.reply.fail("no section");
            };
            state.sections.push(tree_item(script, *spec, owner));
        }
        "ext_tab" => {
            let Some(Ok(spec)) = payload.map(|p| p.downcast::<TreeSpec>()) else {
                return req.reply.fail("no tab");
            };
            state.tabs.push(tree_item(script, *spec, owner));
        }
        "ext_remove" => {
            let Some(HostValue::Int(id)) = req.args.first() else {
                return req.reply.fail("no id");
            };
            state.menus.retain(|m| m.script != script || m.id != *id);
            state.toolbar.retain(|t| t.script != script || t.id != *id);
            state.context.retain(|c| c.script != script || c.id != *id);
            state.sections.retain(|s| s.script != script || s.id != *id);
            state.tabs.retain(|t| t.script != script || t.id != *id);
        }
        _ => return req.unsupported(),
    }
    req.reply.ok(vec![]);
}

fn tree_item(script: ScriptId, spec: TreeSpec, owner: String) -> TreeItem {
    TreeItem {
        script,
        id: spec.id,
        title: spec.title,
        owner,
        tree: spec.tree,
        local: Local::default(),
    }
}

/// Once per frame: drops what belongs to ended scripts, forwards clicks and shortcuts.
pub fn tick(app: &mut ExplorerApp, ctx: &egui::Context) {
    super::stock_slots::tick(app);
    let running: HashSet<ScriptId> = app
        .scripting
        .scripts
        .iter()
        .filter(|s| s.state() == ScriptState::Running)
        .map(|s| s.info().id)
        .collect();
    let state = &mut app.scripting.ui_ext;
    state.menus.retain(|m| running.contains(&m.script));
    state.toolbar.retain(|t| running.contains(&t.script));
    state.context.retain(|c| running.contains(&c.script));
    state.sections.retain(|s| running.contains(&s.script));
    state.tabs.retain(|t| running.contains(&t.script));

    // A shortcut acts like a click on its menu entry, unless the menu is hidden.
    let shortcuts: Vec<_> = app
        .scripting
        .ui_ext
        .menus
        .iter()
        .filter(|m| {
            let title = m.path.first().map_or("", String::as_str);
            super::stock::shown(app, super::stock::menu_id(title))
        })
        .filter_map(|m| m.shortcut.map(|s| (m.script, m.id, s)))
        .collect();
    let text = ctx.egui_wants_keyboard_input();
    for (script, id, shortcut) in shortcuts {
        if text && shortcut.conflicts_with_text_editing() {
            continue;
        }
        if ctx.input_mut(|i| i.consume_shortcut(&shortcut)) {
            click(app, script, id, HostValue::Nil);
        }
    }

    let mut outbox = std::mem::take(&mut app.scripting.ui_ext.outbox);
    let mut full = HashSet::new();
    outbox.retain(|(id, event)| {
        let Some(script) = app.scripting.script(*id) else {
            return false;
        };
        if full.contains(id) || !script.deliver(event.clone()) {
            full.insert(*id);
            return running.contains(id);
        }
        false
    });
    if !outbox.is_empty() {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    app.scripting.ui_ext.outbox = outbox;
}

/// Sends a context-menu click to its script.
pub fn deliver_clicks(app: &mut ExplorerApp, clicks: impl IntoIterator<Item = ScriptClick>) {
    for click in clicks {
        record(app, click.script, click.id, click.value);
    }
}

pub(crate) fn click(app: &mut ExplorerApp, script: ScriptId, id: i64, value: HostValue) {
    record(app, script, id, value);
}

fn record(app: &mut ExplorerApp, script: ScriptId, id: i64, value: HostValue) {
    let event = UiEvent {
        window: format!("ext:{id}"),
        instance: 0,
        id: String::new(),
        event: "click".into(),
        value,
    };
    app.scripting
        .ui_ext
        .outbox
        .push_back((script, event.into_hook()));
}

fn owner(app: &ExplorerApp, script: ScriptId) -> String {
    app.scripting
        .script(script)
        .map_or_else(String::new, |s| match &s.info().origin {
            rx_script::Origin::File(path) => {
                path.file_name().unwrap_or_default().display().to_string()
            }
            _ => s.info().name.clone(),
        })
}

/// Script entries of a built-in or script-created top-level menu.
pub fn menu_entries(app: &mut ExplorerApp, ui: &mut Ui, group: &str) {
    let items: Vec<MenuItem> = app
        .scripting
        .ui_ext
        .menus
        .iter()
        .filter(|m| m.path.first().is_some_and(|g| g == group))
        .cloned()
        .collect();
    if items.is_empty() {
        return;
    }
    ui.separator();
    if let Some((script, id)) = render_items(ui, &items, 1) {
        ui.close();
        click(app, script, id, HostValue::Nil);
    }
}

fn render_items(ui: &mut Ui, items: &[MenuItem], depth: usize) -> Option<(ScriptId, i64)> {
    let mut i = 0;
    while i < items.len() {
        let Some(key) = items[i].path.get(depth) else {
            i += 1;
            continue;
        };
        let mut j = i;
        while j < items.len() && items[j].path.get(depth) == Some(key) {
            j += 1;
        }
        let group = &items[i..j];
        if group.len() == 1 && group[0].path.len() == depth + 1 {
            let item = &group[0];
            let mut button = egui::Button::new(key);
            if let Some(shortcut) = item.shortcut {
                button = button.shortcut_text(ui.ctx().format_shortcut(&shortcut));
            }
            let clicked = ui
                .add(button)
                .on_hover_text(format!("Added by {}", item.owner))
                .clicked();
            if clicked {
                return Some((item.script, item.id));
            }
        } else {
            let mut found = None;
            ui.menu_button(key, |ui| found = render_items(ui, group, depth + 1));
            if found.is_some() {
                return found;
            }
        }
        i = j;
    }
    None
}

/// Top-level menus that only scripts added, e.g. "Tools".
pub fn top_level_menus(app: &mut ExplorerApp, ui: &mut Ui, builtins: &[&str]) {
    let mut names = Vec::new();
    for menu in &app.scripting.ui_ext.menus {
        if let Some(name) = menu.path.first() {
            if !builtins.contains(&name.as_str()) && !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    for name in names {
        if super::stock::shown(app, super::stock::menu_id(&name)) {
            ui.menu_button(&name, |ui| menu_entries(app, ui, &name));
        }
    }
}

/// Script toolbar buttons, drawn next to the menu bar.
pub fn toolbar_buttons(app: &mut ExplorerApp, ui: &mut Ui) {
    let items = app.scripting.ui_ext.toolbar.clone();
    for item in items {
        let icon = if item.icon.is_empty() {
            "●"
        } else {
            &item.icon
        };
        let tip = match item.tooltip.is_empty() {
            true => format!("Added by {}", item.owner),
            false => format!("{}\nAdded by {}", item.tooltip, item.owner),
        };
        if theme::tool_button(ui, icon, "", &tip).clicked() {
            click(app, item.script, item.id, HostValue::Nil);
        }
    }
}

/// "View → Layouts": the saved layouts at the app's storage folder.
pub fn layout_menu(app: &mut ExplorerApp, ui: &mut Ui) {
    let names = super::layouts::list();
    if names.is_empty() {
        ui.add_enabled(false, egui::Button::new("No saved layouts"));
        return;
    }
    for name in names {
        if ui.button(&name).clicked() {
            match super::layouts::load(&name) {
                Ok(layout) => layout.apply(app, ui.ctx()),
                Err(e) => app.log_line(format!("Layout {name}: {e}")),
            }
            ui.close();
        }
    }
}

/// Extra sections below the feature rows of every script.
pub fn feature_sections(app: &mut ExplorerApp, ui: &mut Ui) {
    let time = ui.input(|i| i.time);
    let state = &mut app.scripting.ui_ext;
    let mut events = Vec::new();
    for section in &mut state.sections {
        let title = match section.title.is_empty() {
            true => "Script section".to_string(),
            false => section.title.clone(),
        };
        let tip = format!("Added by {}", section.owner);
        let response = egui::CollapsingHeader::new(title)
            .id_salt(("script_section", section.script.0, section.id))
            .default_open(true)
            .show(ui, |ui| {
                script_ui::draw_tree(ui, &mut section.tree, &mut section.local)
            });
        response.header_response.on_hover_text(&tip);
        for (widget, event, value) in section.local.finish_events(&mut section.tree, time) {
            events.push((section.script, section.id, widget, event, value));
        }
    }
    for (script, id, widget, event, value) in events {
        push_widget(app, script, id, widget, event, value);
    }
}

/// The script tabs of the Details drawer: `(id, title, tooltip)`.
pub fn details_tabs(app: &ExplorerApp) -> Vec<(i64, String, String)> {
    app.scripting
        .ui_ext
        .tabs
        .iter()
        .map(|tab| {
            let title = match tab.title.is_empty() {
                true => "Script".to_string(),
                false => tab.title.clone(),
            };
            (tab.id, title, format!("Added by {}", tab.owner))
        })
        .collect()
}

/// Draws one script tab; false if it is gone already.
pub fn details_tab(app: &mut ExplorerApp, ui: &mut Ui, id: i64) -> bool {
    let time = ui.input(|i| i.time);
    let state = &mut app.scripting.ui_ext;
    let Some(tab) = state.tabs.iter_mut().find(|t| t.id == id) else {
        return false;
    };
    let owner = tab.owner.clone();
    let script = tab.script;
    ui.label(
        egui::RichText::new(format!("Added by {owner}"))
            .small()
            .color(theme::of(ui).muted),
    );
    egui::ScrollArea::vertical()
        .id_salt(("script_tab", script.0, id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            script_ui::draw_tree(ui, &mut tab.tree, &mut tab.local)
        });
    let events = tab.local.finish_events(&mut tab.tree, time);
    for (widget, event, value) in events {
        push_widget(app, script, id, widget, event, value);
    }
    true
}

fn push_widget(
    app: &mut ExplorerApp,
    script: ScriptId,
    id: i64,
    widget: String,
    event: &'static str,
    value: HostValue,
) {
    let event = UiEvent {
        window: format!("ext:{id}"),
        instance: 0,
        id: widget,
        event: event.into(),
        value,
    };
    app.scripting
        .ui_ext
        .outbox
        .push_back((script, event.into_hook()));
}

/// Queues an event of a script widget outside windows, e.g. in a stock bar (#32).
pub(crate) fn queue_event(app: &mut ExplorerApp, script: ScriptId, event: UiEvent) {
    app.scripting
        .ui_ext
        .outbox
        .push_back((script, event.into_hook()));
}

/// Every script context entry of one target.
pub fn context_items(app: &ExplorerApp, target: &str) -> Vec<ContextItem> {
    app.scripting
        .ui_ext
        .context
        .iter()
        .filter(|c| c.target == target)
        .cloned()
        .collect()
}

/// Parses e.g. `Ctrl+Shift+L` with egui's key names.
fn parse_shortcut(text: &str) -> Result<KeyboardShortcut, String> {
    let mut modifiers = Modifiers::NONE;
    let mut key = None;
    for part in text.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= Modifiers::CTRL,
            "shift" => modifiers |= Modifiers::SHIFT,
            "alt" | "option" => modifiers |= Modifiers::ALT,
            "cmd" | "command" | "super" | "meta" => modifiers |= Modifiers::COMMAND,
            _ => {
                key = Some(
                    Key::from_name(part)
                        .or_else(|| Key::from_name(&part.to_ascii_uppercase()))
                        .ok_or_else(|| format!("unknown key '{part}'"))?,
                );
            }
        }
    }
    let key = key.ok_or_else(|| format!("shortcut '{text}' has no key"))?;
    Ok(KeyboardShortcut::new(modifiers, key))
}

/// Built-in shortcuts that scripts may not take over.
fn builtin_shortcut(shortcut: &KeyboardShortcut) -> Option<&'static str> {
    let m = shortcut.modifiers;
    let plain = !m.alt && !m.ctrl && !m.shift && !m.command && !m.mac_cmd;
    let command = !m.alt && !m.shift && (m.ctrl || m.command || m.mac_cmd);
    if shortcut.logical_key == super::stock::RESTORE.logical_key
        && m.shift
        && (m.ctrl || m.command || m.mac_cmd)
    {
        return Some("Restore the standard GUI (Ctrl+Shift+F12)");
    }
    match (plain, command, shortcut.logical_key) {
        (true, _, Key::Space) => Some("Start / Stop Live (Space)"),
        (_, true, Key::Q) => Some("Exit (Ctrl+Q)"),
        (_, true, Key::G) => Some("Start / Stop Live (Ctrl+G)"),
        (_, true, Key::H) => Some("Snapshot (Ctrl+H)"),
        (_, true, Key::O) => Some("Open Graphics File (Ctrl+O)"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::AppAction;
    use crate::scripting::layouts::{self, Layout, ScriptPanel};
    use crate::scripting::test_rig::ScriptRig;
    use crate::views::ViewKind;
    use rx_data::plot_area::Rect;
    use rx_script::{AllowAll, ScriptState};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(20);

    fn wait(rig: &mut ScriptRig, what: &str, done: impl Fn(&ScriptRig) -> bool) {
        let start = Instant::now();
        while !done(rig) {
            assert!(start.elapsed() < WAIT, "{what}");
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
    }

    const DEMO: &str = r#"
        rx.ui.menu{path = "Tools/Hello", shortcut = "Ctrl+Shift+L",
          on_click = function() print("menu") end}
        rx.ui.toolbar_button{icon = "★", tooltip = "Hello",
          on_click = function() print("toolbar") end}
        rx.ui.context_menu{target = "image", label = "Where?",
          on_click = function(ctx) print("at", ctx.x, ctx.y, ctx.part) end}
        rx.ui.context_menu{target = "view", label = "Which?",
          on_click = function(ctx) print("view", ctx.view) end}
        rx.ui.context_menu{target = "feature", label = "What?",
          on_click = function(ctx) print("feature", ctx.feature) end}
        rx.ui.feature_panel_section{title = "Extra", children = {
          rx.ui.button{text = "Press", on_click = function() print("section") end}}}
        rx.ui.details_tab{title = "Demo", children = {rx.ui.label{text = "Hi"}}}
        print("ready")
    "#;

    fn contributions(rig: &ScriptRig) -> (usize, usize, usize, usize, usize) {
        let s = &rig.app.scripting.ui_ext;
        (
            s.menus.len(),
            s.toolbar.len(),
            s.context.len(),
            s.sections.len(),
            s.tabs.len(),
        )
    }

    fn drawn_texts(rig: &mut ScriptRig) -> Vec<(String, egui::Rect)> {
        rig.drawn_texts(Vec::new())
    }

    fn drawn_texts_after(
        rig: &mut ScriptRig,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        rig.drawn_texts(events)
    }

    #[test]
    fn the_chat_is_shown_and_hidden_from_the_menu_row() {
        let mut rig = ScriptRig::new();
        let click = |pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            vec![egui::Event::PointerMoved(pos), button(true), button(false)]
        };
        for open in [true, false] {
            let texts = drawn_texts(&mut rig);
            let (_, rect) = texts
                .iter()
                .find(|(text, _)| text.ends_with("AI Chat"))
                .expect("no AI Chat toggle");
            drawn_texts_after(&mut rig, click(rect.center()));
            assert_eq!(rig.app.chat.open, open);
        }
    }

    #[test]
    fn toolbar_buttons_are_on_screen() {
        let mut rig = ScriptRig::new();
        let script = r#"rx.ui.toolbar_button{icon = "PROBEBTN", on_click = function() end}
                        print("ready") rx.sleep(1e6)"#;
        let id = rig.spawn_with(script, Arc::new(AllowAll));
        wait(&mut rig, "button", |rig| {
            !rig.app.scripting.ui_ext.toolbar.is_empty() && rig.output_of(id).contains("ready")
        });
        let texts = drawn_texts(&mut rig);
        let (_, rect) = texts
            .iter()
            .find(|(text, _)| text.contains("PROBEBTN"))
            .expect("the button is not drawn");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        assert!(
            rect.is_positive() && screen.contains_rect(*rect),
            "off screen: {rect:?}"
        );
        rig.app.scripting.stop(id);
    }

    #[test]
    fn contributions_arrive_and_leave_with_the_script() {
        let mut rig = ScriptRig::new();
        let id = rig.spawn_with(DEMO, Arc::new(AllowAll));
        wait(&mut rig, "contributions", |rig| {
            contributions(rig) == (1, 1, 3, 1, 1) && rig.output_of(id).contains("ready")
        });
        assert_eq!(rig.app.scripting.ui_ext.menus[0].path, ["Tools", "Hello"]);
        assert!(rig.app.scripting.ui_ext.menus[0].shortcut.is_some());
        assert_eq!(rig.app.scripting.ui_ext.toolbar[0].owner, "console");

        let menu_id = rig.app.scripting.ui_ext.menus[0].id;
        click(&mut rig.app, id, menu_id, HostValue::Nil);
        wait(&mut rig, "menu click", |rig| {
            rig.output_of(id).contains("menu")
        });

        rig.app.scripting.stop(id);
        wait(&mut rig, "removal", |rig| {
            contributions(rig) == (0, 0, 0, 0, 0)
                && rig.app.scripting.state(id) != Some(ScriptState::Running)
        });
    }

    #[test]
    fn layouts_save_load_and_apply_on_the_fake_camera() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        for kind in [ViewKind::LinePlot, ViewKind::Plot3d] {
            rig.dispatch(AppAction::CreateView { kind, shape: None })
                .unwrap();
        }
        let id = rig.spawn_with(
            "rx.ui.panel{id = 'scriptPanel', title = 'S', side = 'right'} print('ready')",
            Arc::new(AllowAll),
        );
        wait(&mut rig, "panel", |rig| {
            rig.app.scripting.ui.windows().len() == 1 && rig.output_of(id).contains("ready")
        });

        let mut layout = Layout::get(&rig.app);
        assert!(layout.plot.ids().count() >= 2, "{:?}", layout.plot);
        assert_eq!(layout.script_panels.len(), 1);
        assert_eq!(layout.script_panels[0].id, "scriptPanel");
        layout.features = false;
        layout.cameras = false;
        layout.details = Some("log".into());
        layout.widths.details = Some(250.0);
        layout.script_panels[0].side = "left".into();

        let name = format!("test layout {}", std::process::id());
        let name = layouts::save(&rig.app, &name).unwrap();
        assert!(layouts::list().contains(&name.clone()));
        let loaded = layouts::load(&name).unwrap();
        assert_eq!(loaded, Layout::get(&rig.app));
        layout.apply(&mut rig.app, &rig.ctx);

        let (features, cameras, details) = rig.app.panels_shown();
        assert!(!features && !cameras);
        assert_eq!(details, Some("log"));
        assert_eq!(rig.app.scripting.ui.windows()[0].side(), "left");
        rig.frame();
        let width = Layout::get(&rig.app).widths.details.unwrap_or_default();
        assert!((width - 250.0).abs() < 60.0, "details width {width}");

        // Missing views and script panels are skipped, with a log line.
        let mut missing = Layout::get(&rig.app);
        missing.plot.add(999, Rect::new(1.0, 2.0, 300.0, 200.0));
        missing.script_panels.push(ScriptPanel {
            id: "gone".into(),
            owner: "gone.lua".into(),
            side: "left".into(),
            ..Default::default()
        });
        missing.apply(&mut rig.app, &rig.ctx);
        assert!(!rig.app.plot_area().contains(999));
        assert!(rig.app.state.log.iter().any(|l| l.contains("view 999")));
        assert!(rig.app.state.log.iter().any(|l| l.contains("'gone'")));

        let _ = std::fs::remove_file(layouts::layouts_dir_for_test().join(format!("{name}.json")));
        rig.app.scripting.stop(id);
        wait(&mut rig, "removal", |rig| {
            rig.app.scripting.ui.windows().is_empty()
        });
    }

    #[test]
    fn the_layout_api_reads_saves_and_applies() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        let (state, out) = rig.run(
            "local layout = rx.ui.layout.get()
             print(type(layout), type(layout.plot), type(layout.widths))
             local name = rx.ui.layout.save('api test layout')
             print(name)
             local back = rx.ui.layout.load(name)
             print(back.features, back.cameras)
             print(rx.ui.layout.list()[1] ~= nil)
             rx.ui.layout.apply(back)
             print('applied')",
        );
        assert_eq!(state, ScriptState::Finished, "{out}");
        assert!(out.contains("table\ttable\ttable"), "{out}");
        assert!(out.contains("api test layout"), "{out}");
        assert!(out.contains("true\ttrue"), "{out}");
        assert!(out.contains("true"), "{out}");
        assert!(out.contains("applied"), "{out}");
        let path = layouts::layouts_dir_for_test().join("api test layout.json");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_builtin_shortcut_is_refused() {
        let mut rig = ScriptRig::new();
        let (state, out) =
            rig.run("rx.ui.menu{path='Tools/X', shortcut='Ctrl+Q', on_click=function() end}");
        assert!(matches!(state, ScriptState::Failed(_)), "{out}");
        assert!(out.contains("Ctrl+Q"), "{out}");
        assert!(rig.app.scripting.ui_ext.menus.is_empty());
    }
}
