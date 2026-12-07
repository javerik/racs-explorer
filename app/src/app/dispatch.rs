//! Runs [`AppAction`]s: the one place where menus, toolbars, shortcuts, context menus and other
//! threads end up. The conditions the GUI shows by disabling a button are checked here again.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rx_camera::feature_model::{Value, ValueKind};
use rx_camera::worker::{Cmd, FileOp, OpenTarget};
use serde_json::{json, Value as Json};

use super::{line_up, ClosedView, Drawer, ExplorerApp, GendcPrompt};
use crate::actions::{
    value_from_json, ActionRequest, ActionResult, ActionSender, AppAction, AppHook, HelpPage, Panel,
};
use crate::file_ops::dir_of;
use crate::prefs::Prefs;
use crate::shapes::Shape;
use crate::views::ViewKind;
use crate::wizard::{available, Wizard, WizardKind};
use crate::{camera_files, file_ops, gendc_ops};

const DONE: ActionResult = Ok(Json::Null);
const NO_IMAGE: &str = "no image shown";

/// `path`, else the one the user picks; true if it was picked in a dialog.
fn path_or(
    path: Option<PathBuf>,
    ask: impl FnOnce() -> Option<PathBuf>,
) -> Result<(PathBuf, bool), String> {
    match path {
        Some(p) => Ok((p, false)),
        None => Ok((ask().ok_or("cancelled")?, true)),
    }
}

impl ExplorerApp {
    /// Runs a user action now. Errors the user has to see are shown here; callers in the GUI can
    /// ignore the result.
    pub fn dispatch(&mut self, ctx: &egui::Context, action: AppAction) -> ActionResult {
        let Some(action) = crate::scripting::hooks::ask_scripts(self, ctx, action) else {
            return Ok(json!({ "parked": true }));
        };
        let name = action.name();
        let dragging = matches!(action, AppAction::MoveShape { dragging: true, .. });
        let result = self.run(ctx, action);
        match &result {
            Ok(_) if !dragging => self.emit(AppHook::ActionExecuted { name: name.into() }),
            Ok(_) => {}
            Err(e) => log::debug!("{name}: {e}"),
        }
        result
    }

    /// Runs `action` at the start of the next frame.
    #[allow(dead_code)] // scripting host (#1)
    pub fn enqueue(&mut self, action: AppAction) {
        self.pending_actions.push_back(ActionRequest {
            action,
            reply: None,
        });
        self.action_sender.wake();
    }

    /// Handle for other threads.
    #[allow(dead_code)] // scripting host (#1)
    pub fn action_sender(&self) -> ActionSender {
        self.action_sender.clone()
    }

    /// Runs what was queued before this frame; anything queued meanwhile waits for the next one.
    pub(super) fn run_pending(&mut self, ctx: &egui::Context) {
        self.pending_actions.extend(self.action_requests.try_iter());
        for r in std::mem::take(&mut self.pending_actions) {
            let result = self.dispatch(ctx, r.action);
            // The next action works on the image this one opened.
            self.refresh_image(ctx, true);
            match (r.reply, result) {
                // The caller may have stopped waiting.
                (Some(tx), result) => drop(tx.send(result)),
                (None, Err(e)) => log::warn!("queued action: {e}"),
                _ => {}
            }
        }
    }

    pub fn emit(&mut self, hook: AppHook) {
        self.hooks.emit(hook);
    }

    fn run(&mut self, ctx: &egui::Context, action: AppAction) -> ActionResult {
        match action {
            AppAction::Discover { include_loopback } => {
                if let Some(on) = include_loopback {
                    self.cameras.include_loopback = on;
                }
                self.discover();
                DONE
            }
            AppAction::Connect { device } => {
                let target = self.find_camera(&device)?;
                self.connect(target)
            }
            AppAction::ConnectFake => self.connect(OpenTarget::Fake),
            AppAction::Disconnect => {
                self.idle_camera()?;
                self.send(Cmd::Close)
            }
            AppAction::StartLive => self.start_live(),
            AppAction::StopLive => {
                if self.state.live {
                    self.state.worker.send(Cmd::StopLive);
                }
                DONE
            }
            AppAction::Snapshot => {
                let (packet_size, timeout) = self.acquisition()?;
                self.send(Cmd::Snapshot {
                    packet_size,
                    timeout,
                })
            }
            AppAction::SetAoi {
                x,
                y,
                width,
                height,
            } => {
                self.aoi_camera()?;
                self.send(Cmd::SetAoi(Some(rx_camera::aoi::AoiRequest {
                    x,
                    y,
                    width,
                    height,
                })))
            }
            AppAction::ResetAoi => {
                self.aoi_camera()?;
                self.send(Cmd::SetAoi(None))
            }
            AppAction::WriteFeature { name, value } => {
                let s = self.state.session.as_ref().ok_or("no camera open")?;
                let kind = s.meta.get(&name).map(|m| ValueKind::of(&m.kind));
                let value = value_from_json(kind.unwrap_or(ValueKind::Other), &value)?;
                self.send(Cmd::Write { name, value })
            }
            AppAction::ExecuteFeature { name } => {
                self.state.session.as_ref().ok_or("no camera open")?;
                let value = Value::Command;
                self.send(Cmd::Write { name, value })
            }

            AppAction::OpenImage { path } => {
                let result = self.open_image(path);
                self.settle_image(ctx, &result);
                result
            }
            AppAction::OpenGendc {
                path,
                upload_config,
            } => {
                let result = self.open_gendc(path, upload_config);
                self.settle_image(ctx, &result);
                result
            }
            AppAction::SaveTiff { path } => self.save_tiff(path),
            AppAction::SaveGendc { path, embed_config } => self.save_gendc(path, embed_config),
            AppAction::ExportImage { path } => self.export_image(path),
            AppAction::ExportProfile { view, format, path } => {
                let v = self.state.views.map.get_mut(&view).ok_or("no such view")?;
                let path = v.export(format, path)?.ok_or("cancelled")?;
                self.emit(AppHook::FileSaved { path: path.clone() });
                Ok(json!(path.to_string_lossy()))
            }
            AppAction::SaveConfig { path } => {
                self.idle_camera()?;
                let folder = &mut self.state.prefs.folders.cfg;
                let (path, asked) = path_or(path, || camera_files::pick_save_config(folder))?;
                if asked {
                    *folder = dir_of(&path);
                }
                self.send(Cmd::SaveConfig { path })
            }
            AppAction::LoadConfig { path } => {
                self.idle_camera()?;
                let folder = &mut self.state.prefs.folders.cfg;
                let (path, asked) = path_or(path, || camera_files::pick_load_config(folder))?;
                if asked {
                    *folder = dir_of(&path);
                }
                self.send(Cmd::LoadConfig { path })
            }
            AppAction::FileDownload { entry, path } => self.transfer(FileOp::Download, entry, path),
            AppAction::FileUpload { entry, path } => self.transfer(FileOp::Upload, entry, path),

            AppAction::CreateView { kind, shape } => Ok(json!(self.open_view(ctx, kind, shape))),
            AppAction::CloseView { view } => self.close_view(view),
            AppAction::UndoCloseView => self.undo_close(ctx),
            AppAction::AttachShape { view, shape } => {
                if !self.state.views.attach(view, shape) {
                    return Err("no such view".into());
                }
                self.workspace.highlight(ctx, view);
                self.shapes_changed(view, false);
                DONE
            }
            AppAction::MoveShape {
                view,
                index,
                shape,
                dragging,
            } => {
                if !self.state.views.move_shape(view, index, shape) {
                    return Err("no such view or shape".into());
                }
                self.shapes_changed(view, dragging);
                DONE
            }
            AppAction::RemoveLine { shape } => {
                for view in self.state.views.remove_line(shape) {
                    self.shapes_changed(view, false);
                }
                DONE
            }
            AppAction::SetSide { side } => {
                self.workspace.set_side(side);
                DONE
            }
            AppAction::ResetLayout => {
                self.workspace.plots = line_up(&self.state.views);
                self.features_open = true;
                DONE
            }

            AppAction::SetTool { tool } => {
                self.state.image.tool = tool;
                DONE
            }
            AppAction::SetSelection { shape } => {
                self.state.image.selection = shape;
                DONE
            }
            AppAction::SelectPart { index } => {
                if index >= self.state.image.part_count() {
                    return Err("no such part".into());
                }
                self.state.image.select_part(index);
                self.settle_image(ctx, &DONE);
                DONE
            }
            AppAction::SetPalette { name } => {
                self.state.image.set_palette(&name)?;
                DONE
            }
            AppAction::LoadPalette { path } => {
                let (path, _) = path_or(path, crate::image_view::pick_palette)?;
                if let Err(e) = self.state.image.load_palette(&path) {
                    log::warn!("{e}");
                    return Err(e);
                }
                self.emit(AppHook::FileOpened { path });
                DONE
            }
            AppAction::SetScale { mode } => {
                self.state.image.set_scale(mode);
                DONE
            }
            AppAction::SetZoom { zoom } => {
                if !zoom.is_finite() {
                    return Err("the zoom must be a number".into());
                }
                self.state.image.set_zoom(zoom);
                DONE
            }
            AppAction::SetRange { mode, window } => {
                self.state.image.set_range(mode, window);
                DONE
            }
            AppAction::SetIgnoreZeros { on } => {
                self.state.image.set_ignore_zeros(on);
                DONE
            }

            AppAction::OpenWizard { wizard } => self.open_wizard(wizard),
            AppAction::ShowPanel { panel, show } => {
                self.show_panel(panel, show);
                DONE
            }
            AppAction::OpenEditor => {
                self.scripting.editor.open = true;
                DONE
            }
            AppAction::ShowPluginManager => {
                self.show_plugin(None);
                DONE
            }
            AppAction::ShowPreferences => {
                self.open_settings(crate::settings::Page::Camera);
                DONE
            }
            AppAction::SetPreferences { values } => {
                let mut all = serde_json::to_value(&self.state.prefs).map_err(|e| e.to_string())?;
                for (k, v) in values {
                    *all.get_mut(&k).ok_or(format!("no preference '{k}'"))? = v;
                }
                let new: Prefs = serde_json::from_value(all).map_err(|e| e.to_string())?;
                let old = std::mem::take(&mut self.state.prefs);
                self.state.prefs = Prefs {
                    // Scripts run this action too and must not unlock themselves. Both may also
                    // have changed while the settings were open.
                    scripting_allow_unsigned: old.scripting_allow_unsigned,
                    console_history: old.console_history,
                    // Nor may they point a provider (and its stored API key) at another URL or
                    // switch on the MCP server; the settings set these themselves.
                    ai: old.ai,
                    // Nor may they load native code.
                    token_decoder_library: old.token_decoder_library,
                    ..new
                };
                DONE
            }
            AppAction::SetTheme { theme } => {
                crate::theme::apply(ctx, theme);
                self.theme = theme;
                DONE
            }
            AppAction::ShowHelp { page } => self.show_help(ctx, page),
            AppAction::Exit => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                DONE
            }
        }
    }

    fn send(&self, cmd: Cmd) -> ActionResult {
        self.state.worker.send(cmd);
        DONE
    }

    /// A failed file action. The user who picked the file sees a dialog, a script gets the error.
    fn failed(&mut self, asked: bool, msg: String) -> ActionResult {
        if asked {
            self.fail(msg.clone());
        } else {
            self.state.log(&msg);
        }
        Err(msg)
    }

    // --- Device ---

    fn idle_camera(&self) -> Result<(), String> {
        if self.state.session.is_none() {
            return Err("no camera open".into());
        }
        if self.state.live {
            return Err("stop the live image first".into());
        }
        Ok(())
    }

    /// Set / Reset AOI available (Areascan, not grabbing).
    pub(super) fn aoi_camera(&self) -> Result<(), String> {
        self.idle_camera()?;
        let scan = self.state.features.states.get("DeviceScanType");
        match scan.map(|s| &s.value) {
            Some(Value::Enum(v)) if v == "Areascan" => Ok(()),
            _ => Err("the camera is not in Areascan mode".into()),
        }
    }

    pub(super) fn discover(&mut self) {
        self.cameras.searching = true;
        self.state.found.1 = true;
        self.state.worker.send(Cmd::Discover {
            include_loopback: self.cameras.include_loopback,
            timeout: Duration::from_millis(self.state.prefs.discovery_timeout_ms),
        });
    }

    /// A discovered camera, or any IP address.
    fn find_camera(&self, key: &str) -> Result<OpenTarget, String> {
        let found = self
            .cameras
            .results
            .iter()
            .filter_map(|r| r.result.as_ref().ok())
            .flatten()
            .find(|d| rx_camera::discovery::matches(d, key));
        if let Some(d) = found {
            return Ok(OpenTarget::Device(d.clone()));
        }
        let ip: std::net::Ipv4Addr = key
            .trim()
            .parse()
            .map_err(|_| format!("camera '{key}' not found"))?;
        let port = rx_camera::force_ip::GVCP_PORT;
        Ok(OpenTarget::Addr(std::net::SocketAddrV4::new(ip, port)))
    }

    pub(super) fn connect(&mut self, target: OpenTarget) -> ActionResult {
        if self.state.live {
            return Err("stop the live image first".into());
        }
        self.cameras.connecting = Some(match &target {
            OpenTarget::Device(d) => d.id.clone(),
            OpenTarget::Addr(a) => a.ip().to_string(),
            OpenTarget::Fake => "fake".into(),
        });
        self.send(Cmd::Open(target))
    }

    /// Packet size and timeout, if acquisition may start now.
    fn acquisition(&self) -> Result<(Option<u16>, Duration), String> {
        self.idle_camera()?;
        // No acquisition while a wizard changes the camera settings.
        if self.wizard.is_some() {
            return Err("a wizard is open".into());
        }
        let p = &self.state.prefs;
        let packet_size = p.override_packet_size.then_some(p.gev_packet_size);
        Ok((packet_size, Duration::from_millis(p.timeout_ms)))
    }

    pub(super) fn start_live(&mut self) -> ActionResult {
        let (packet_size, timeout) = self.acquisition()?;
        self.send(Cmd::StartLive {
            packet_size,
            timeout,
        })
    }

    /// GenICam file transfer; asks for the FileSelector entry and the local file if missing.
    fn transfer(
        &mut self,
        op: FileOp,
        entry: Option<String>,
        path: Option<PathBuf>,
    ) -> ActionResult {
        self.idle_camera()?;
        if !self.file_access.supported {
            return Err("the camera has no file access".into());
        }
        let Some(entry) = entry else {
            if path.is_some() {
                return Err("a path needs an entry".into());
            }
            self.fa_dialog = Some(camera_files::FileAccessDialog::new(
                op,
                &self.file_access,
                &self.fa_last,
            ));
            return DONE;
        };
        if !self.file_access.entries.contains(&entry) {
            return Err(format!("the camera has no file '{entry}'"));
        }
        let folder = &mut self.state.prefs.folders.cfg;
        let (path, asked) = path_or(path, || camera_files::pick_file(op, &entry, folder))?;
        if asked {
            *folder = dir_of(&path);
        }
        let name = entry;
        self.send(match op {
            FileOp::Download => Cmd::FileDownload { name, path },
            FileOp::Upload => Cmd::FileUpload { name, path },
        })
    }

    // --- Files ---

    /// Shows `frame` until the camera delivers a newer one.
    fn show_file(&mut self, path: &Path, frame: rx_camera::acquisition::Frame, id: u64) {
        let cam_seq = self.state.worker.frames().seq();
        self.state.file_frame = Some((Arc::new(frame), cam_seq, u64::MAX - id));
        self.emit(AppHook::FileOpened { path: path.into() });
    }

    /// Shows a frame a script holds (`rx.io.show`) until the camera delivers a newer one.
    /// After an action that changed the image: wait for the render thread, so whatever runs next
    /// (scripts, the AI bridge, queued actions) sees the new image in `state.shown` / `current`.
    fn settle_image(&mut self, ctx: &egui::Context, result: &ActionResult) {
        if result.is_ok() {
            self.refresh_image(ctx, true);
        }
    }

    pub(crate) fn show_frame(&mut self, frame: Arc<rx_camera::acquisition::Frame>) {
        let id = self.next_file_id();
        let cam_seq = self.state.worker.frames().seq();
        self.state.file_frame = Some((frame, cam_seq, u64::MAX - id));
    }

    fn next_file_id(&mut self) -> u64 {
        self.state.file_loads += 1;
        self.state.file_loads
    }

    fn not_live(&self) -> Result<(), String> {
        if self.state.live {
            return Err("stop the live image first".into());
        }
        Ok(())
    }

    fn open_image(&mut self, path: Option<PathBuf>) -> ActionResult {
        self.not_live()?;
        let folder = &self.state.prefs.folders.tiff;
        let (path, asked) = path_or(path, || file_ops::pick_open_tiff(folder))?;
        let id = self.next_file_id();
        match file_ops::load_tiff(&path, id) {
            Ok(frame) => {
                if asked {
                    self.state.prefs.folders.tiff = dir_of(&path);
                }
                self.state.log(format!("Opened {}", path.display()));
                self.show_file(&path, frame, id);
                DONE
            }
            Err(e) => self.failed(asked, format!("Open graphics file: {e}")),
        }
    }

    fn open_gendc(&mut self, path: Option<PathBuf>, upload: Option<bool>) -> ActionResult {
        self.not_live()?;
        let folder = &self.state.prefs.folders.gendc;
        let (path, asked) = path_or(path, || gendc_ops::pick_open(folder))?;
        if asked {
            self.state.prefs.folders.gendc = dir_of(&path);
        }
        let id = self.next_file_id();
        let o = match gendc_ops::open(&path, id) {
            Ok(o) => o,
            Err(e) => return self.failed(asked, format!("Open GenDC container: {e}")),
        };
        self.state.log(format!(
            "Opened {} ({} image parts)",
            path.display(),
            o.frame.layout.parts.len()
        ));
        for s in &o.skipped {
            self.state.log(format!("GenDC: skipped {s}"));
        }
        if o.has_calibration {
            self.state
                .log("GenDC: embedded calibration not applied (metric support is M7)");
        }
        self.show_file(&path, o.frame, id);
        match (o.userset, upload) {
            (Some(json), Some(true)) => {
                if !self.userset_access() {
                    return Err("the camera takes no configuration now".into());
                }
                self.upload_userset(&json)
            }
            (Some(json), None) if asked && self.userset_access() => {
                self.gendc_prompt = Some(GendcPrompt::Upload(json));
                DONE
            }
            (Some(_), _) => {
                self.state
                    .log("GenDC: contains a camera configuration (UserSetCurrent)");
                DONE
            }
            (None, Some(true)) => Err("the container has no camera configuration".into()),
            (None, _) => DONE,
        }
    }

    pub(super) fn upload_userset(&mut self, json: &[u8]) -> ActionResult {
        let tmp = Self::userset_tmp();
        match std::fs::write(&tmp, json) {
            Ok(()) => self.send(Cmd::FileUpload {
                name: "UserSetCurrent".into(),
                path: tmp,
            }),
            Err(e) => self.failed(true, format!("{}: {e}", tmp.display())),
        }
    }

    fn save_gendc(&mut self, path: Option<PathBuf>, embed: Option<bool>) -> ActionResult {
        let frame = self.state.shown.clone().ok_or(NO_IMAGE)?;
        if embed == Some(true) && !self.userset_access() {
            return Err("the camera configuration is not available now".into());
        }
        let folder = &self.state.prefs.folders.gendc;
        let (path, asked) = path_or(path, || gendc_ops::pick_save(folder))?;
        if asked {
            self.state.prefs.folders.gendc = dir_of(&path);
        }
        match embed {
            Some(true) => self.embed_userset(path, frame),
            None if asked && self.userset_access() => {
                self.gendc_prompt = Some(GendcPrompt::Embed(path, frame));
            }
            _ => self.write_gendc(&path, &frame, None, asked)?,
        }
        DONE
    }

    /// Saves the container once UserSetCurrent is downloaded (`Event::FileDone`).
    pub(super) fn embed_userset(
        &mut self,
        path: PathBuf,
        frame: Arc<rx_camera::acquisition::Frame>,
    ) {
        let tmp = Self::userset_tmp();
        self.gendc_pending = Some((path, frame, tmp.clone()));
        self.state.worker.send(Cmd::FileDownload {
            name: "UserSetCurrent".into(),
            path: tmp,
        });
    }

    pub(super) fn write_gendc(
        &mut self,
        path: &Path,
        frame: &rx_camera::acquisition::Frame,
        userset: Option<&[u8]>,
        asked: bool,
    ) -> Result<(), String> {
        if let Err(e) = gendc_ops::save(path, frame, userset) {
            return self
                .failed(asked, format!("Save GenDC container: {e}"))
                .map(drop);
        }
        self.state.log(format!(
            "Saved {}{}",
            path.display(),
            if userset.is_some() {
                " (with UserSetCurrent)"
            } else {
                ""
            }
        ));
        self.emit(AppHook::FileSaved { path: path.into() });
        Ok(())
    }

    fn save_tiff(&mut self, path: Option<PathBuf>) -> ActionResult {
        let frame = self.state.shown.clone().ok_or(NO_IMAGE)?;
        let folder = &self.state.prefs.folders.tiff;
        let (path, asked) = path_or(path, || file_ops::pick_save_tiff(folder))?;
        let paths = match file_ops::save_tiff(&path, &frame) {
            Ok(p) => p,
            Err(e) => return self.failed(asked, format!("Save TIFF: {e}")),
        };
        if let (true, Some(p)) = (asked, paths.first()) {
            self.state.prefs.folders.tiff = dir_of(p);
        }
        let names: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
        let result = json!(names);
        for path in paths {
            self.state.log(format!("Saved {}", path.display()));
            self.emit(AppHook::FileSaved { path });
        }
        Ok(result)
    }

    fn export_image(&mut self, path: Option<PathBuf>) -> ActionResult {
        let frame = self.state.shown.clone().ok_or(NO_IMAGE)?;
        let folder = &self.state.prefs.folders.export;
        let (path, asked) = path_or(path, || file_ops::pick_export(folder))?;
        let active = self.state.image.current.clone();
        match file_ops::export_image(&path, &frame, active.as_deref()) {
            Ok(what) => {
                if asked {
                    self.state.prefs.folders.export = dir_of(&path);
                }
                self.state
                    .log(format!("Exported {} ({what})", path.display()));
                self.emit(AppHook::FileSaved { path });
                DONE
            }
            Err(e) => self.failed(asked, format!("Export image: {e}")),
        }
    }

    // --- Analysis views ---

    /// New analysis view from `shape`, or from the image view's selection / defaults.
    fn open_view(&mut self, ctx: &egui::Context, kind: ViewKind, shape: Option<Shape>) -> u32 {
        let id = self.next_view_id;
        self.next_view_id += 1;
        let img = &mut self.state.image;
        let shape = shape.or_else(|| img.selection.take()).or_else(|| {
            img.current.as_ref().map(|d| match kind {
                ViewKind::LinePlot => Shape::middle_line(d.width, d.height),
                _ => Shape::full_rect(d.width, d.height),
            })
        });
        self.state.views.create(id, kind, shape);
        self.workspace.open(ctx, id);
        self.emit(AppHook::ViewCreated { view: id, kind });
        id
    }

    /// Takes a view out and offers Undo.
    fn close_view(&mut self, id: u32) -> ActionResult {
        let view = self.state.views.remove(id).ok_or("no such view")?;
        let before = self.workspace.plots.clone();
        self.workspace.plots.remove(id);
        self.closed = Some(ClosedView {
            view,
            before,
            after: self.workspace.plots.clone(),
            at: std::time::Instant::now(),
        });
        self.emit(AppHook::ViewClosed { view: id });
        DONE
    }

    fn undo_close(&mut self, ctx: &egui::Context) -> ActionResult {
        let c = self.closed.take().ok_or("no view closed lately")?;
        let (id, kind) = (c.view.id, c.view.kind());
        self.state.views.map.insert(id, c.view);
        if self.workspace.plots == c.after {
            self.workspace.plots = c.before;
            self.workspace.highlight(ctx, id);
        } else {
            self.workspace.open(ctx, id);
        }
        self.emit(AppHook::ViewCreated { view: id, kind });
        Ok(json!(id))
    }

    fn shapes_changed(&mut self, view: u32, dragging: bool) {
        if !self.hooks.active() {
            return;
        }
        if let Some(v) = self.state.views.map.get(&view) {
            let shapes = v.shapes.clone();
            self.emit(AppHook::ShapeChanged {
                view,
                shapes,
                dragging,
            });
        }
    }

    // --- Window ---

    fn open_wizard(&mut self, kind: WizardKind) -> ActionResult {
        self.idle_camera()?;
        if self.wizard.is_some() {
            return Err("a wizard is open".into());
        }
        let meta = self.state.session.as_ref().map(|s| s.meta.clone());
        let meta = meta
            .filter(|m| available(m, kind))
            .ok_or_else(|| format!("the camera has no {}", kind.title()))?;
        self.last_write_error = None;
        self.wizard = Some(Wizard::new(kind, meta));
        DONE
    }

    fn show_panel(&mut self, panel: Panel, show: bool) {
        let section = match panel {
            Panel::Cameras => {
                self.sidebar = show;
                return;
            }
            Panel::Features => {
                self.features_open = show;
                return;
            }
            Panel::Console => {
                self.scripting.console.open = show;
                return;
            }
            Panel::Chat => {
                self.chat.open = show;
                return;
            }
            Panel::Info => Drawer::Info,
            Panel::Log => Drawer::Log,
        };
        if show {
            self.drawer = Some(section);
        } else if self.drawer == Some(section) {
            self.drawer = None;
        }
    }

    fn show_help(&mut self, ctx: &egui::Context, page: HelpPage) -> ActionResult {
        match page {
            HelpPage::Network => self.help = Some(crate::help::HelpDialog::Network),
            HelpPage::About => self.help = Some(crate::help::HelpDialog::About),
            HelpPage::Manual => {
                ctx.open_url(egui::OpenUrl::new_tab(crate::help::document("README.md")));
            }
            HelpPage::Scripting => {
                let guide = crate::help::document("docs/scripting/guide.md");
                ctx.open_url(egui::OpenUrl::new_tab(guide));
            }
        }
        DONE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use crate::shapes::ShapeKind;
    use clap::Parser;
    use std::sync::mpsc::Receiver;
    use std::time::Instant;

    /// The whole app without a window.
    struct Rig {
        ctx: egui::Context,
        app: ExplorerApp,
        hooks: Receiver<AppHook>,
        seen: Vec<AppHook>,
    }

    impl Rig {
        fn new() -> Self {
            let ctx = egui::Context::default();
            let cc = eframe::CreationContext::_new_kittest(ctx.clone());
            // Without `startup`: no discovery on the network.
            let mut app = ExplorerApp::build(&cc, Cli::parse_from(["test"]));
            let hooks = app.hooks.subscribe();
            let mut rig = Self {
                ctx,
                app,
                hooks,
                seen: Vec::new(),
            };
            rig.frame(vec![]);
            rig
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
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
        }

        fn run(&mut self, a: AppAction) -> ActionResult {
            let r = self.app.dispatch(&self.ctx, a);
            self.seen.extend(self.hooks.try_iter());
            r
        }

        /// Draws frames until `hook` was seen.
        fn wait(&mut self, hook: &str) {
            let t = Instant::now();
            while !self.seen.iter().any(|h| h.name() == hook) {
                assert!(t.elapsed() < Duration::from_secs(20), "no {hook}");
                std::thread::sleep(Duration::from_millis(10));
                self.frame(vec![]);
            }
        }
    }

    fn tiff(name: &str, value: u8) -> PathBuf {
        let path = std::env::temp_dir().join(format!("rx-{}-{name}.tif", std::process::id()));
        let image = rx_io::Image8 {
            width: 4,
            height: 3,
            data: &[value; 12],
        };
        rx_io::tiff_io::save_tiff8(&path, image).unwrap();
        path
    }

    #[test]
    fn enqueued_actions_run_in_the_next_frame() {
        let mut r = Rig::new();
        assert!(r.app.sidebar);
        r.app.enqueue(AppAction::ShowPanel {
            panel: Panel::Cameras,
            show: false,
        });
        assert!(r.app.sidebar);
        r.frame(vec![]);
        assert!(!r.app.sidebar);
        let name = "show_panel".to_string();
        assert!(r.seen.contains(&AppHook::ActionExecuted { name }));
    }

    #[test]
    fn other_threads_get_results() {
        let mut r = Rig::new();
        let sender = r.app.action_sender();
        let (ok, err) = std::thread::spawn(move || {
            let view = AppAction::CreateView {
                kind: ViewKind::Statistics,
                shape: None,
            };
            (sender.call(view), sender.call(AppAction::StartLive))
        })
        .join()
        .unwrap();
        r.frame(vec![]);
        let id = ok.try_recv().unwrap().unwrap();
        assert!(r
            .app
            .state
            .views
            .map
            .contains_key(&(id.as_u64().unwrap() as u32)));
        assert_eq!(err.try_recv().unwrap(), Err("no camera open".into()));
    }

    #[test]
    fn queued_file_actions_see_each_other() {
        let mut r = Rig::new();
        let (a, b) = (tiff("a", 7), tiff("b", 9));
        let out = a.with_extension("xyz");
        for path in [&a, &b] {
            let path = Some(path.clone());
            r.app.enqueue(AppAction::OpenImage { path });
        }
        r.app.enqueue(AppAction::ExportImage {
            path: Some(out.clone()),
        });
        let copy = a.with_extension("copy.tif");
        r.app.enqueue(AppAction::SaveTiff {
            path: Some(copy.clone()),
        });
        r.frame(vec![]);
        let img = file_ops::load_tiff(&copy, 1).unwrap();
        assert_eq!(img.data[0], 9);
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.lines().next().unwrap().contains('9'), "{text}");
        assert!(r.seen.contains(&AppHook::FileSaved { path: copy.clone() }));
        for p in [a, b, out, copy] {
            std::fs::remove_file(p).ok();
        }
    }

    #[test]
    fn scripted_errors_open_no_dialog() {
        let mut r = Rig::new();
        let path = Some(PathBuf::from("/nonexistent/x.tif"));
        assert!(r.run(AppAction::OpenImage { path }).is_err());
        assert!(r.app.error.is_none());
        assert!(r.run(AppAction::SaveTiff { path: None }).is_err());
        assert!(r.run(AppAction::CloseView { view: 99 }).is_err());
        assert!(!r.seen.iter().any(|h| h.name() == "action_executed"));
    }

    #[test]
    fn views_shapes_and_undo() {
        let mut r = Rig::new();
        let before = r.app.workspace.plots.clone();
        let line = Shape::new(ShapeKind::Line, [0, 0], [5, 0]);
        let moved = Shape::new(ShapeKind::Line, [0, 1], [5, 1]);
        let (view, shape) = (1, line);
        r.run(AppAction::AttachShape { view, shape }).unwrap();
        r.run(AppAction::MoveShape {
            view,
            index: 0,
            shape: moved,
            dragging: true,
        })
        .unwrap();
        assert_eq!(
            r.seen.last(),
            Some(&AppHook::ShapeChanged {
                view,
                shapes: vec![moved],
                dragging: true,
            })
        );
        r.run(AppAction::CloseView { view }).unwrap();
        assert!(r.app.state.views.map.is_empty() && !r.app.workspace.plots.contains(1));
        r.frame(vec![]);
        r.run(AppAction::UndoCloseView).unwrap();
        assert_eq!(r.app.workspace.plots, before);
        assert_eq!(r.app.state.views.map[&1].shapes, [moved]);
    }

    #[test]
    fn preferences_merge() {
        let mut r = Rig::new();
        let set = |k: &str, v: Json| AppAction::SetPreferences {
            values: serde_json::Map::from_iter([(k.to_string(), v)]),
        };
        r.run(set("timeout_ms", json!(1234))).unwrap();
        r.run(set("export_nan", json!(true))).unwrap();
        assert!(r.run(set("timeout", json!(1))).is_err());
        assert!(r.run(set("timeout_ms", json!("soon"))).is_err());
        let p = &r.app.state.prefs;
        assert!(p.timeout_ms == 1234 && p.export_nan);
    }

    #[test]
    fn scripts_cannot_change_ai_settings_or_unlock_themselves() {
        let mut r = Rig::new();
        let before = r.app.state.prefs.ai.clone();
        let mut ai = serde_json::to_value(&before).unwrap();
        ai["enabled"] = json!(true);
        ai["mcp"]["enabled"] = json!(true);
        let values = serde_json::Map::from_iter([
            ("ai".to_string(), ai),
            ("scripting_allow_unsigned".to_string(), json!(true)),
            ("token_decoder_library".to_string(), json!("/tmp/x.so")),
        ]);
        r.run(AppAction::SetPreferences { values }).unwrap();
        assert_eq!(r.app.state.prefs.ai, before);
        assert!(!r.app.state.prefs.scripting_allow_unsigned);
        assert_eq!(r.app.state.prefs.token_decoder_library, "");
    }

    #[test]
    fn shortcut_and_fake_camera() {
        let mut r = Rig::new();
        r.run(AppAction::ConnectFake).unwrap();
        r.wait("device_opened");
        let ctrl_g = egui::Event::Key {
            key: egui::Key::G,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        r.frame(vec![
            egui::Event::PointerMoved(egui::Pos2::ZERO),
            ctrl_g.clone(),
        ]);
        r.wait("stream_started");
        r.wait("frame_shown");
        assert!(r.run(AppAction::Disconnect).is_err(), "not while live");
        r.frame(vec![ctrl_g]);
        r.wait("stream_stopped");
        r.run(AppAction::WriteFeature {
            name: "Width".into(),
            value: json!(256),
        })
        .unwrap();
        r.wait("feature_written");
        let name = "Width".to_string();
        assert!(r
            .seen
            .contains(&AppHook::FeatureWritten { name, error: None }));
        r.run(AppAction::Disconnect).unwrap();
        r.wait("device_closed");
        assert!(r.app.state.session.is_none());
    }
}
