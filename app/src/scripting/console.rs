//! Lua console panel (#14): one long-lived script session, fed line by line.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use egui::{Key, Modifiers, RichText};
use rx_script::api::console::{ConsoleApi, INPUT, SESSION};
use rx_script::{
    AllowAll, ApiModule, HookEvent, HostRequest, HostValue, Origin, OutputStream, PermissionGate,
    ScriptId, ScriptOutput, ScriptState, SpawnOptions,
};

use crate::actions::{AppAction, Panel};
use crate::app::ExplorerApp;
use crate::{icons, theme};

const LOCKED: &str = "unsigned scripts are not allowed";

/// The `rx_script::ApiModule`s of this namespace.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    vec![Arc::new(ConsoleApi)]
}

/// State of the console, kept in [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    pub open: bool,
    input: String,
    /// The entry of the history that is shown, and what was typed before.
    recalled: Option<(usize, String)>,
    session: Option<ScriptId>,
    /// The session waits for a line; true: the last statement is incomplete.
    prompt: Option<bool>,
    /// Submitted lines the session did not ask for yet.
    queue: VecDeque<String>,
    /// Scripts whose output is shown: all sessions and the runs of the editor.
    pub scripts: HashSet<ScriptId>,
    /// "Allow unsigned scripts" was clicked and has to be confirmed.
    confirm: bool,
}

/// Permissions of console and editor scripts.
// TODO(#18): `ScriptHost::gate_for`.
pub fn console_gate(app: &ExplorerApp, origin: &Origin) -> Arc<dyn PermissionGate> {
    if app.developer() {
        Arc::new(AllowAll)
    } else {
        // Asks the user for every capability, like any other loose script (#18).
        app.scripting.gate_for(origin, None)
    }
}

/// Starts console or editor code, if the user allows unsigned scripts.
pub fn spawn(app: &mut ExplorerApp, source: &str, origin: Origin) -> Result<ScriptId, String> {
    if !app.state.prefs.scripting_allow_unsigned {
        return Err(LOCKED.into());
    }
    let gate = console_gate(app, &origin);
    let host = &mut app.scripting;
    // Earlier runs.
    host.scripts
        .retain(|s| s.info().origin != origin || s.state() == ScriptState::Running);
    let id = host.spawn(source, origin, gate, SpawnOptions::default());
    host.console.scripts.insert(id);
    Ok(id)
}

/// The session, if it is still running.
fn session(app: &ExplorerApp) -> Option<ScriptId> {
    let id = app.scripting.console.session?;
    (app.scripting.state(id) == Some(ScriptState::Running)).then_some(id)
}

/// Runs a line in the session; starts one if there is none.
pub fn submit(app: &mut ExplorerApp, line: String) -> Result<(), String> {
    if !app.state.prefs.scripting_allow_unsigned {
        return Err(LOCKED.into());
    }
    if session(app).is_none() {
        stop(app);
        app.scripting.console.session = Some(spawn(app, SESSION, Origin::Console)?);
    }
    app.state.prefs.remember_console_line(&line);
    app.scripting.console.queue.push_back(line);
    feed(app);
    Ok(())
}

/// Ends the session with its globals. The next line starts a new one.
pub fn stop(app: &mut ExplorerApp) {
    let console = &mut app.scripting.console;
    console.prompt = None;
    console.queue.clear();
    if let Some(id) = console.session.take() {
        app.scripting.stop(id);
    }
}

/// Sends the next line if the session waits for one.
fn feed(app: &mut ExplorerApp) {
    let host = &mut app.scripting;
    let (Some(id), Some(_), Some(line)) = (
        host.console.session,
        host.console.prompt,
        host.console.queue.front(),
    ) else {
        return;
    };
    let event = HookEvent {
        name: INPUT.into(),
        payload: HostValue::Str(line.clone()),
    };
    if host.script(id).is_some_and(|s| s.deliver(event)) {
        host.console.queue.pop_front();
        host.console.prompt = None;
    }
}

/// Answers a request of this namespace.
pub fn handle(app: &mut ExplorerApp, _ctx: &egui::Context, req: HostRequest) {
    match (req.op.as_str(), req.args.as_slice()) {
        ("prompt", [HostValue::Bool(incomplete)]) => {
            // A stopped session may still ask.
            if app.scripting.console.session == Some(req.script) {
                app.scripting.console.prompt = Some(*incomplete);
            }
            req.reply.ok(vec![]);
            feed(app);
        }
        _ => req.unsupported(),
    }
}

/// The panel at the bottom of the window.
pub fn show(app: &mut ExplorerApp, ui: &mut egui::Ui) {
    if !app.scripting.console.open {
        return;
    }
    let pal = theme::of(ui);
    egui::Panel::bottom("console")
        .resizable(true)
        .default_size(240.0)
        .frame(
            egui::Frame::new()
                .fill(pal.surface)
                .inner_margin(egui::Margin::symmetric(14, 8))
                .stroke(egui::Stroke::new(1.0, pal.border)),
        )
        .show(ui, |ui| {
            let ctx = ui.ctx().clone();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Lua console").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::tool_button(ui, icons::X, "", "Hide").clicked() {
                        let (panel, show) = (Panel::Console, false);
                        let _ = app.dispatch(&ctx, AppAction::ShowPanel { panel, show });
                    }
                    if theme::tool_button(ui, icons::PROHIBIT, "", "Clear the output").clicked() {
                        let host = &mut app.scripting;
                        host.output
                            .retain(|o| !host.console.scripts.contains(&o.script));
                    }
                    let tip = "Stop the running statement and start over without its globals";
                    let running = session(app).is_some();
                    ui.add_enabled_ui(running, |ui| {
                        if theme::tool_button(ui, icons::STOP, "Stop", tip).clicked() {
                            stop(app);
                        }
                    });
                });
            });
            if !allowed(app, ui) {
                ui.take_available_space();
                return;
            }
            // The input stays visible below the output.
            let input = egui::Panel::bottom("console_input").frame(egui::Frame::new());
            input.show(ui, |ui| input_ui(app, ui));
            let host = &app.scripting;
            output_ui(ui, "console_output", &host.output, true, |id| {
                host.console.scripts.contains(&id)
            });
        });
}

fn input_ui(app: &mut ExplorerApp, ui: &mut egui::Ui) {
    let id = egui::Id::unique("console_line");
    let focused = ui.memory(|m| m.has_focus(id));
    let busy = session(app).is_some() && app.scripting.console.prompt.is_none();
    let mut input = std::mem::take(&mut app.scripting.console.input);

    let mut recalled = false;
    if focused {
        // `consume_key` would take Shift+Enter too.
        let enter = ui.input_mut(|i| {
            let events = i.events.len();
            i.events.retain(|e| {
                !matches!(e, egui::Event::Key { key: Key::Enter, pressed: true, modifiers, .. }
                    if modifiers.is_none())
            });
            i.events.len() < events
        });
        if enter {
            let incomplete = app.scripting.console.prompt == Some(true);
            if incomplete || !input.trim().is_empty() {
                app.scripting.console.recalled = None;
                // Cannot fail: the input is only shown while scripts are allowed.
                let _ = submit(app, std::mem::take(&mut input));
            }
        }
        // In longer input the arrows move the cursor.
        let history = &app.state.prefs.console_history;
        let recall = &mut app.scripting.console.recalled;
        if recall.is_some() || !input.contains('\n') {
            let (up, down) = ui.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::ArrowUp),
                    i.consume_key(Modifiers::NONE, Key::ArrowDown),
                )
            });
            if up || down {
                recalled = browse(history, recall, &mut input, up);
            }
        }
    }

    ui.horizontal_top(|ui| {
        let prompt = match app.scripting.console.prompt {
            Some(true) => ">>",
            _ if busy => "…",
            _ => ">",
        };
        ui.label(
            RichText::new(prompt)
                .monospace()
                .color(theme::of(ui).accent),
        );
        let edit = egui::TextEdit::multiline(&mut input)
            .id(id)
            .font(egui::TextStyle::Monospace)
            .desired_rows(1)
            .desired_width(f32::INFINITY)
            .hint_text("Lua, e.g. rx.version. Enter runs it, Shift+Enter adds a line")
            .show(ui);
        if edit.response.changed() {
            app.scripting.console.recalled = None;
        }
        if recalled {
            let end = egui::text::CCursor::new(input.chars().count());
            let mut state = edit.state;
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), id);
        }
    });
    app.scripting.console.input = input;
}

/// Shows the previous (`up`) or next line of the history. False if there is none.
fn browse(
    history: &[String],
    recalled: &mut Option<(usize, String)>,
    input: &mut String,
    up: bool,
) -> bool {
    let (at, typed) = match recalled.take() {
        Some((at, typed)) => (at.min(history.len()), typed),
        None => (history.len(), input.clone()),
    };
    let to = if up { at.saturating_sub(1) } else { at + 1 };
    if let Some(line) = history.get(to) {
        *input = line.clone();
        *recalled = Some((to, typed));
    } else {
        *input = typed;
    }
    to != at
}

/// Whether local scripts may run. If not, explains it and offers to allow them.
pub fn allowed(app: &mut ExplorerApp, ui: &mut egui::Ui) -> bool {
    let allow = &mut app.state.prefs.scripting_allow_unsigned;
    if *allow {
        return true;
    }
    let confirm = &mut app.scripting.console.confirm;
    ui.add_space(8.0);
    if !*confirm {
        ui.label("The console and the script editor run code that nobody signed. This is off.");
        *confirm = ui.button("Allow unsigned scripts...").clicked();
        return false;
    }
    ui.label(format!(
        "{}  Scripts can control the app and, with your permission, the camera and your files. \
         Only run code you trust.",
        icons::WARNING
    ));
    ui.horizontal(|ui| {
        if ui.button("Allow").clicked() {
            *allow = true;
            *confirm = false;
        }
        if ui.button("Cancel").clicked() {
            *confirm = false;
        }
    });
    false
}

/// Output of the scripts `shown` selects. `ids`: with their numbers.
pub fn output_ui(
    ui: &mut egui::Ui,
    salt: &str,
    output: &VecDeque<ScriptOutput>,
    ids: bool,
    shown: impl Fn(ScriptId) -> bool,
) {
    let text_color = theme::of(ui).text;
    egui::ScrollArea::vertical()
        .id_salt(salt)
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for o in output.iter().filter(|o| shown(o.script)) {
                let color = match o.stream {
                    OutputStream::Stdout => text_color,
                    OutputStream::Stderr => theme::of(ui).warn,
                    OutputStream::Error => theme::of(ui).danger,
                };
                let text = if ids {
                    format!("[{}] {}", o.script, o.text)
                } else {
                    o.text.clone()
                };
                ui.label(RichText::new(text).monospace().color(color));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::test_rig::ScriptRig;
    use std::time::{Duration, Instant};

    fn rig() -> ScriptRig {
        let mut rig = ScriptRig::new();
        rig.app.state.prefs.scripting_allow_unsigned = true;
        rig.dispatch(AppAction::ShowPanel {
            panel: Panel::Console,
            show: true,
        })
        .unwrap();
        rig
    }

    /// Submits a line and draws frames until the session is ready for the next one.
    fn line(rig: &mut ScriptRig, text: &str) {
        submit(&mut rig.app, text.into()).unwrap();
        wait(rig, |c| c.queue.is_empty() && c.prompt.is_some());
    }

    fn wait(rig: &mut ScriptRig, done: impl Fn(&State) -> bool) {
        let start = Instant::now();
        while !done(&rig.app.scripting.console) {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
        rig.frame();
    }

    fn output(rig: &ScriptRig) -> String {
        rig.output_of(rig.app.scripting.console.session.unwrap())
    }

    #[test]
    fn session_keeps_globals_and_continues_statements() {
        let mut rig = rig();
        line(&mut rig, "x = 41");
        line(&mut rig, "return x + 1");
        line(&mut rig, "x + 2");
        line(&mut rig, "for i=1,2 do");
        assert_eq!(rig.app.scripting.console.prompt, Some(true));
        line(&mut rig, "print('i' .. i) end");
        assert_eq!(rig.app.scripting.console.prompt, Some(false));
        assert_eq!(
            output(&rig),
            "> x = 41\n> return x + 1\n42\n> x + 2\n43\n\
             > for i=1,2 do\n>> print('i' .. i) end\ni1\ni2"
        );
    }

    /// Draws a frame with a key press; returns the text of the input.
    fn press(rig: &mut ScriptRig, key: Key, modifiers: Modifiers) -> String {
        let event = egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let input = egui::RawInput {
            events: vec![event],
            ..Default::default()
        };
        let (app, mut f) = (&mut rig.app, eframe::Frame::_new_kittest());
        let mut out = rig.ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut f));
        out.textures_delta.clear();
        app.scripting.console.input.clone()
    }

    #[test]
    fn keyboard() {
        let mut rig = rig();
        let id = egui::Id::unique("console_line");
        rig.ctx.memory_mut(|m| m.request_focus(id));
        rig.frame();
        assert_eq!(press(&mut rig, Key::Enter, Modifiers::SHIFT), "\n");
        assert_eq!(press(&mut rig, Key::Enter, Modifiers::NONE), "\n");
        assert!(
            rig.app.scripting.console.session.is_none(),
            "nothing to run"
        );
        rig.app.scripting.console.input = "y = 5".into();
        assert_eq!(press(&mut rig, Key::Enter, Modifiers::NONE), "");
        assert_eq!(press(&mut rig, Key::ArrowUp, Modifiers::NONE), "y = 5");
        assert_eq!(press(&mut rig, Key::ArrowDown, Modifiers::NONE), "");
        wait(&mut rig, |c| c.queue.is_empty() && c.prompt.is_some());
        assert_eq!(output(&rig), "> y = 5");
    }

    #[test]
    fn errors_do_not_end_the_session() {
        let mut rig = rig();
        line(&mut rig, "x = 1");
        line(&mut rig, "error('boom')");
        line(&mut rig, "x = = 2");
        line(&mut rig, "coroutine.create(print)");
        line(&mut rig, "x");
        let out = output(&rig);
        assert!(out.contains("console:1: boom"), "{out}");
        assert!(out.contains("unexpected symbol"), "{out}");
        assert!(out.contains("\nthread: "), "{out}");
        assert!(out.ends_with("> x\n1"), "{out}");
    }

    #[test]
    fn events_are_handled_between_lines() {
        let mut rig = rig();
        line(
            &mut rig,
            "rx.on('device_lost', function() print('lost') end)",
        );
        rig.app.emit(crate::actions::AppHook::DeviceLost);
        let start = Instant::now();
        while !output(&rig).ends_with("lost") {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
    }

    #[test]
    fn stop_and_start_over() {
        let mut rig = rig();
        line(&mut rig, "x = 1");
        submit(&mut rig.app, "while true do end".into()).unwrap();
        wait(&mut rig, |c| c.queue.is_empty());
        let old = rig.app.scripting.console.session.unwrap();
        stop(&mut rig.app);
        assert_eq!(
            rig.wait_script(old, Duration::from_secs(20)),
            ScriptState::Stopped
        );
        line(&mut rig, "x");
        assert_ne!(rig.app.scripting.console.session, Some(old));
        assert_eq!(output(&rig), "> x\nnil");
    }

    #[test]
    fn needs_unsigned_scripts() {
        let mut rig = ScriptRig::new();
        assert!(submit(&mut rig.app, "x = 1".into()).is_err());
        assert!(rig.app.scripting.scripts.is_empty());
        // Scripts can run this action, so it must not unlock them.
        let values = serde_json::Map::from_iter([("scripting_allow_unsigned".into(), true.into())]);
        rig.dispatch(AppAction::SetPreferences { values }).unwrap();
        assert!(!rig.app.state.prefs.scripting_allow_unsigned);
    }

    #[test]
    fn history() {
        let lines = ["a".to_string(), "b".to_string()];
        let (mut recalled, mut input) = (None, "typed".to_string());
        let mut go = |up| {
            browse(&lines, &mut recalled, &mut input, up);
            input.clone()
        };
        let seen = [true, true, true, false, false, false].map(&mut go);
        assert_eq!(seen, ["b", "a", "a", "b", "typed", "typed"]);
    }
}
