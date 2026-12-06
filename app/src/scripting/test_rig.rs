//! The whole app without a window, for tests that run scripts against it.
//!
//! ```ignore
//! let mut rig = ScriptRig::new();
//! let (state, out) = rig.run("print(rx.version)");
//! assert_eq!(state, ScriptState::Finished);
//! ```

use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Parser;
use rx_script::{AllowAll, Origin, PermissionGate, ScriptId, ScriptState, SpawnOptions};

use crate::actions::{AppAction, AppHook};
use crate::app::ExplorerApp;
use crate::cli::Cli;

pub struct ScriptRig {
    pub ctx: egui::Context,
    pub app: ExplorerApp,
    pub hooks: std::sync::mpsc::Receiver<AppHook>,
    pub seen: Vec<AppHook>,
    /// Viewport commands of all frames so far; tests clear it as they like.
    pub commands: Vec<egui::ViewportCommand>,
}

impl Default for ScriptRig {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptRig {
    /// No discovery on the network, no window.
    pub fn new() -> Self {
        Self::with_args(&[])
    }

    /// The same with command-line options, e.g. `["--reset-gui"]`.
    pub fn with_args(args: &[&str]) -> Self {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let cli = Cli::parse_from(std::iter::once("test").chain(args.iter().copied()));
        let mut app = ExplorerApp::build(&cc, cli);
        let hooks = app.hooks.subscribe();
        let mut rig = Self {
            ctx,
            app,
            hooks,
            seen: Vec::new(),
            commands: Vec::new(),
        };
        rig.frame();
        rig
    }

    /// One frame of the app (answers script requests, runs queued actions).
    pub fn frame(&mut self) {
        let out = super::headless::frame(&self.ctx, &mut self.app);
        self.seen.extend(self.hooks.try_iter());
        self.keep_commands(out);
    }

    /// Screenshot requests are dropped, as a real frame without a window would: their callbacks
    /// keep waiting scripts busy while they live.
    fn keep_commands(&mut self, mut out: egui::FullOutput) {
        if let Some(root) = out.viewport_output.remove(&egui::ViewportId::ROOT) {
            let kept = root.commands.into_iter();
            let kept = kept.filter(|c| !matches!(c, egui::ViewportCommand::Screenshot(_)));
            self.commands.extend(kept);
        }
    }

    pub fn dispatch(&mut self, action: AppAction) -> crate::actions::ActionResult {
        let r = self.app.dispatch(&self.ctx, action);
        self.seen.extend(self.hooks.try_iter());
        r
    }

    /// Draws one whole frame of the app at 1280×800 with these input events; returns the texts
    /// drawn and what is visible of them.
    pub fn drawn_texts(&mut self, events: Vec<egui::Event>) -> Vec<(String, egui::Rect)> {
        fn collect(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, clip, out)),
                egui::Shape::Text(text) => {
                    let rect = text.visual_bounding_rect().intersect(clip);
                    out.push((text.galley.text().to_string(), rect));
                }
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let (app, mut f) = (&mut self.app, eframe::Frame::_new_kittest());
        let mut out = self
            .ctx
            .run_ui(input, |ui| eframe::App::ui(app, ui, &mut f));
        out.textures_delta.clear();
        self.seen.extend(self.hooks.try_iter());
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        self.keep_commands(out);
        texts
    }

    /// Opens the in-process fake camera and waits until it is open.
    pub fn open_fake(&mut self) {
        self.dispatch(AppAction::ConnectFake).expect("connect_fake");
        self.wait_hook("device_opened", Duration::from_secs(20));
    }

    /// Draws frames until `hook` was seen.
    pub fn wait_hook(&mut self, hook: &str, timeout: Duration) {
        let t = Instant::now();
        while !self.seen.iter().any(|h| h.name() == hook) {
            assert!(t.elapsed() < timeout, "no {hook} within {timeout:?}");
            std::thread::sleep(Duration::from_millis(5));
            self.frame();
        }
    }

    /// Starts a script with the given gate.
    pub fn spawn_with(&mut self, source: &str, gate: Arc<dyn PermissionGate>) -> ScriptId {
        self.app
            .scripting
            .spawn(source, Origin::Console, gate, SpawnOptions::default())
    }

    /// Draws frames until the script is no longer running; returns its final state.
    pub fn wait_script(&mut self, id: ScriptId, timeout: Duration) -> ScriptState {
        let t = Instant::now();
        loop {
            self.frame();
            match self.app.scripting.state(id) {
                Some(ScriptState::Running) | None => {}
                Some(state) => {
                    // Output that arrived with the end.
                    self.frame();
                    return state;
                }
            }
            assert!(
                t.elapsed() < timeout,
                "script still running after {timeout:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Runs a script with every permission until it ends; returns its state and its output text.
    pub fn run(&mut self, source: &str) -> (ScriptState, String) {
        let id = self.spawn_with(source, Arc::new(AllowAll));
        let state = self.wait_script(id, Duration::from_secs(30));
        (state, self.output_of(id))
    }

    /// Everything a script printed so far (stdout, stderr and errors), one line per entry.
    pub fn output_of(&self, id: ScriptId) -> String {
        self.app
            .scripting
            .output
            .iter()
            .filter(|o| o.script == id)
            .map(|o| o.text.trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_runs_against_the_app() {
        let mut rig = ScriptRig::new();
        let (state, out) = rig.run("print('hello ' .. rx.version)");
        assert_eq!(state, ScriptState::Finished, "{out}");
        assert!(out.contains("hello "), "{out}");
    }

    #[test]
    fn script_errors_end_the_script() {
        let mut rig = ScriptRig::new();
        let (state, _) = rig.run("error('boom')");
        assert!(matches!(state, ScriptState::Failed(ref e) if e.contains("boom")));
    }
}

#[cfg(test)]
mod net_tests {
    use super::*;

    #[test]
    fn json_is_available_in_app_scripts() {
        let mut rig = ScriptRig::new();
        let (state, out) = rig.run(
            "local t = rx.json.decode('{\"a\":[1,2]}'); print(rx.json.encode(t.a, {pretty=false}))",
        );
        assert_eq!(state, ScriptState::Finished, "{out}");
        assert!(out.contains("[1,2]"), "{out}");
    }
}
