//! What the central area shows, and full screen, for scripts (#34).
//!
//! `rx.ui.stock.central{mode = …}` chooses the central area's mode:
//! - `views`: the stock workspace (image and analysis views),
//! - `image`: only the image stream ([`crate::image_view::ImageView::image_only`]),
//! - `script`: the script's widget tree. It is an `rx.ui` window with the id [`WINDOW`], which
//!   [`super::script_ui`] draws here instead of as a window; so updates and events are a window's.
//!
//! The last script that sets a mode wins; the views come back when that script stops
//! ([`State::drop_ended`], from `stock::tick`) and on Ctrl+Shift+F12 ([`State::restore`], from
//! `stock::State::restore`). The workspace is left alone meanwhile, so the views keep their
//! settings, and the image keeps being refreshed.
//!
//! `rx.app.fullscreen(on)` sends `ViewportCommand::Fullscreen`; the window leaves full screen when
//! the script that turned it on stops, and on Ctrl+Shift+F12. Commands wait for the next drawn
//! frame ([`show`]), since requests and `tick` run without one.

use std::collections::HashSet;

use egui::{Margin, Ui, ViewportCommand};
use rx_script::{HostRequest, HostValue, ScriptId};

use crate::app::ExplorerApp;

pub use rx_script::api::ui_stock::CENTRAL_WINDOW as WINDOW;

/// What the central area shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// The stock image and analysis views.
    #[default]
    Views,
    /// Only the image stream.
    Image,
    /// The widget tree of the script that set the mode.
    Script,
}

/// Part of [`super::stock::State`].
#[derive(Debug, Default)]
pub struct State {
    /// The script whose mode is shown; `None` for the views.
    current: Option<(ScriptId, Mode)>,
    /// The script that turned full screen on.
    fullscreen: Option<ScriptId>,
    /// Viewport commands for the next drawn frame.
    commands: Vec<ViewportCommand>,
}

impl State {
    /// The mode in effect and the script that set it.
    pub fn mode(&self) -> (Mode, Option<ScriptId>) {
        match self.current {
            Some((script, mode)) => (mode, Some(script)),
            None => (Mode::Views, None),
        }
    }

    /// Whether a script keeps the window in full screen.
    pub fn fullscreen(&self) -> bool {
        self.fullscreen.is_some()
    }

    /// The views, and no full screen (also when the user turned it on).
    pub fn restore(&mut self) {
        self.current = None;
        self.fullscreen = None;
        self.commands.push(ViewportCommand::Fullscreen(false));
    }

    /// Undoes what scripts that no longer run set.
    pub fn drop_ended(&mut self, running: &HashSet<ScriptId>) {
        if self.current.is_some_and(|(id, _)| !running.contains(&id)) {
            self.current = None;
        }
        if self.fullscreen.is_some_and(|id| !running.contains(&id)) {
            self.leave_fullscreen();
        }
    }

    fn leave_fullscreen(&mut self) {
        if self.fullscreen.take().is_some() {
            self.commands.push(ViewportCommand::Fullscreen(false));
        }
    }
}

/// Answers `stock_central(mode)` of `rx.ui.stock.central`.
pub fn handle(app: &mut ExplorerApp, req: HostRequest) {
    let mode = match req.args.first() {
        Some(HostValue::Str(mode)) => mode.as_str(),
        _ => return req.reply.fail("mode must be a string"),
    };
    let mode = match mode {
        "views" => None,
        "image" => Some(Mode::Image),
        "script" => {
            let windows = app.scripting.ui.windows();
            if !windows
                .iter()
                .any(|w| w.script == req.script && w.is_central())
            {
                return req.reply.fail("the script has no central-area tree");
            }
            Some(Mode::Script)
        }
        other => {
            return req
                .reply
                .fail(format!("unknown central-area mode '{other}'"))
        }
    };
    app.scripting.stock.central.current = mode.map(|mode| (req.script, mode));
    req.reply.ok(Vec::new());
}

/// Answers `rx.app.fullscreen(on)`.
pub fn fullscreen(app: &mut ExplorerApp, req: HostRequest) {
    let Some(HostValue::Bool(on)) = req.args.first() else {
        return req.reply.fail("on must be a boolean");
    };
    let state = &mut app.scripting.stock.central;
    state.fullscreen = on.then_some(req.script);
    state.commands.push(ViewportCommand::Fullscreen(*on));
    req.reply.ok(Vec::new());
}

/// Inner margin of the central panel: none around the bare image.
pub fn margin(app: &ExplorerApp) -> Margin {
    match app.scripting.stock.central.mode().0 {
        Mode::Image => Margin::ZERO,
        _ => Margin::same(6),
    }
}

/// Draws the central area unless it shows the views (then `false`: the app draws its workspace).
pub fn show(app: &mut ExplorerApp, ui: &mut Ui) -> bool {
    for command in std::mem::take(&mut app.scripting.stock.central.commands) {
        ui.ctx().send_viewport_cmd(command);
    }
    match app.scripting.stock.central.mode() {
        (Mode::Image, _) => {
            app.state.image.image_only(ui);
            true
        }
        (Mode::Script, Some(script)) => {
            let scripts = &mut app.scripting.ui;
            let drawn = egui::ScrollArea::vertical()
                .id_salt("central_script")
                .auto_shrink(false)
                .show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(Margin::same(16))
                        .show(ui, |ui| scripts.draw_central(ui, script))
                        .inner
                })
                .inner;
            if !drawn {
                // The script closed its tree.
                app.scripting.stock.central.current = None;
            }
            drawn
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect};
    use rx_script::{AllowAll, ScriptState};

    use super::*;
    use crate::actions::AppAction;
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
        let start = Instant::now();
        while !rig.output_of(id).contains("ready") {
            let out = rig.output_of(id);
            assert!(start.elapsed() < WAIT, "script not ready: {out}");
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
        id
    }

    fn mode(rig: &ScriptRig) -> Mode {
        rig.app.scripting.stock.central.mode().0
    }

    fn restore_keys() -> Vec<Event> {
        let modifiers = Modifiers::COMMAND | Modifiers::SHIFT;
        let event = |pressed| Event::Key {
            key: Key::F12,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        vec![event(true), event(false)]
    }

    fn drawn(texts: &[(String, Rect)], f: impl Fn(&str) -> bool) -> bool {
        texts.iter().any(|(t, r)| f(t) && r.is_positive())
    }

    /// The fake camera with one image and the stock views drawn.
    fn rig_with_image() -> (ScriptRig, String) {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        rig.dispatch(AppAction::Snapshot).expect("snapshot");
        wait(&mut rig, "image", |rig| rig.app.state.shown.is_some());
        let title = rig.app.state.views.map[&1].title();
        let texts = rig.drawn_texts(Vec::new());
        assert!(drawn(&texts, |t| t == title), "no view tab: {texts:?}");
        assert!(drawn(&texts, |t| t.ends_with("  grey")), "no palette");
        (rig, title)
    }

    #[test]
    fn image_mode_draws_the_image_alone_and_the_views_come_back() {
        let (mut rig, title) = rig_with_image();
        let plots = rig.app.plot_area().clone();
        let views = rig.app.state.views.map.len();

        let id = spawn(
            &mut rig,
            r#"rx.ui.stock.hide{"cameras", "features", "details"}
               rx.ui.stock.central{mode = 'image'} print("ready") rx.sleep(1e6)"#,
        );
        assert_eq!(mode(&rig), Mode::Image);
        let texts = rig.drawn_texts(Vec::new());
        assert!(!drawn(&texts, |t| t == title), "view tab drawn");
        assert!(!drawn(&texts, |t| t.ends_with("  grey")), "toolbar drawn");
        assert!(!drawn(&texts, |t| t == "No image"), "no image");
        // The rest of the window stays.
        assert!(drawn(&texts, |t| t == "racs-explorer"));

        // The readout follows the pointer over the image.
        let centre = Pos2::new(640.0, 450.0);
        rig.drawn_texts(vec![Event::PointerMoved(centre)]);
        let texts = rig.drawn_texts(vec![Event::PointerMoved(centre)]);
        assert!(drawn(&texts, |t| t.starts_with("x,y,z ")), "{texts:?}");

        // The stream goes on: a new image reaches the image view.
        let shown = rig.app.state.image.displayed;
        rig.dispatch(AppAction::Snapshot).expect("snapshot");
        wait(&mut rig, "next image", |rig| {
            rig.app.state.image.displayed > shown
        });

        // Back to the views, as they were.
        rig.app.scripting.stop(id);
        wait(&mut rig, "views back", |rig| mode(rig) == Mode::Views);
        let texts = rig.drawn_texts(Vec::new());
        assert!(drawn(&texts, |t| t == title), "view tab not back");
        assert!(drawn(&texts, |t| t.ends_with("  grey")), "toolbar not back");
        assert_eq!(*rig.app.plot_area(), plots);
        assert_eq!(rig.app.state.views.map.len(), views);
    }

    #[test]
    fn script_mode_draws_the_tree_and_events_reach_the_script() {
        let (mut rig, title) = rig_with_image();
        let id = spawn(
            &mut rig,
            r#"local w = rx.ui.stock.central{mode = 'script', children = {
                 rx.ui.label{id = 'step', text = 'Step 1 of 2'},
                 rx.ui.button{id = 'next', text = 'Next step', on_click = function()
                   print('clicked')
                 end},
               }}
               w:update('step', {text = 'Step 2 of 2'})
               print('value', w:value('step'), w.id)
               print("ready") rx.sleep(1e6)"#,
        );
        assert_eq!(mode(&rig), Mode::Script);
        let out = rig.output_of(id);
        assert!(out.contains("rx.central"), "{out}");
        let texts = rig.drawn_texts(Vec::new());
        assert!(drawn(&texts, |t| t == "Step 2 of 2"), "{texts:?}");
        assert!(!drawn(&texts, |t| t == title), "view tab drawn");
        // Not as a floating window as well.
        assert_eq!(texts.iter().filter(|(t, _)| t == "Next step").count(), 1);

        let (_, button) = texts.iter().find(|(t, _)| t == "Next step").unwrap();
        let at = button.center();
        let click = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        rig.drawn_texts(vec![Event::PointerMoved(at)]);
        rig.drawn_texts(vec![click(true), click(false)]);
        wait(&mut rig, "click reaches the script", |rig| {
            rig.output_of(id).contains("clicked")
        });

        // The restore key brings the views back; the script keeps running.
        rig.drawn_texts(restore_keys());
        assert_eq!(mode(&rig), Mode::Views);
        assert_eq!(rig.app.scripting.state(id), Some(ScriptState::Running));
        let texts = rig.drawn_texts(Vec::new());
        assert!(drawn(&texts, |t| t == title), "view tab not back");
        assert!(!drawn(&texts, |t| t == "Next step"), "tree still drawn");
        rig.app.scripting.stop(id);
    }

    #[test]
    fn scripts_switch_modes_and_the_last_one_wins() {
        let mut rig = ScriptRig::new();
        let a = spawn(
            &mut rig,
            r#"rx.ui.stock.central{mode = 'script', children = {rx.ui.label{text = 'one'}}}
               local w = rx.ui.stock.central{mode = 'script', children = {rx.ui.label{text = 'two'}}}
               print('old closed', rx.ui.get('rx.central') == w)
               rx.ui.stock.central{mode = 'image'}
               print('window', rx.ui.get('rx.central'))
               print("ready") rx.sleep(1e6)"#,
        );
        let out = rig.output_of(a);
        assert!(out.contains("old closed\ttrue"), "{out}");
        assert!(out.contains("window\tnil"), "{out}");
        assert_eq!(
            rig.app.scripting.stock.central.mode(),
            (Mode::Image, Some(a))
        );

        let b = spawn(
            &mut rig,
            r#"rx.ui.stock.central{mode = 'script', children = {rx.ui.label{text = 'b'}}}
               print("ready") rx.sleep(1e6)"#,
        );
        assert_eq!(
            rig.app.scripting.stock.central.mode(),
            (Mode::Script, Some(b))
        );
        // `a` stopping does not change b's mode.
        rig.app.scripting.stop(a);
        wait(&mut rig, "a stopped", |rig| {
            rig.app.scripting.state(a) != Some(ScriptState::Running)
        });
        rig.frame();
        assert_eq!(mode(&rig), Mode::Script);
        rig.app.scripting.stop(b);
        wait(&mut rig, "views back", |rig| mode(rig) == Mode::Views);

        let (state, out) = rig.run("rx.ui.stock.central{mode = 'nope'}");
        assert!(
            matches!(&state, ScriptState::Failed(e) if e.contains("'views'")),
            "{out}"
        );
        let (state, out) = rig.run("rx.ui.stock.central{mode = 'script'}");
        assert!(
            matches!(&state, ScriptState::Failed(e) if e.contains("children")),
            "{out}"
        );
    }

    #[test]
    fn fullscreen_is_left_when_the_script_stops_and_on_the_restore_key() {
        let mut rig = ScriptRig::new();
        // The full-screen commands sent since the last call.
        let sent = |rig: &mut ScriptRig| -> Vec<bool> {
            let commands = std::mem::take(&mut rig.commands);
            let on = |c: ViewportCommand| match c {
                ViewportCommand::Fullscreen(on) => Some(on),
                _ => None,
            };
            commands.into_iter().filter_map(on).collect()
        };
        sent(&mut rig);
        let id = spawn(
            &mut rig,
            r#"rx.app.fullscreen(true) print("ready") rx.sleep(1e6)"#,
        );
        rig.drawn_texts(Vec::new());
        assert_eq!(sent(&mut rig), [true]);
        assert!(rig.app.scripting.stock.central.fullscreen());
        rig.drawn_texts(Vec::new());
        assert_eq!(sent(&mut rig), [false; 0], "sent once");

        rig.app.scripting.stop(id);
        wait(&mut rig, "fullscreen left", |rig| {
            !rig.app.scripting.stock.central.fullscreen()
        });
        rig.drawn_texts(Vec::new());
        assert_eq!(sent(&mut rig), [false]);

        let id = spawn(
            &mut rig,
            r#"rx.app.fullscreen(true) print("ready") rx.sleep(1e6)"#,
        );
        rig.drawn_texts(Vec::new());
        assert_eq!(sent(&mut rig), [true]);
        rig.drawn_texts(restore_keys());
        assert_eq!(sent(&mut rig), [false]);
        assert!(!rig.app.scripting.stock.central.fullscreen());
        assert_eq!(rig.app.scripting.state(id), Some(ScriptState::Running));
        // Stopping it later changes nothing.
        rig.app.scripting.stop(id);
        wait(&mut rig, "stopped", |rig| {
            rig.app.scripting.state(id) != Some(ScriptState::Running)
        });
        rig.drawn_texts(Vec::new());
        assert_eq!(sent(&mut rig), [false; 0]);

        // A script that turns it off itself.
        let (state, out) = rig.run("rx.app.fullscreen(true) rx.app.fullscreen(false)");
        assert_eq!(state, ScriptState::Finished, "{out}");
        rig.drawn_texts(Vec::new());
        assert_eq!(sent(&mut rig), [true, false]);
        assert!(!rig.app.scripting.stock.central.fullscreen());
    }

    /// Draws full frames until a drawn text matches.
    fn wait_drawn(rig: &mut ScriptRig, what: &str, f: impl Fn(&str) -> bool) {
        let start = Instant::now();
        loop {
            let texts = rig.drawn_texts(Vec::new());
            if drawn(&texts, &f) {
                return;
            }
            assert!(start.elapsed() < WAIT, "{what}: {texts:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Clicks the button with this text in a full frame.
    fn click_text(rig: &mut ScriptRig, text: &str) {
        let texts = rig.drawn_texts(Vec::new());
        let (_, rect) = texts
            .iter()
            .find(|(t, r)| t == text && r.is_positive())
            .unwrap_or_else(|| panic!("no '{text}': {texts:?}"));
        let at = rect.center();
        let click = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        rig.drawn_texts(vec![Event::PointerMoved(at)]);
        rig.drawn_texts(vec![click(true), click(false)]);
    }

    /// `docs/scripting/examples/kiosk.lua`: wizard in the central area, then the full-screen
    /// image stream with the live label, and everything back when it stops.
    #[test]
    fn the_kiosk_example_goes_from_the_wizard_to_the_stream() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        let kiosk = include_str!("../../../docs/scripting/examples/kiosk.lua");
        let id = rig.spawn_with(kiosk, Arc::new(AllowAll));
        wait(&mut rig, "wizard", |rig| mode(rig) == Mode::Script);
        let texts = rig.drawn_texts(Vec::new());
        assert!(
            drawn(&texts, |t| t == "Kiosk setup — step 1 of 2"),
            "{texts:?}"
        );
        assert!(!drawn(&texts, |t| t == "racs-explorer"), "header drawn");

        click_text(&mut rig, "Next");
        wait_drawn(&mut rig, "step 2", |t| t == "Kiosk setup — step 2 of 2");
        click_text(&mut rig, "Start");
        wait(&mut rig, "image mode and full screen", |rig| {
            mode(rig) == Mode::Image && rig.app.scripting.stock.central.fullscreen()
        });
        wait_drawn(&mut rig, "live label", |t| {
            t.starts_with("mean ") && t.ends_with(" fps")
        });
        let out = rig.output_of(id);
        assert_eq!(
            rig.app.scripting.state(id),
            Some(ScriptState::Running),
            "{out}"
        );

        rig.app.scripting.stop(id);
        wait(&mut rig, "views back", |rig| mode(rig) == Mode::Views);
        let texts = rig.drawn_texts(Vec::new());
        assert!(drawn(&texts, |t| t == "racs-explorer"), "header not back");
        assert!(!drawn(&texts, |t| t.starts_with("mean ")), "overlay left");
        assert!(!rig.app.scripting.stock.central.fullscreen());
    }
}
