//! Scripting host (ADR 0006): owns the [`ScriptRuntime`], answers the scripts' [`HostRequest`]s on
//! the GUI thread and keeps their output.
//!
//! Every namespace has its own file. A file provides
//! - `modules()`: the `rx_script::ApiModule`s it adds to every script,
//! - `State`: its part of [`ScriptHost`] (pending requests, subscriptions, widgets, …),
//! - `handle(app, ctx, req)`: answers requests of its namespaces (see [`ExplorerApp::handle_script_request`]),
//! - `tick(app, ctx)`: runs once per frame (answer late replies, forward events).
//!
//! Issues: camera #8, frame #9, io #10, app/view/image #11, hooks #12, http #13, console #14,
//! ui #16. Keep each issue's code in its own file; only the lists below are shared.

// Skeleton shared by #8–#17: parts become used as those issues land. Remove when they are all in.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::Arc;

use rx_script::{
    ApiModule, HostRequest, HostSide, Origin, OutputStream, PermissionGate, ScriptConfig,
    ScriptHandle, ScriptId, ScriptOutput, ScriptRuntime, ScriptState, SpawnOptions,
};

use crate::app::ExplorerApp;

pub mod console;
pub mod editor;
#[cfg(test)]
mod examples;
pub mod headless;
pub mod hooks;
pub mod host_app;
pub mod host_camera;
pub mod host_frame;
pub mod host_io;
pub mod host_net;
pub mod layouts;
pub mod local_key;
pub mod overlays;
pub mod permissions;
pub mod plugin_create;
pub mod plugin_dialogs;
pub mod plugin_manager;
pub mod plugins;
pub mod script_ui;
pub mod start;
pub mod stock;
pub mod stock_central;
pub mod stock_slots;
#[cfg(test)]
pub mod test_rig;
pub mod ui_ext;

/// Output lines kept for the console and the log.
const OUTPUT_LINES: usize = 2000;

/// Namespaces that need a window.
const GUI_ONLY: &[&str] = &["ui", "view", "image"];

/// Every namespace scripts get in the GUI and headless.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    let mut all = Vec::new();
    all.extend(host_camera::modules());
    all.extend(host_frame::modules());
    all.extend(host_io::modules());
    all.extend(host_app::modules());
    all.extend(hooks::modules());
    all.extend(host_net::modules());
    all.extend(script_ui::modules());
    all.extend(console::modules());
    all
}

pub struct ScriptHost {
    runtime: ScriptRuntime,
    host: HostSide,
    /// Running and finished scripts (finished ones stay until removed, for their state).
    pub scripts: Vec<ScriptHandle>,
    /// Recent output of all scripts, oldest first.
    pub output: VecDeque<ScriptOutput>,
    pub camera: host_camera::State,
    pub frame: host_frame::State,
    pub io: host_io::State,
    pub app: host_app::State,
    pub hooks: hooks::State,
    pub net: host_net::State,
    pub ui: script_ui::State,
    pub ui_ext: ui_ext::State,
    pub layouts: layouts::State,
    pub stock: stock::State,
    pub stock_slots: stock_slots::State,
    pub console: console::State,
    pub editor: editor::State,
    pub permissions: permissions::State,
    pub plugins: plugins::State,
    pub plugin_dialogs: plugin_dialogs::State,
    pub plugin_create: plugin_create::State,
    pub plugin_manager: plugin_manager::State,
    /// The script of the command line.
    pub start: start::State,
    /// Runs without a window (`--headless`).
    pub headless: bool,
}

impl ScriptHost {
    pub fn new(ctx: &egui::Context) -> Self {
        let permissions = permissions::State::new(ctx);
        let ctx = ctx.clone();
        let config = ScriptConfig {
            modules: modules(),
            wake: Arc::new(move || ctx.request_repaint()),
            ..Default::default()
        };
        let (runtime, host) = ScriptRuntime::new(config);
        Self {
            runtime,
            host,
            scripts: Vec::new(),
            output: VecDeque::new(),
            camera: Default::default(),
            frame: Default::default(),
            io: Default::default(),
            app: Default::default(),
            hooks: Default::default(),
            net: Default::default(),
            ui: Default::default(),
            ui_ext: Default::default(),
            layouts: Default::default(),
            stock: Default::default(),
            stock_slots: Default::default(),
            console: Default::default(),
            editor: Default::default(),
            permissions,
            plugins: Default::default(),
            plugin_dialogs: Default::default(),
            plugin_create: Default::default(),
            plugin_manager: Default::default(),
            start: Default::default(),
            headless: false,
        }
    }

    /// Starts a script; its handle is kept in [`scripts`](Self::scripts).
    pub fn spawn(
        &mut self,
        source: impl Into<String>,
        origin: Origin,
        gate: Arc<dyn PermissionGate>,
        options: SpawnOptions,
    ) -> ScriptId {
        let handle = self.runtime.spawn_with(source, origin, gate, options);
        let id = handle.info().id;
        self.scripts.push(handle);
        id
    }

    /// The gate for a script of this origin; plugins also need their manifest.
    pub fn gate_for(
        &self,
        origin: &Origin,
        manifest: Option<&rx_plugin::Manifest>,
    ) -> Arc<dyn PermissionGate> {
        Arc::new(self.permissions.gate_for(origin, manifest))
    }

    pub fn script(&self, id: ScriptId) -> Option<&ScriptHandle> {
        self.scripts.iter().find(|s| s.info().id == id)
    }

    pub fn state(&self, id: ScriptId) -> Option<ScriptState> {
        self.script(id).map(ScriptHandle::state)
    }

    /// Stops a script (its handle stays for its final state).
    pub fn stop(&self, id: ScriptId) {
        if let Some(s) = self.script(id) {
            s.stop();
        }
    }

    /// Forgets scripts that are no longer running.
    pub fn remove_finished(&mut self) {
        self.scripts.retain(|s| s.state() == ScriptState::Running);
    }

    /// The API reference of every namespace (for docs, the console's help and the agent tools).
    pub fn registry(&self) -> Result<rx_script::Registry, rx_script::ScriptError> {
        self.runtime.registry()
    }

    fn drain_output(&mut self) -> Vec<ScriptOutput> {
        let new: Vec<ScriptOutput> = self.host.output.try_iter().collect();
        for line in &new {
            self.output.push_back(line.clone());
        }
        while self.output.len() > OUTPUT_LINES {
            self.output.pop_front();
        }
        new
    }
}

impl ExplorerApp {
    /// Once per frame, before actions run: answers script requests, forwards events, collects output.
    pub(crate) fn poll_scripts(&mut self, ctx: &egui::Context) {
        let requests: Vec<HostRequest> = self.scripting.host.requests.try_iter().collect();
        for req in requests {
            self.handle_script_request(ctx, req);
        }
        host_camera::tick(self, ctx);
        host_frame::tick(self, ctx);
        host_io::tick(self, ctx);
        host_app::tick(self, ctx);
        hooks::tick(self, ctx);
        host_net::tick(self, ctx);
        script_ui::tick(self, ctx);
        ui_ext::tick(self, ctx);
        stock::tick(self);
        permissions::show_prompts(self, ctx);
        plugins::tick(self);
        plugin_dialogs::show(self, ctx);
        plugin_create::show(self, ctx);
        start::tick(self);
        for line in self.scripting.drain_output() {
            if self.scripting.headless {
                headless::print(&line);
            } else if line.stream == OutputStream::Error {
                let name = self
                    .scripting
                    .script(line.script)
                    .map(|s| s.info().name.clone())
                    .unwrap_or_else(|| line.script.to_string());
                self.log_line(format!("Script {name}: {}", line.text.trim_end()));
            }
        }
    }

    /// Routes a request to the file of its namespace.
    fn handle_script_request(&mut self, ctx: &egui::Context, req: HostRequest) {
        let gui_only_app_op =
            req.ns == "app" && matches!(req.op.as_str(), "screenshot" | "show" | "fullscreen");
        if self.scripting.headless && (GUI_ONLY.contains(&req.ns.as_str()) || gui_only_app_op) {
            let what = format!("rx.{}.{}", req.ns, req.op);
            req.reply
                .fail(format!("{what} is not available in headless mode"));
            return;
        }
        match req.ns.as_str() {
            "camera" => host_camera::handle(self, ctx, req),
            "frame" => host_frame::handle(self, ctx, req),
            "io" => host_io::handle(self, ctx, req),
            "app" | "view" | "image" => host_app::handle(self, ctx, req),
            "hooks" => hooks::handle(self, ctx, req),
            "http" | "json" => host_net::handle(self, ctx, req),
            "ui" => script_ui::handle(self, ctx, req),
            "console" => console::handle(self, ctx, req),
            _ => req.unsupported(),
        }
    }
}
