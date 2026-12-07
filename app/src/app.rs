//! Main window: menus, dock area, device lifecycle.

mod dispatch;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use rx_camera::acquisition::Frame;
use rx_camera::feature_model::FeatureState;
use rx_camera::worker::{Cmd, ConfigOp, Event, FileOp, OpenTarget, Session, WorkerHandle};
use rx_data::plot_area::PlotArea;

use crate::actions::{
    value_to_json, ActionRequest, ActionSender, AppAction, AppHook, HelpPage, HookBus, Panel, Theme,
};
use crate::cameras::{CameraAction, CameraPanel, Connected};
use crate::cli::Cli;
use crate::features::{FeaturePanel, FeaturePanelSettings, FeatureRequest};
use crate::icons;
use crate::prefs::Prefs;
use crate::scripting::stock;
use crate::settings::{Page, Settings};
use crate::shell::{HeroAction, Metrics, StreamAction};
use crate::views::{AnalysisView, ViewKind, ViewRecord, Views};
use crate::workspace::{Panes, Workspace};

const PLOTS_KEY: &str = "plot_area";
const FEATURES_OPEN_KEY: &str = "features_open";
const NEXT_ID_KEY: &str = "next_view_id";
const PREFS_KEY: &str = "preferences";
const FEATURES_KEY: &str = "feature_panel";
const VIEWS_KEY: &str = "analysis_views";
const SIDEBAR_KEY: &str = "sidebar_open";
const STOCK_HIDDEN_KEY: &str = "stock_hidden";
const THEME_KEY: &str = "theme";
const LOG_LINES: usize = 2000;

/// Features the Info dock shows (read every `info_refresh_ms`).
const INFO_FEATURES: &[&str] = &[
    "PayloadSize",
    "CameraMode",
    "DeviceScanType",
    "SensorReadoutTime",
    "Width",
    "Height",
    "AoiHeight",
    "OffsetX",
    "OffsetY",
    "AoiOffsetX",
    "AoiOffsetY",
    "NumAois",
];

/// Questions asked around GenDC open/save.
enum GendcPrompt {
    /// Opened container holds a UserSet: upload it?
    Upload(Vec<u8>),
    /// Saving: embed the camera's UserSetCurrent? (target, frame)
    Embed(PathBuf, Arc<Frame>),
}

/// Everything the image and the views render from.
pub struct AppState {
    worker: WorkerHandle,
    pub session: Option<Session>,
    pub features: FeaturePanel,
    pub log: Vec<String>,
    pub prefs: Prefs,
    pub(crate) cli: Cli,
    /// Continuous acquisition running.
    pub live: bool,
    pub image: crate::image_view::ImageView,
    pub views: Views,
    /// Image loaded from a file; shown until the camera delivers a newer frame.
    /// (frame, camera sequence at load time, display key)
    file_frame: Option<(std::sync::Arc<rx_camera::acquisition::Frame>, u64, u64)>,
    file_loads: u64,
    /// Frame currently shown in the image view (camera or file).
    pub shown: Option<std::sync::Arc<rx_camera::acquisition::Frame>>,
    /// Frames shown per second and the screen refresh rate (`rx_data::display`).
    display_rate: rx_data::display::DisplayRate,
    /// Button pressed in the empty-state hero (handled after the workspace).
    hero: Option<HeroAction>,
    /// Requests from the views (handled after the workspace).
    view_actions: Vec<AppAction>,
    /// GevSCPSPacketSize shown in the UI ("8996 B auto", "1500 B fixed").
    packet: Option<String>,
    /// Cameras found by the last discovery / discovery running (for the hero).
    found: (usize, bool),
}

impl AppState {
    pub(crate) fn worker(&self) -> &WorkerHandle {
        &self.worker
    }

    fn log(&mut self, line: impl Into<String>) {
        let line = line.into();
        log::info!("{line}");
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() % 86_400)
            .unwrap_or(0);
        self.log.push(format!(
            "{:02}:{:02}:{:02}  {line}",
            ts / 3600,
            ts / 60 % 60,
            ts % 60
        ));
        if self.log.len() > LOG_LINES {
            self.log.drain(..self.log.len() - LOG_LINES);
        }
    }
}

/// Sections of the Details drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drawer {
    Info,
    Log,
    /// A Details tab contributed by a script (#20).
    Script(i64),
}

/// A view closed a moment ago, for Undo.
struct ClosedView {
    view: AnalysisView,
    /// Layout before and after closing (restored exactly if nothing moved since).
    before: PlotArea,
    after: PlotArea,
    at: std::time::Instant,
}

/// How long Undo is offered after closing a view.
const UNDO_TIME: Duration = Duration::from_secs(8);

pub struct ExplorerApp {
    workspace: Workspace,
    closed: Option<ClosedView>,
    /// Features panel shown.
    features_open: bool,
    next_view_id: u32,
    pub(crate) theme: Theme,
    /// The theme at the last exit; `--theme` does not change it.
    saved_theme: Theme,
    pub(crate) state: AppState,
    cameras: CameraPanel,
    /// Details drawer on the right (Info / Log); None = closed.
    drawer: Option<Drawer>,
    /// Camera sidebar shown.
    sidebar: bool,
    metrics: Metrics,
    pub(crate) settings: Option<Settings>,
    help: Option<crate::help::HelpDialog>,
    /// FileSelector entries of the open device (Event::FileAccessInfo).
    file_access: crate::camera_files::FileAccessState,
    fa_dialog: Option<crate::camera_files::FileAccessDialog>,
    /// Last FileSelector entry used (preselected next time).
    fa_last: String,
    gendc_prompt: Option<GendcPrompt>,
    wizard: Option<crate::wizard::Wizard>,
    /// (feature, error) of the last failed write (wizards check it).
    last_write_error: Option<(String, String)>,
    /// Actions for the start of the next frame (`enqueue`, `action_sender`).
    pending_actions: VecDeque<ActionRequest>,
    action_sender: ActionSender,
    action_requests: Receiver<ActionRequest>,
    pub(crate) hooks: HookBus,
    /// Lua scripts and their host side (ADR 0006).
    pub(crate) scripting: crate::scripting::ScriptHost,
    /// Tool calls of AI agents.
    pub(crate) agent: crate::ai::bridge::State,
    pub(crate) chat: crate::ai::chat::State,
    pub(crate) mcp: crate::ai::mcp::State,
    /// Display key of the last `AppHook::FrameShown`.
    frame_hook: Option<u64>,
    start_hook_sent: bool,
    /// GenDC save waiting for the UserSetCurrent download: (target, frame, temp file).
    gendc_pending: Option<(PathBuf, Arc<Frame>, PathBuf)>,
    /// Demo mode: when live was auto-started (views switch to Auto Update 5 s later).
    demo_started: Option<std::time::Instant>,
    demo_views_done: bool,
    info_refreshed: Option<std::time::Instant>,
    /// Discovery round started for auto-open (CLI positional / saved device), not for the dialog.
    auto_open: Option<String>,
    connection_lost: bool,
    ignore_connection_lost: bool,
    error: Option<String>,
    started: std::time::Instant,
    screenshot_requested: bool,
    screenshot_done: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ExplorerApp {
    /// Adds a line to the log of the Details drawer.
    pub(crate) fn log_line(&mut self, line: impl Into<String>) {
        self.state.log(line);
    }

    /// Started with `--dev`.
    pub(crate) fn developer(&self) -> bool {
        self.state.cli.developer
    }

    /// The user's "Allow unsigned scripts" switch. Turning it off stops what it allowed.
    pub(crate) fn set_allow_unsigned(&mut self, allow: bool) {
        let was = std::mem::replace(&mut self.state.prefs.scripting_allow_unsigned, allow);
        if was && !allow {
            crate::scripting::console::stop(self);
            crate::scripting::editor::stop(self);
            self.stop_untrusted_plugins();
        }
    }

    /// A search for cameras is running.
    pub(crate) fn discovering(&self) -> bool {
        self.cameras.searching
    }

    /// A camera is being opened.
    pub(crate) fn connecting(&self) -> bool {
        self.cameras.connecting.is_some()
    }

    /// Panels a layout stores: Features, Cameras and the Details drawer (Info / Log).
    pub(crate) fn panels_shown(&self) -> (bool, bool, Option<&'static str>) {
        let details = match self.drawer {
            Some(Drawer::Info) => Some("info"),
            Some(Drawer::Log) => Some("log"),
            Some(Drawer::Script(_)) | None => None,
        };
        (self.features_open, self.sidebar, details)
    }

    /// Restores the panels of a saved layout (#20).
    pub(crate) fn set_panels_shown(
        &mut self,
        features: bool,
        cameras: bool,
        details: Option<&str>,
    ) {
        self.features_open = features;
        self.sidebar = cameras;
        self.drawer = match details {
            Some("info") => Some(Drawer::Info),
            Some("log") => Some(Drawer::Log),
            _ => None,
        };
    }

    pub(crate) fn plot_area(&self) -> &PlotArea {
        &self.workspace.plots
    }

    /// Replaces the plot area, keeping views that the layout did not mention.
    pub(crate) fn set_plot_area(&mut self, mut plots: PlotArea) {
        let ids: Vec<u32> = self.state.views.map.keys().copied().collect();
        for id in ids {
            if !plots.contains(id) {
                plots.add(id, rx_data::plot_area::Rect::new(0.0, 0.0, 760.0, 700.0));
            }
        }
        plots.retain(|id| self.state.views.map.contains_key(&id));
        self.workspace.plots = plots;
    }

    pub(crate) fn view_exists(&self, id: u32) -> bool {
        self.state.views.map.contains_key(&id)
    }

    /// Whether the camera of the command line is open (or none was given); `None` while it is being
    /// searched or opened.
    pub(crate) fn startup_camera(&self) -> Option<Result<(), String>> {
        let cli = &self.state.cli;
        if self.state.session.is_some() || (!cli.fake && cli.device.is_none()) {
            Some(Ok(()))
        } else if self.auto_open.is_some() || self.connecting() {
            None
        } else {
            let device = cli.device.as_deref().unwrap_or("fake");
            let error = self.error.clone();
            Some(Err(
                error.unwrap_or_else(|| format!("Camera '{device}' not found"))
            ))
        }
    }

    pub fn new(cc: &eframe::CreationContext<'_>, cli: Cli) -> Self {
        let mut app = Self::build(cc, cli);
        app.startup();
        app
    }

    pub(crate) fn build(cc: &eframe::CreationContext<'_>, cli: Cli) -> Self {
        let next_view_id = load(cc, NEXT_ID_KEY).unwrap_or(2);
        let prefs: Prefs = load(cc, PREFS_KEY).unwrap_or_default();
        let feature_settings: FeaturePanelSettings = load(cc, FEATURES_KEY).unwrap_or_default();
        let stock_hidden: Vec<String> = load(cc, STOCK_HIDDEN_KEY).unwrap_or_default();
        let records = load::<Vec<ViewRecord>>(cc, VIEWS_KEY);
        let first_run = records.is_none();
        let mut views = Views::from_records(records.unwrap_or_default());
        if first_run {
            views.create(1, ViewKind::LinePlot, None);
        }
        // Without a saved layout (first run, older builds) the views line up in order.
        let mut plots = load(cc, PLOTS_KEY).unwrap_or_else(|| line_up(&views));
        plots.retain(|id| views.map.contains_key(&id));
        views.map.retain(|id, _| plots.contains(*id));

        let saved_theme = load(cc, THEME_KEY).unwrap_or_else(|| {
            // Chosen in a build that had only these two.
            match cc.egui_ctx.options(|o| o.theme_preference) {
                egui::ThemePreference::System => Theme::System,
                egui::ThemePreference::Dark => Theme::Dark,
                egui::ThemePreference::Light => Theme::Light,
            }
        });
        let theme = cli.theme.unwrap_or(saved_theme);
        crate::theme::install(&cc.egui_ctx, theme);
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            crate::view3d::install(&cc.egui_ctx, rs);
        }
        let ctx = cc.egui_ctx.clone();
        let worker = WorkerHandle::spawn(move || ctx.request_repaint());
        let mut features = FeaturePanel::default();
        features.settings = feature_settings;
        if let Some(q) = &cli.feature_search {
            features.search = q.clone();
        }
        features.open_at_start = cli.feature_open.clone();
        let features_open = cli.feature_search.is_some()
            || cli.feature_open.is_some()
            || load(cc, FEATURES_OPEN_KEY).unwrap_or(true);

        let (action_sender, action_requests) = ActionSender::new(cc.egui_ctx.clone());

        let mut app = Self {
            workspace: Workspace::new(plots),
            closed: None,
            features_open,
            next_view_id,
            theme,
            saved_theme,
            state: AppState {
                worker,
                session: None,
                features,
                log: Vec::new(),
                prefs,
                cli,
                live: false,
                image: Default::default(),
                views,
                file_frame: None,
                file_loads: 0,
                shown: None,
                display_rate: Default::default(),
                hero: None,
                view_actions: Vec::new(),
                packet: None,
                found: (0, true),
            },
            cameras: CameraPanel::default(),
            drawer: None,
            sidebar: load(cc, SIDEBAR_KEY).unwrap_or(true),
            metrics: Metrics::default(),
            settings: None,
            help: None,
            file_access: Default::default(),
            fa_dialog: None,
            fa_last: String::new(),
            gendc_prompt: None,
            wizard: None,
            last_write_error: None,
            pending_actions: VecDeque::new(),
            action_sender,
            action_requests,
            hooks: HookBus::default(),
            scripting: crate::scripting::ScriptHost::new(&cc.egui_ctx),
            agent: crate::ai::bridge::State::new(&cc.egui_ctx),
            chat: crate::ai::chat::State::new(&cc.egui_ctx),
            mcp: Default::default(),
            frame_hook: None,
            start_hook_sent: false,
            gendc_pending: None,
            demo_started: None,
            demo_views_done: false,
            info_refreshed: None,
            auto_open: None,
            connection_lost: false,
            ignore_connection_lost: false,
            error: None,
            started: std::time::Instant::now(),
            screenshot_requested: false,
            screenshot_done: Default::default(),
        };
        stock::start(&mut app, &stock_hidden);
        app
    }

    /// Startup: discovery always runs for the camera sidebar; the CLI device,
    /// the fake camera or (preference) the last camera are connected without asking.
    fn startup(&mut self) {
        if let Some(dir) = eframe::storage_dir("racs-explorer") {
            let file = dir.join("script-grants.json");
            if let Err(e) = self.scripting.permissions.grants.open(file) {
                self.state.log(format!("Script permissions: {e}"));
            }
        }
        if let Some(dir) = rx_script::user_data_dir() {
            let exe = std::env::current_exe().ok();
            let bundled = exe.and_then(|exe| Some(exe.parent()?.join("plugins")));
            let also = std::mem::take(&mut self.state.cli.plugins);
            self.open_plugins(dir, bundled.as_deref(), &also);
        }
        self.discover();
        if let Some(page) = self.state.cli.open_preferences {
            self.open_settings(page);
        }
        if let Some(id) = self.state.cli.open_plugin_manager.take() {
            self.show_plugin(Some(id));
        }
        if let Some(line) = self.state.cli.console.take() {
            self.scripting.console.open = true;
            if !line.is_empty() {
                if let Err(e) = crate::scripting::console::submit(self, line) {
                    self.state.log(format!("--console: {e}"));
                }
            }
        }
        if let Some(path) = self.state.cli.chat_file.take() {
            self.chat.open = true;
            if let Err(e) = crate::ai::chat::load(&mut self.chat, &path) {
                self.state.log(format!("--chat-file: {e}"));
            }
        }
        if let Some(text) = self.state.cli.chat.take() {
            self.chat.open = true;
            if !text.is_empty() {
                if let Err(e) = crate::ai::chat::send(self, text) {
                    self.state.log(format!("--chat: {e}"));
                }
            }
        }
        if self.state.cli.fake {
            let _ = self.connect(OpenTarget::Fake);
        } else if let Some(dev) = self.state.cli.device.clone() {
            self.auto_open = Some(dev);
        } else if let (true, Some(dev)) = (
            self.state.prefs.auto_connect,
            self.state.prefs.last_device.clone(),
        ) {
            self.auto_open = Some(dev);
        }
    }

    fn camera_action(&mut self, ctx: &egui::Context, a: CameraAction) {
        let _ = self.dispatch(
            ctx,
            match a {
                CameraAction::Discover => AppAction::Discover {
                    include_loopback: None,
                },
                // The MAC is the only key that is unique per interface of a camera.
                CameraAction::Connect(d) => AppAction::Connect {
                    device: d.mac.to_string(),
                },
                CameraAction::ConnectFake => AppAction::ConnectFake,
                CameraAction::Disconnect => AppAction::Disconnect,
            },
        );
    }

    fn handle_events(&mut self) {
        while let Some(ev) = self.state.worker.try_recv() {
            // What a script asked for fails in the script, not in a dialog.
            let keep_error = self
                .scripting
                .camera
                .on_event(&ev)
                .then(|| self.error.clone());
            match ev {
                Event::Nics(nics) => self.cameras.nics = nics,
                Event::Discovered(results) => {
                    let n: usize = results
                        .iter()
                        .filter_map(|r| r.result.as_ref().ok())
                        .map(Vec::len)
                        .sum();
                    self.state.log(format!(
                        "Discovery: {} interface(s), {n} device(s)",
                        results.len()
                    ));
                    self.state.found = (n, false);
                    if let Some(key) = self.auto_open.take() {
                        let found = results
                            .iter()
                            .filter_map(|r| r.result.as_ref().ok())
                            .flatten()
                            .find(|d| rx_camera::discovery::matches(d, &key))
                            .cloned();
                        match found {
                            Some(d) => {
                                let _ = self.connect(OpenTarget::Device(d));
                            }
                            None => {
                                self.state.log(format!("Camera '{key}' not found"));
                                self.sidebar = true;
                            }
                        }
                    }
                    self.cameras.set_results(results);
                }
                Event::Opened(session) => {
                    // The worker closes the camera that was open without a word.
                    if self.state.session.is_some() {
                        self.emit(AppHook::DeviceClosed);
                    }
                    self.state.log(format!(
                        "Opened {} {} (SN {}) at {}{}",
                        session.info.vendor,
                        session.info.model,
                        session.info.serial,
                        session.info.ip,
                        if session.legacy_register_access {
                            ", legacy register access"
                        } else {
                            ""
                        }
                    ));
                    if session.info.key != "fake" {
                        self.state.prefs.last_device = Some(session.info.key.clone());
                    }
                    self.state.features.set_meta(Some(session.meta.clone()));
                    self.state.features.stream_locked = session.stream_locked.clone();
                    self.cameras.connecting = None;
                    // Negotiate GevSCPSPacketSize right away (test packets), unless fixed.
                    self.state.packet = None;
                    if self.state.prefs.override_packet_size {
                        self.state.packet =
                            Some(format!("{} B fixed", self.state.prefs.gev_packet_size));
                    } else if self.state.prefs.auto_packet_size {
                        self.state.packet = Some("negotiating…".into());
                        self.state.worker.send(Cmd::AutoPacketSize);
                    }
                    // Demo mode: grab right away, views follow after 5 s.
                    let demo = self.state.prefs.demo_mode && self.demo_started.is_none();
                    if self.state.cli.start_live || demo {
                        self.state.session = Some(session.clone());
                        let _ = self.start_live();
                    }
                    if demo {
                        self.demo_started = Some(std::time::Instant::now());
                    }
                    let info = session.info.clone();
                    self.state.session = Some(session);
                    self.connection_lost = false;
                    self.emit(AppHook::DeviceOpened {
                        key: info.key,
                        vendor: info.vendor,
                        model: info.model,
                        serial: info.serial,
                        ip: info.ip,
                    });
                }
                Event::PacketSize {
                    size, negotiated, ..
                } => {
                    self.state.packet = Some(if negotiated {
                        format!("{size} B auto")
                    } else {
                        format!("{size} B")
                    });
                }
                Event::OpenFailed(e) => {
                    // The worker closed the camera that was open before it tried.
                    if self.state.session.is_some() {
                        self.camera_closed();
                    }
                    self.cameras.connecting = None;
                    self.state.log(format!("Open failed: {e}"));
                    self.error = Some(format!("Could not open the device:\n{e}"));
                    self.emit(AppHook::DeviceOpenFailed { error: e });
                }
                Event::Closed => self.camera_closed(),
                Event::States(states) => {
                    self.feature_hooks(&states);
                    if let Some(w) = &mut self.wizard {
                        w.note_states(&states);
                    }
                    self.agent.on_states(&states);
                    self.state.features.apply_states(states);
                }
                Event::Written { name, result } => {
                    self.emit(AppHook::FeatureWritten {
                        name: name.clone(),
                        error: result.as_ref().err().cloned(),
                    });
                    if let Some(w) = &mut self.wizard {
                        w.note_written(&name, &result);
                    }
                    if let Err(e) = result {
                        self.state.log(format!("Write {name} failed: {e}"));
                        // An open wizard reports its own write errors on the page.
                        if self.wizard.is_none() {
                            self.error = Some(format!("Writing {name} failed:\n{e}"));
                        }
                        self.last_write_error = Some((name, e));
                    }
                    self.state.features.request_all(true);
                }
                Event::ConnectionLost => {
                    self.state.log("Connection to the device lost");
                    if !self.ignore_connection_lost {
                        self.connection_lost = true;
                    }
                    self.emit(AppHook::DeviceLost);
                }
                Event::AcqStarted => {
                    self.state.live = true;
                    self.state.log("Live image started");
                    self.emit(AppHook::StreamStarted);
                }
                Event::StreamRestarted { feature, reason } => {
                    self.state
                        .log(format!("Stream restarted to apply {feature} ({reason})"));
                    self.emit(AppHook::StreamRestarted { feature, reason });
                }
                Event::AcqStopped => {
                    self.state.live = false;
                    self.state.log("Live image stopped");
                    self.state.features.request_all(true);
                    self.emit(AppHook::StreamStopped);
                }
                Event::SnapshotDone { ok } => {
                    self.state.log(if ok {
                        "Snapshot done"
                    } else {
                        "Snapshot: no frame within the timeout"
                    });
                    self.state.features.request_all(true);
                    self.emit(AppHook::SnapshotDone { ok });
                }
                Event::AcqError(e) => {
                    self.state.live = false;
                    self.state.log(format!("Acquisition error: {e}"));
                    self.error = Some(format!("Acquisition failed:\n{e}"));
                    self.emit(AppHook::StreamFailed { error: e });
                }
                Event::Log(l) => self.state.log(l),
                Event::Device(e) => {
                    let line = e.log_line(self.state.prefs.log_device_event_raw);
                    self.state.log(line);
                }
                Event::FileAccessInfo { supported, entries } => {
                    self.file_access = crate::camera_files::FileAccessState { supported, entries };
                }
                Event::FileDone {
                    op, path, result, ..
                } => {
                    let pending = self.gendc_pending.take_if(|(_, _, tmp)| *tmp == path);
                    match result {
                        Ok(line) => {
                            self.state.log(line);
                            // Not for the temporary file around GenDC containers.
                            if path != Self::userset_tmp() {
                                self.emit(match op {
                                    FileOp::Download => AppHook::FileSaved { path },
                                    FileOp::Upload => AppHook::FileOpened { path },
                                });
                            }
                        }
                        Err(e) => self.fail(format!("File transfer failed:\n{e}")),
                    }
                    if let Some((target, frame, tmp)) = pending {
                        let userset = std::fs::read(&tmp).ok();
                        let _ = std::fs::remove_file(&tmp);
                        let _ = self.write_gendc(&target, &frame, userset.as_deref(), true);
                    }
                }
                Event::ConfigDone {
                    op,
                    path,
                    result,
                    log,
                    ..
                } => {
                    for l in log {
                        self.state.log(l);
                    }
                    match result {
                        Ok(line) => {
                            self.state.log(line);
                            self.emit(match op {
                                ConfigOp::Save => AppHook::FileSaved { path },
                                ConfigOp::Load => AppHook::FileOpened { path },
                            });
                        }
                        Err(e) => self.fail(format!("Camera configuration failed:\n{e}")),
                    }
                }
                Event::FeaturesChanged => self.state.features.rebuild(),
            }
            if let Some(error) = keep_error {
                self.error = error;
            }
        }
    }

    /// The worker has no camera open any more.
    fn camera_closed(&mut self) {
        self.state.live = false;
        self.state.log("Device closed");
        self.state.session = None;
        self.state.packet = None;
        self.state.features.set_meta(None);
        self.file_access = Default::default();
        self.fa_dialog = None;
        self.wizard = None;
        self.emit(AppHook::DeviceClosed);
    }

    /// Sends the newest frame (camera or file) to the image view and takes the image the render
    /// thread finished; returns the display key of the shown image. `settle` waits until the
    /// newest frame is shown (queued actions work on the image the previous one opened).
    pub(crate) fn refresh_image(&mut self, ctx: &egui::Context, settle: bool) -> u64 {
        let slot = self.state.worker.frames().clone();
        let cam_seq = slot.seq();
        if self
            .state
            .file_frame
            .as_ref()
            .is_some_and(|(_, at, _)| *at != cam_seq)
        {
            self.state.file_frame = None;
        }
        let (frame, key) = match &self.state.file_frame {
            Some((f, _, key)) => (Some(f.clone()), *key),
            None => (slot.latest(), cam_seq),
        };
        let prefs = &self.state.prefs;
        // A change decodes the shown frame again (render thread, `crate::render`).
        self.state.image.token = crate::render::TokenPrefs {
            library: prefs.token_decoder_library.clone(),
            options: prefs.token_decoder_options.clone(),
            overlay: prefs.token_decoder_overlay,
        };
        self.state.image.update(ctx, frame, key, settle);
        // Everything else works on the frame whose image is on screen.
        let shown = self.state.image.shown().map(|(f, key)| (f.clone(), key));
        self.state.shown = shown.as_ref().map(|(f, _)| f.clone());
        if self.frame_hook != shown.as_ref().map(|s| s.1) {
            self.frame_hook = shown.as_ref().map(|s| s.1);
            if let Some((f, _)) = &shown {
                self.emit(AppHook::FrameShown {
                    frame_id: f.frame_id,
                });
            }
        }
        shown.map_or(0, |s| s.1)
    }

    /// Reports the values that differ from the last ones read.
    fn feature_hooks(&mut self, states: &[(String, FeatureState)]) {
        if !self.hooks.active() {
            return;
        }
        for (name, new) in states {
            let old = self.state.features.states.get(name);
            if old.is_some_and(|old| old.value != new.value) {
                self.hooks.emit(AppHook::FeatureChanged {
                    name: name.clone(),
                    value: value_to_json(&new.value),
                });
            }
        }
    }

    fn flush_feature_requests(&mut self, ctx: &egui::Context) {
        let every = Duration::from_millis(self.state.prefs.info_refresh_ms.max(1000));
        if let Some(sess) = &self.state.session {
            if self.info_refreshed.is_none_or(|t| t.elapsed() >= every) {
                self.info_refreshed = Some(std::time::Instant::now());
                let names: Vec<String> = INFO_FEATURES
                    .iter()
                    .filter(|n| sess.meta.get(n).is_some())
                    .map(|n| n.to_string())
                    .collect();
                self.state.worker.send(Cmd::Read {
                    names,
                    invalidate: false,
                });
            }
            ctx.request_repaint_after(every);
        } else {
            self.info_refreshed = None;
        }
        if let Some(wait) = self.state.features.poll() {
            ctx.request_repaint_after(wait);
        }
        let mut requests = std::mem::take(&mut self.state.features.requests).into_iter();
        while let Some(r) = requests.next() {
            match r {
                // Reads must not overtake writes that scripts still have to allow.
                FeatureRequest::Read(..) if self.scripting.hooks.is_deciding() => {
                    self.state.features.requests.push(r);
                    self.state.features.requests.extend(requests);
                    return;
                }
                FeatureRequest::Read(names, invalidate) => {
                    self.state.worker.send(Cmd::Read { names, invalidate })
                }
                FeatureRequest::Write(name, value) => {
                    let _ = self.dispatch(ctx, AppAction::feature(name, &value));
                }
            }
        }
    }

    /// UserSetCurrent is up/downloadable on the open, idle device.
    fn userset_access(&self) -> bool {
        self.state.session.is_some()
            && !self.state.live
            && self
                .file_access
                .entries
                .iter()
                .any(|e| e == "UserSetCurrent")
    }

    fn userset_tmp() -> PathBuf {
        std::env::temp_dir().join(format!("racs-explorer-userset-{}.json", std::process::id()))
    }

    fn gendc_prompt(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.gendc_prompt else {
            return;
        };
        let text = match prompt {
            GendcPrompt::Upload(_) => {
                "The container holds a camera configuration (UserSetCurrent).\nUpload it to the camera?"
            }
            GendcPrompt::Embed(..) => {
                "Embed the camera's current configuration (UserSetCurrent) in the container?"
            }
        };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("gendc_prompt")).show(ctx, |ui| {
            ui.heading("GenDC Container");
            ui.label(text);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Yes").clicked() {
                    answer = Some(true);
                }
                if ui.button("No").clicked() {
                    answer = Some(false);
                }
            });
        });
        let Some(yes) = answer else { return };
        match self.gendc_prompt.take() {
            Some(GendcPrompt::Upload(json)) if yes => {
                let _ = self.upload_userset(&json);
            }
            Some(GendcPrompt::Embed(path, frame)) => {
                if yes {
                    self.embed_userset(path, frame);
                } else {
                    let _ = self.write_gendc(&path, &frame, None, true);
                }
            }
            _ => {}
        }
    }

    /// Logs `msg` and shows it in the error dialog.
    pub(crate) fn fail(&mut self, msg: String) {
        self.state.log(&msg);
        self.error = Some(msg);
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        // Shortcuts of hidden menus (and buttons) do not fire.
        let file = stock::shown(self, "header.menu.file");
        let device = stock::shown(self, "header.menu.device");
        let windows = stock::shown(self, "header.menu.windows");
        let start = device || stock::shown(self, "stream_bar.start");
        let snapshot = device || stock::shown(self, "stream_bar.snapshot");
        let space = start
            && !ctx.egui_wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space));
        let (q, g, h, o, l, e) = ctx.input_mut(|i| {
            (
                file && i.consume_key(Modifiers::COMMAND, Key::Q),
                start && i.consume_key(Modifiers::COMMAND, Key::G),
                snapshot && i.consume_key(Modifiers::COMMAND, Key::H),
                file && i.consume_key(Modifiers::COMMAND, Key::O),
                windows && i.consume_key(Modifiers::COMMAND, Key::L),
                windows && i.consume_key(Modifiers::COMMAND, Key::E),
            )
        });
        if o {
            let _ = self.dispatch(ctx, AppAction::OpenImage { path: None });
        }
        if l {
            let (panel, show) = (Panel::Console, !self.scripting.console.open);
            let _ = self.dispatch(ctx, AppAction::ShowPanel { panel, show });
        }
        if e {
            let _ = self.dispatch(ctx, AppAction::OpenEditor);
        }
        if q {
            let _ = self.dispatch(ctx, AppAction::Exit);
        }
        if g || space {
            let action = if self.state.live {
                AppAction::StopLive
            } else {
                AppAction::StartLive
            };
            let _ = self.dispatch(ctx, action);
        }
        if h {
            let _ = self.dispatch(ctx, AppAction::Snapshot);
        }
    }

    /// Runs what the image view and the analysis views asked for while they were drawn.
    fn pane_actions(&mut self, ctx: &egui::Context) {
        let image = std::mem::take(&mut self.state.image.actions);
        let views = std::mem::take(&mut self.state.view_actions);
        if !image.is_empty() {
            // This frame still shows the old state.
            ctx.request_repaint();
        }
        for a in image.into_iter().map(AppAction::from).chain(views) {
            let _ = self.dispatch(ctx, a);
        }
    }

    fn undo_bar(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.closed else { return };
        let Some(left) = UNDO_TIME.checked_sub(c.at.elapsed()) else {
            self.closed = None;
            return;
        };
        ctx.request_repaint_after(left);
        let text = format!("{} closed", c.view.title());
        let undo = egui::Area::new(egui::Id::unique("undo_close"))
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -44.0])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(text);
                            ui.add(crate::theme::cta("Undo", crate::theme::of(ui).fill))
                                .clicked()
                        })
                        .inner
                    })
                    .inner
            })
            .inner;
        if undo {
            let _ = self.dispatch(ctx, AppAction::UndoCloseView);
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        let open = self.state.session.is_some();
        let live = self.state.live;
        egui::MenuBar::new().ui(ui, |ui| {
            if stock::shown(self, "header.menu.file") {
                ui.menu_button("File", |ui| {
                    let has_image = self.state.shown.is_some();
                    let open_gfx = egui::Button::new(format!(
                        "{}  {}",
                        icons::FOLDER_OPEN,
                        "Open Graphics File..."
                    ))
                    .shortcut_text("Ctrl+O");
                    if ui.add_enabled(!live, open_gfx).clicked() {
                        let _ = self.dispatch(ctx, AppAction::OpenImage { path: None });
                    }
                    if ui
                        .add_enabled(
                            !live,
                            egui::Button::new(format!(
                                "{}  {}",
                                icons::FOLDER_OPEN,
                                "Open GenDC Container..."
                            )),
                        )
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::OpenGendc {
                                path: None,
                                upload_config: None,
                            },
                        );
                    }
                    if ui
                        .add_enabled(
                            has_image,
                            egui::Button::new(format!(
                                "{}  {}",
                                icons::FLOPPY_DISK,
                                "Save Image As Tiff..."
                            )),
                        )
                        .clicked()
                    {
                        let _ = self.dispatch(ctx, AppAction::SaveTiff { path: None });
                    }
                    if ui
                        .add_enabled(
                            has_image,
                            egui::Button::new(format!(
                                "{}  {}",
                                icons::FLOPPY_DISK,
                                "Save As GenDC Container..."
                            )),
                        )
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::SaveGendc {
                                path: None,
                                embed_config: None,
                            },
                        );
                    }
                    if ui
                        .add_enabled(
                            has_image,
                            egui::Button::new(format!("{}  {}", icons::EXPORT, "Export Image...")),
                        )
                        .clicked()
                    {
                        let _ = self.dispatch(ctx, AppAction::ExportImage { path: None });
                    }
                    ui.separator();
                    let cfg_ok = open && !live;
                    if ui
                        .add_enabled(
                            cfg_ok,
                            egui::Button::new(format!(
                                "{}  {}",
                                icons::DOWNLOAD_SIMPLE,
                                "Save Camera Configuration..."
                            )),
                        )
                        .clicked()
                    {
                        let _ = self.dispatch(ctx, AppAction::SaveConfig { path: None });
                    }
                    if ui
                        .add_enabled(
                            cfg_ok,
                            egui::Button::new(format!(
                                "{}  {}",
                                icons::UPLOAD_SIMPLE,
                                "Load Camera Configuration..."
                            )),
                        )
                        .clicked()
                    {
                        let _ = self.dispatch(ctx, AppAction::LoadConfig { path: None });
                    }
                    ui.separator();
                    if ui
                        .button(format!("{}  {}", icons::GEAR, "Settings..."))
                        .clicked()
                    {
                        let _ = self.dispatch(ctx, AppAction::ShowPreferences);
                    }
                    ui.separator();
                    if ui
                        .add(egui::Button::new("Exit").shortcut_text("Ctrl+Q"))
                        .clicked()
                    {
                        let _ = self.dispatch(ctx, AppAction::Exit);
                    }
                    crate::scripting::ui_ext::menu_entries(self, ui, "File");
                });
            }
            if stock::shown(self, "header.menu.device") {
                ui.menu_button("Device", |ui| {
                    let snap = egui::Button::new(format!("{}  {}", icons::CAMERA, "Snapshot"))
                        .shortcut_text("Ctrl+H");
                    if ui.add_enabled(open && !live, snap).clicked() {
                        let _ = self.dispatch(ctx, AppAction::Snapshot);
                    }
                    let start =
                        egui::Button::new(format!("{}  {}", icons::PLAY, "Start Live Image"))
                            .shortcut_text("Ctrl+G");
                    if ui.add_enabled(open && !live, start).clicked() {
                        let _ = self.dispatch(ctx, AppAction::StartLive);
                    }
                    let stop = egui::Button::new(format!("{}  {}", icons::STOP, "Stop Live Image"))
                        .shortcut_text("Ctrl+G");
                    if ui.add_enabled(live, stop).clicked() {
                        let _ = self.dispatch(ctx, AppAction::StopLive);
                    }
                    ui.separator();
                    if ui
                        .add(egui::Button::new(if self.sidebar {
                            "Hide Cameras Panel"
                        } else {
                            "Show Cameras Panel"
                        }))
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::ShowPanel {
                                panel: Panel::Cameras,
                                show: !self.sidebar,
                            },
                        );
                    }
                    let close = egui::Button::new(format!("{}  {}", icons::PLUGS, "Disconnect"));
                    if ui.add_enabled(open && !live, close).clicked() {
                        let _ = self.dispatch(ctx, AppAction::Disconnect);
                    }
                    ui.separator();
                    let fa_ok = open && !live && self.file_access.supported;
                    for (label, action) in [
                        (
                            "GenICam File Download...",
                            AppAction::FileDownload {
                                entry: None,
                                path: None,
                            },
                        ),
                        (
                            "GenICam File Upload...",
                            AppAction::FileUpload {
                                entry: None,
                                path: None,
                            },
                        ),
                    ] {
                        if ui.add_enabled(fa_ok, egui::Button::new(label)).clicked() {
                            let _ = self.dispatch(ctx, action);
                        }
                    }
                    crate::scripting::ui_ext::menu_entries(self, ui, "Device");
                });
            }
            if stock::shown(self, "header.menu.wizards") {
                ui.menu_button("Wizards", |ui| {
                    use crate::wizard::{available, WizardKind};
                    let meta = self.state.session.as_ref().map(|s| s.meta.clone());
                    for kind in [WizardKind::Image, WizardKind::ThreeD] {
                        let ok = !live
                            && self.wizard.is_none()
                            && meta.as_ref().is_some_and(|m| available(m, kind));
                        let label = format!("{}  {}...", icons::MAGIC_WAND, kind.title());
                        if ui.add_enabled(ok, egui::Button::new(label)).clicked() {
                            let _ = self.dispatch(ctx, AppAction::OpenWizard { wizard: kind });
                        }
                    }
                    crate::scripting::ui_ext::menu_entries(self, ui, "Wizards");
                });
            }
            if stock::shown(self, "header.menu.windows") {
                ui.menu_button("Windows", |ui| {
                    if ui
                        .button(format!("{}  {}", icons::CUBE, "New 3D-Display"))
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::CreateView {
                                kind: ViewKind::Plot3d,
                                shape: None,
                            },
                        );
                    }
                    if ui
                        .button(format!("{}  {}", icons::CHART_LINE, "New 2D-Display"))
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::CreateView {
                                kind: ViewKind::LinePlot,
                                shape: None,
                            },
                        );
                    }
                    if ui
                        .button(format!(
                            "{}  {}",
                            icons::CHART_BAR,
                            "New Statistics-Display"
                        ))
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::CreateView {
                                kind: ViewKind::Statistics,
                                shape: None,
                            },
                        );
                    }
                    if ui
                        .button(format!("{}  {}", icons::SLIDERS_HORIZONTAL, "Feature View"))
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::ShowPanel {
                                panel: Panel::Features,
                                show: true,
                            },
                        );
                    }
                    ui.separator();
                    let console = self.scripting.console.open;
                    let text = format!("{}  {}", icons::TERMINAL_WINDOW, "Lua Console");
                    let button = egui::Button::selectable(console, text).shortcut_text("Ctrl+L");
                    if ui.add(button).clicked() {
                        let (panel, show) = (Panel::Console, !console);
                        let _ = self.dispatch(ctx, AppAction::ShowPanel { panel, show });
                    }
                    let text = format!("{}  {}", icons::FILE_TEXT, "Script Editor...");
                    let button = egui::Button::new(text).shortcut_text("Ctrl+E");
                    if ui.add(button).clicked() {
                        let _ = self.dispatch(ctx, AppAction::OpenEditor);
                    }
                    ui.separator();
                    if ui
                        .button(format!("{}  {}", icons::SQUARES_FOUR, "Reset Layout"))
                        .clicked()
                    {
                        let _ = self.dispatch(ctx, AppAction::ResetLayout);
                    }
                    crate::scripting::ui_ext::menu_entries(self, ui, "Windows");
                });
            }
            if stock::shown(self, "header.menu.view") {
                ui.menu_button("View", |ui| {
                    ui.menu_button("Layouts", |ui| {
                        crate::scripting::ui_ext::layout_menu(self, ui);
                    });
                    let chat = self.chat.open;
                    let text = format!("{}  {}", icons::CHAT_CIRCLE, "AI Chat");
                    if ui.add(egui::Button::selectable(chat, text)).clicked() {
                        let (panel, show) = (Panel::Chat, !chat);
                        let _ = self.dispatch(ctx, AppAction::ShowPanel { panel, show });
                    }
                    let on = crate::fullscreen::is_on(ctx);
                    let text = format!("{}  Full screen", icons::CORNERS_OUT);
                    let shortcut = ctx.format_shortcut(&crate::fullscreen::TOGGLE);
                    let button = egui::Button::selectable(on, text).shortcut_text(shortcut);
                    if ui.add(button).clicked() {
                        crate::fullscreen::toggle(ctx);
                    }
                    crate::scripting::ui_ext::menu_entries(self, ui, "View");
                });
            }
            if stock::shown(self, "header.menu.plugins") {
                ui.menu_button("Plugins", |ui| {
                    let text = format!("{}  {}", icons::PLUGS, "Manage Plugins...");
                    if ui.button(text).clicked() {
                        let _ = self.dispatch(ctx, AppAction::ShowPluginManager);
                    }
                });
            }
            if stock::shown(self, "header.menu.help") {
                ui.menu_button("Help", |ui| {
                    if ui
                        .button(format!("{}  {}", icons::NETWORK, "Network Interfaces..."))
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::ShowHelp {
                                page: HelpPage::Network,
                            },
                        );
                    }
                    if ui
                        .button(format!("{}  {}", icons::INFO, "About..."))
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::ShowHelp {
                                page: HelpPage::About,
                            },
                        );
                    }
                    if ui
                        .button(format!("{}  {}", icons::QUESTION, "README"))
                        .clicked()
                    {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::ShowHelp {
                                page: HelpPage::Manual,
                            },
                        );
                    }
                    if ui.button("Scripting Guide").clicked() {
                        let _ = self.dispatch(
                            ctx,
                            AppAction::ShowHelp {
                                page: HelpPage::Scripting,
                            },
                        );
                    }
                    crate::scripting::ui_ext::menu_entries(self, ui, "Help");
                });
            }
            crate::scripting::ui_ext::top_level_menus(
                self,
                ui,
                &["File", "Device", "View", "Wizards", "Windows", "Help"],
            );
            // Before the right-aligned part, which takes the rest of the row.
            crate::scripting::ui_ext::toolbar_buttons(self, ui);
            crate::scripting::stock_slots::header(self, ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if stock::shown(self, "header.settings") {
                    let text = format!("{}  Settings", icons::GEAR);
                    if ui.button(text).clicked() {
                        let _ = self.dispatch(ctx, AppAction::ShowPreferences);
                    }
                }
                ui.add_space(4.0);
                let details = match self.drawer {
                    Some(Drawer::Log) => Panel::Log,
                    _ => Panel::Info,
                };
                // Right to left: the first is at the right, like the chat panel.
                for (part, panel, shown, icon, text, tip) in [
                    (
                        "header.toggles.chat",
                        Panel::Chat,
                        self.chat.open,
                        icons::CHAT_CIRCLE,
                        "AI Chat",
                        "Show / hide the AI chat",
                    ),
                    (
                        "header.toggles.details",
                        details,
                        self.drawer.is_some(),
                        icons::INFO,
                        "Details",
                        "Device info and log (drawer)",
                    ),
                    (
                        "header.toggles.features",
                        Panel::Features,
                        self.features_open,
                        icons::SLIDERS_HORIZONTAL,
                        "Features",
                        "Show / hide the camera features",
                    ),
                    (
                        "header.toggles.cameras",
                        Panel::Cameras,
                        self.sidebar,
                        icons::SIDEBAR_SIMPLE,
                        "Cameras",
                        "Show / hide the Cameras panel",
                    ),
                ] {
                    if !stock::shown(self, part) {
                        continue;
                    }
                    let mut show = shown;
                    crate::theme::panel_toggle(ui, &mut show, icon, text, tip);
                    if show != shown {
                        let _ = self.dispatch(ctx, AppAction::ShowPanel { panel, show });
                    }
                }
                if !stock::shown(self, "header.camera") {
                    return;
                }
                let p = crate::theme::of(ui);
                let (dot, text) = match &self.state.session {
                    Some(s) => (
                        if live {
                            crate::theme::of(ui).success
                        } else {
                            p.idle()
                        },
                        format!(
                            "{}  {}",
                            if s.info.model.is_empty() {
                                "Camera"
                            } else {
                                &s.info.model
                            },
                            s.info.ip
                        ),
                    ),
                    None => (p.muted, "No camera".to_string()),
                };
                let chip = egui::Button::new(egui::RichText::new(format!("●  {text}")).color(dot))
                    .fill(p.raised)
                    .corner_radius(p.round(14));
                if ui
                    .add(chip)
                    .on_hover_text("Show / hide the Cameras panel")
                    .clicked()
                {
                    let _ = self.dispatch(
                        ctx,
                        AppAction::ShowPanel {
                            panel: Panel::Cameras,
                            show: !self.sidebar,
                        },
                    );
                }
            });
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(w) = &mut self.wizard {
            let f = &mut self.state.features;
            let outcome = w.show(
                ctx,
                &f.states,
                &mut f.requests,
                self.last_write_error.as_ref(),
            );
            if outcome != crate::wizard::WizardOutcome::Running {
                let title = w.kind().title();
                self.state.log(format!(
                    "{title} {}",
                    if outcome == crate::wizard::WizardOutcome::Finished {
                        "finished"
                    } else {
                        "cancelled, values restored"
                    }
                ));
                self.wizard = None;
                self.state.features.request_all(true);
            }
        }
        self.gendc_prompt(ctx);
        if let Some(d) = &mut self.fa_dialog {
            if let Some(choice) = d.show(ctx, &self.file_access) {
                let op = d.op;
                self.fa_dialog = None;
                if let Some(entry) = choice {
                    self.fa_last = entry.clone();
                    let (entry, path) = (Some(entry), None);
                    let _ = self.dispatch(
                        ctx,
                        match op {
                            FileOp::Download => AppAction::FileDownload { entry, path },
                            FileOp::Upload => AppAction::FileUpload { entry, path },
                        },
                    );
                }
            }
        }
        if let Some(h) = self.help {
            if !crate::help::show(ctx, h, self.state.session.as_ref()) {
                self.help = None;
            }
        }
        if self.connection_lost {
            egui::Modal::new(egui::Id::unique("connection_lost")).show(ctx, |ui| {
                ui.heading("Connection lost");
                ui.label("The connection to the device was lost.");
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        self.connection_lost = false;
                    }
                    if ui
                        .button("Ignore")
                        .on_hover_text("Don't show this again in this session")
                        .clicked()
                    {
                        self.connection_lost = false;
                        self.ignore_connection_lost = true;
                    }
                });
            });
        }
        if let Some(msg) = self.error.clone() {
            egui::Modal::new(egui::Id::unique("error")).show(ctx, |ui| {
                ui.heading("Error");
                ui.label(msg);
                if ui.button("OK").clicked() {
                    self.error = None;
                }
            });
        }
    }
}

fn load<T: serde::de::DeserializeOwned>(cc: &eframe::CreationContext<'_>, key: &str) -> Option<T> {
    cc.storage.and_then(|s| eframe::get_value(s, key))
}

impl ExplorerApp {
    /// `--screenshot`: grab the window once after the delay, write a PNG, exit.
    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.state.cli.screenshot.clone() else {
            return;
        };
        if self
            .screenshot_done
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.screenshot_requested {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        if self.started.elapsed().as_secs_f64() >= self.state.cli.screenshot_delay {
            self.screenshot_requested = true;
            let done = self.screenshot_done.clone();
            let repaint = ctx.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                egui::ScreenshotCallback::new(move |img: std::sync::Arc<egui::ColorImage>| {
                    if let Err(e) = write_png(&path, &img) {
                        log::error!("screenshot: {e}");
                    }
                    done.store(true, std::sync::atomic::Ordering::Relaxed);
                    repaint.request_repaint();
                }),
            ));
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

pub(crate) fn write_png(
    path: &std::path::Path,
    img: &egui::ColorImage,
) -> Result<(), Box<dyn std::error::Error>> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    Ok(encode_png(file, img)?)
}

pub(crate) fn encode_png(
    out: impl std::io::Write,
    img: &egui::ColorImage,
) -> Result<(), png::EncodingError> {
    let mut enc = png::Encoder::new(out, img.resolution()[0] as u32, img.resolution()[1] as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header()?;
    let bytes: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
    w.write_image_data(&bytes)?;
    Ok(())
}

/// Every view in order in the plot area (first run, Reset Layout).
fn line_up(views: &Views) -> PlotArea {
    let mut p = PlotArea::default();
    for &id in views.map.keys() {
        p.add(id, rx_data::plot_area::Rect::new(0.0, 0.0, 760.0, 700.0));
    }
    p
}

struct Viewer<'a> {
    state: &'a mut AppState,
}

impl Panes for Viewer<'_> {
    fn image(&mut self, ui: &mut egui::Ui) {
        if self.state.shown.is_some() {
            self.state.image.ui(ui);
            return;
        }
        let st = &*self.state;
        let h = crate::shell::Hero {
            connected: st.session.is_some(),
            found: st.found.0,
            searching: st.found.1,
            allow_fake: true,
            can_start: st.session.is_some() && !st.live,
        };
        if let Some(a) = crate::shell::hero(ui, &h) {
            self.state.hero = Some(a);
        }
    }

    fn view(&mut self, ui: &mut egui::Ui, id: u32) {
        let palette = self.state.image.palette_rgb();
        let draw = crate::views::DrawCtx {
            range: self.state.image.range(),
            palette: &palette,
        };
        if let Some(v) = self.state.views.map.get_mut(&id) {
            if let Some(format) = v.ui(ui, &draw) {
                self.state.view_actions.push(AppAction::ExportProfile {
                    view: id,
                    format,
                    path: None,
                });
            }
        }
    }

    fn title(&self, id: u32) -> String {
        self.state
            .views
            .map
            .get(&id)
            .map(AnalysisView::title)
            .unwrap_or_default()
    }

    fn context(&mut self, ui: &mut egui::Ui, id: u32) {
        self.state.image.view_context_menu(ui, id);
    }
}

fn log_ui(ui: &mut egui::Ui, state: &AppState) {
    egui::ScrollArea::vertical()
        .id_salt("log")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for l in &state.log {
                ui.label(egui::RichText::new(l).monospace().size(12.0));
            }
        });
}

/// Device / stream facts of the Info panel. `part`: only use part of the height.
fn info_ui(ui: &mut egui::Ui, state: &AppState, part: bool) {
    let st = state.worker.stats();
    let frame = state.shown.clone();
    let mut rows: Vec<(&str, String)> = Vec::new();
    match &state.session {
        Some(s) => {
            rows.push(("Device", format!("{} {}", s.info.vendor, s.info.model)));
            rows.push((
                "Serial / version",
                format!("{} / {}", s.info.serial, s.info.version),
            ));
            rows.push(("MAC / IP", format!("{} / {}", s.info.mac, s.info.ip)));
        }
        None => rows.push(("Device", "none".into())),
    }
    if let Some(f) = &frame {
        if let Some(img) = f.image {
            rows.push(("Image size", format!("{} x {}", img.width, img.height)));
            let pf = rx_data::pixel::PixelFormat::from_code(img.pixel_format)
                .map(|p| p.name().to_string())
                .unwrap_or_else(|| format!("0x{:08X}", img.pixel_format));
            rows.push(("Pixel format", pf));
        }
        for (i, p) in f.layout.parts.iter().enumerate() {
            rows.push((
                if i == 0 { "Parts" } else { "" },
                format!("{} {}x{} @{}", p.label(), p.width, p.height, p.offset),
            ));
        }
        // Token decoder statistics of the shown token part.
        let token = state.image.current.as_ref().and_then(|d| d.token.as_ref());
        let errors = crate::token::error_count();
        let mut lines: Vec<String> = token
            .map(|t| t.stats.lines().map(str::trim).filter(|l| !l.is_empty()))
            .into_iter()
            .flatten()
            .map(String::from)
            .collect();
        if errors > 0 {
            lines.push(format!("decode errors: {errors}"));
        }
        for (i, l) in lines.into_iter().enumerate() {
            rows.push((if i == 0 { "Token decoder" } else { "" }, l));
        }
    }
    let fv = |n: &str| {
        state
            .features
            .states
            .get(n)
            .map(|s| s.value.clone())
            .filter(|v| !matches!(v, rx_camera::feature_model::Value::None))
    };
    let int = |n: &str| match fv(n) {
        Some(rx_camera::feature_model::Value::Int(v)) => Some(v),
        _ => None,
    };
    if state.session.is_some() {
        if let Some(rx_camera::feature_model::Value::Enum(m)) = fv("CameraMode") {
            rows.push(("Camera mode", m));
        }
        let height = int("AoiHeight").or_else(|| int("Height"));
        let ox = int("AoiOffsetX").or_else(|| int("OffsetX"));
        let oy = int("AoiOffsetY").or_else(|| int("OffsetY"));
        if let (Some(w), Some(h)) = (int("Width"), height) {
            let aois = int("NumAois").map_or(String::new(), |n| format!(", {n} AOI(s)"));
            rows.push((
                "AOI",
                format!(
                    "x {} y {} w {w} h {h}{aois}",
                    ox.unwrap_or(0),
                    oy.unwrap_or(0)
                ),
            ));
        }
        match fv("SensorReadoutTime") {
            Some(rx_camera::feature_model::Value::Int(v)) => {
                rows.push(("Sensor readout time", format!("{:.3} ms", v as f64 * 0.001)))
            }
            Some(rx_camera::feature_model::Value::Float(v)) => {
                rows.push(("Sensor readout time", format!("{:.3} ms", v * 0.001)))
            }
            _ => {}
        }
        if let Some(p) = int("PayloadSize") {
            rows.push(("Payload size", format!("{p} bytes")));
        }
    }
    rows.push(("Live image", if st.running { "yes" } else { "no" }.into()));
    rows.push(("Frame count", st.frames.to_string()));
    rows.push(("Corrupted frames", st.corrupt.to_string()));
    rows.push(("Frame rate", format!("{:.1} Hz", st.frame_rate)));
    rows.push(("Bandwidth", format!("{:.2} MB/s", st.bandwidth_mib)));
    let display = &state.display_rate;
    rows.push((
        "Display rate",
        match display.limit(st.frame_rate) {
            Some(hz) => format!("{:.1} Hz (screen refresh {hz:.0} Hz)", display.rate()),
            None => format!("{:.1} Hz", display.rate()),
        },
    ));
    if let Some(ss) = &st.stream {
        rows.push((
            "Stream",
            format!(
                "{} ok, {} missing packets, {} timeout, {} resend requests",
                ss.frames_completed,
                ss.frames_missing_packets,
                ss.frames_timeout,
                ss.resend_requests
            ),
        ));
    }
    if let Some(d) = &state.image.current {
        let stats = rx_data::stats::Stats::of(d.values().iter().map(|&v| v as f64));
        if stats.count > 0 {
            rows.push((
                "Min / max / mean / std",
                format!(
                    "{:.0} / {:.0} / {:.2} / {:.2}",
                    stats.min, stats.max, stats.mean, stats.std
                ),
            ));
        }
    }
    let muted = crate::theme::of(ui).muted;
    egui::ScrollArea::vertical()
        .id_salt("info_rows")
        .max_height(if part {
            ui.available_height() * 0.6
        } else {
            f32::INFINITY
        })
        .auto_shrink([false, !part])
        .show(ui, |ui| {
            egui::Grid::new("info")
                .num_columns(2)
                .striped(true)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    for (k, v) in rows {
                        ui.label(egui::RichText::new(k).color(muted));
                        ui.label(v);
                        ui.end_row();
                    }
                });
        });
}

impl ExplorerApp {
    /// Bars, panels and the workspace.
    fn main_window(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let pal = crate::theme::of(ui);
        let bar = |fill| {
            egui::Frame::new()
                .fill(fill)
                .inner_margin(egui::Margin::symmetric(14, 6))
                .stroke(egui::Stroke::new(1.0, pal.border))
        };
        if stock::shown(self, "header") {
            egui::Panel::top("header")
                .frame(bar(pal.surface))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if stock::shown(self, "header.logo") {
                            ui.label(
                                egui::RichText::new("◆")
                                    .color(crate::theme::of(ui).accent)
                                    .size(18.0),
                            );
                            ui.label(egui::RichText::new("racs-explorer").strong().size(16.0));
                            ui.add_space(16.0);
                        }
                        self.menu_bar(ui);
                    });
                });
        }
        let stats = self.state.worker.stats();
        self.metrics.sample(&stats, self.state.live);
        let can_start = self.state.session.is_some() && self.wizard.is_none();
        let stream = stock::shown(self, "stream_bar").then(|| {
            egui::Panel::top("stream")
                .frame(bar(pal.surface).inner_margin(egui::Margin::symmetric(14, 8)))
                .show(ui, |ui| {
                    crate::shell::stream_bar(
                        ui,
                        &mut crate::shell::StreamBar {
                            connected: self.state.session.is_some(),
                            live: self.state.live,
                            can_start,
                            stats: &stats,
                            display_rate: self.state.display_rate.rate(),
                            display_limit: self.state.display_rate.limit(stats.frame_rate),
                            metrics: &self.metrics,
                            packet: self.state.packet.as_deref(),
                            hidden: self.scripting.stock.hidden(),
                            slot: &mut self.scripting.stock_slots.stream_bar,
                        },
                    )
                })
                .inner
        });
        if let Some(a) = stream.flatten() {
            let _ = self.dispatch(
                &ctx,
                match a {
                    StreamAction::Start => AppAction::StartLive,
                    StreamAction::Stop => AppAction::StopLive,
                    StreamAction::Snapshot => AppAction::Snapshot,
                },
            );
        }
        if stock::shown(self, "status_bar") {
            egui::Panel::bottom("status")
                .frame(bar(pal.surface).inner_margin(egui::Margin::symmetric(14, 3)))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        crate::ai::mcp::status(self, ui);
                        let last = self.state.log.last().map(String::as_str).unwrap_or("Ready");
                        let r = ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(format!(
                                        "{}  {last}",
                                        icons::TERMINAL_WINDOW
                                    ))
                                    .small()
                                    .color(pal.muted),
                                )
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_text("Open the log");
                        if r.clicked() {
                            let (panel, show) = (Panel::Log, true);
                            let _ = self.dispatch(&ctx, AppAction::ShowPanel { panel, show });
                        }
                        crate::scripting::stock_slots::status_bar(self, ui);
                    });
                });
        }
        crate::ai::chat::show(self, ui);
        crate::scripting::console::show(self, ui);
        if self.sidebar && stock::shown(self, "cameras") {
            let session = self.state.session.clone();
            let shown = egui::Panel::left("cameras")
                .resizable(true)
                .default_size(290.0)
                .frame(bar(pal.bg).inner_margin(egui::Margin::same(12)))
                .show(ui, |ui| {
                    self.cameras.ui(
                        ui,
                        session.as_ref().map(|s| Connected {
                            session: s,
                            live: self.state.live,
                            packet_size: self.state.packet.clone(),
                        }),
                        true,
                    )
                });
            crate::scripting::layouts::remember_panel(self, "cameras", shown.response.rect.width());
            if let Some(a) = shown.inner {
                self.camera_action(&ctx, a);
            }
        }
        if let (Some(section), true) = (self.drawer, stock::shown(self, "details")) {
            let mut sec = section;
            let mut close = false;
            let info_label = format!("{}  Info", icons::INFO);
            let log_label = format!("{}  Log", icons::TERMINAL_WINDOW);
            let script_tabs = crate::scripting::ui_ext::details_tabs(self);
            if let Drawer::Script(id) = sec {
                if !script_tabs.iter().any(|tab| tab.0 == id) {
                    sec = Drawer::Info;
                }
            }
            let mut options = vec![
                (
                    Drawer::Info,
                    info_label.clone(),
                    "Device and stream facts".to_string(),
                ),
                (Drawer::Log, log_label.clone(), "Messages".to_string()),
            ];
            options.extend(
                script_tabs
                    .into_iter()
                    .map(|(id, title, tip)| (Drawer::Script(id), title, tip)),
            );
            let display: Vec<(Drawer, &str, &str)> = options
                .iter()
                .map(|(d, label, tip)| (*d, label.as_str(), tip.as_str()))
                .collect();
            let shown = egui::Panel::right("details")
                .resizable(true)
                .default_size(380.0)
                .frame(bar(pal.surface).inner_margin(egui::Margin::same(12)))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        crate::theme::segmented(ui, &mut sec, &display);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if crate::theme::tool_button(ui, icons::X, "", "Close").clicked() {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    match sec {
                        Drawer::Info => info_ui(ui, &self.state, false),
                        Drawer::Log => log_ui(ui, &self.state),
                        Drawer::Script(id) => {
                            crate::scripting::ui_ext::details_tab(self, ui, id);
                        }
                    }
                });
            crate::scripting::layouts::remember_panel(self, "details", shown.response.rect.width());
            if close {
                self.drawer = None;
            } else if sec != section {
                match sec {
                    Drawer::Info | Drawer::Log => {
                        let panel = match sec {
                            Drawer::Log => Panel::Log,
                            _ => Panel::Info,
                        };
                        let _ = self.dispatch(&ctx, AppAction::ShowPanel { panel, show: true });
                    }
                    Drawer::Script(_) => self.drawer = Some(sec),
                }
            }
        }
        if self.features_open && stock::shown(self, "features") {
            let shown = egui::Panel::right("features")
                .resizable(true)
                .default_size(380.0)
                .frame(bar(pal.bg).inner_margin(egui::Margin::same(10)))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Features").strong().size(16.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if crate::theme::tool_button(ui, icons::X, "", "Hide").clicked() {
                                let (panel, show) = (Panel::Features, false);
                                let _ = self.dispatch(&ctx, AppAction::ShowPanel { panel, show });
                            }
                        });
                    });
                    self.state.features.live = self.state.live;
                    crate::scripting::ui_ext::feature_sections(self, ui);
                    self.state.features.ui(ui);
                });
            crate::scripting::layouts::remember_panel(
                self,
                "features",
                shown.response.rect.width(),
            );
        }
        let feature_clicks = std::mem::take(&mut self.state.features.script_events);
        crate::scripting::ui_ext::deliver_clicks(self, feature_clicks);
        crate::scripting::script_ui::panels(self, ui);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(pal.bg)
                    .inner_margin(crate::scripting::stock_central::margin(self)),
            )
            .show(ui, |ui| {
                // Only the image or a script's tree (#34).
                if crate::scripting::stock_central::show(self, ui) {
                    return;
                }
                let before = self.workspace.plots.clone();
                let mut viewer = Viewer {
                    state: &mut self.state,
                };
                let closed = self.workspace.show(ui, &mut viewer);
                if !closed.is_empty() {
                    // The workspace took the views out already; the action does it with Undo.
                    self.workspace.plots = before;
                }
                for view in closed {
                    let _ = self.dispatch(&ctx, AppAction::CloseView { view });
                }
                if let Some(view) = self.workspace.settings.take() {
                    self.open_settings(Page::View(view));
                }
            });
    }
}

impl eframe::App for ExplorerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.start_hook_sent {
            self.start_hook_sent = true;
            crate::fullscreen::leave_at_start(&ctx);
            self.emit(AppHook::AppStarted);
        }
        // Before anything else reads the keyboard, so no script can take them.
        stock::restore_shortcut(self, &ctx);
        crate::fullscreen::shortcut(&ctx);
        self.handle_events();
        self.poll_scripts(&ctx);
        crate::ai::bridge::tick(self, &ctx);
        crate::ai::mcp::tick(self, &ctx);
        self.run_pending(&ctx);
        self.shortcuts(&ctx);
        let key = self.refresh_image(&ctx, false);
        if !self.demo_views_done
            && self
                .demo_started
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(5))
        {
            self.demo_views_done = true;
            self.state.views.set_auto_update_all(true);
        } else if self.demo_started.is_some() && !self.demo_views_done {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        if self.state.cli.demo_views && self.state.image.current.is_some() {
            self.state.cli.demo_views = false;
            let first = self.next_view_id;
            for kind in [ViewKind::LinePlot, ViewKind::Plot3d, ViewKind::Statistics] {
                let _ = self.dispatch(&ctx, AppAction::CreateView { kind, shape: None });
            }
            // Side by side, so one screenshot shows every view.
            self.state.views.map.retain(|id, _| *id >= first);
            self.workspace.plots = PlotArea::default();
            (first..first + 3).for_each(|id| self.workspace.plots.add_slot(id));
            self.features_open = false;
        }
        let wanted = &mut self.state.cli.open_view_settings;
        if let Some(id) = wanted.take_if(|id| self.state.views.map.contains_key(id)) {
            self.open_settings(Page::View(id));
        }
        self.state.views.refresh(
            self.state.shown.as_ref(),
            key,
            self.state.image.part_index(),
            self.state.image.current.as_ref(),
        );
        let (overlays, targets) = self.state.views.overlays(crate::theme::of(ui));
        self.state.image.overlays = overlays;
        self.state.image.attach_targets = targets;
        self.state.image.last_line_plot = self.state.views.last_line_plot();
        self.state.image.side = self.workspace.plots.side();
        self.state.image.hidden = self.scripting.stock.hidden().clone();
        self.state.image.script_overlays = self.scripting.app.overlays.shown();
        self.workspace.hidden = self.scripting.stock.hidden().clone();
        self.state.image.aoi_enabled = self.aoi_camera().is_ok();
        self.state.display_rate.paint(
            self.started.elapsed().as_secs_f64(),
            self.state.image.displayed,
        );
        crate::scripting::layouts::apply_panel_widths(self, ui);
        self.state.image.script_image_menu = crate::scripting::ui_ext::context_items(self, "image");
        self.state.image.script_view_menu = crate::scripting::ui_ext::context_items(self, "view");
        let feature_clicks = std::mem::take(&mut self.state.features.script_events);
        crate::scripting::ui_ext::deliver_clicks(self, feature_clicks);
        self.state.features.script_menu = crate::scripting::ui_ext::context_items(self, "feature");
        if !crate::settings::show(self, ui) {
            self.main_window(ui);
        }
        let image_clicks = std::mem::take(&mut self.state.image.script_events);
        crate::scripting::ui_ext::deliver_clicks(self, image_clicks);
        self.pane_actions(&ctx);
        self.undo_bar(&ctx);
        if let Some(a) = self.state.hero.take() {
            let _ = self.dispatch(
                &ctx,
                match a {
                    HeroAction::OpenFile => AppAction::OpenImage { path: None },
                    HeroAction::Fake => AppAction::ConnectFake,
                    HeroAction::ShowCameras => AppAction::ShowPanel {
                        panel: Panel::Cameras,
                        show: true,
                    },
                    HeroAction::Start => AppAction::StartLive,
                },
            );
        }
        crate::scripting::editor::show(self, &ctx);
        self.dialogs(&ctx);
        self.flush_feature_requests(&ctx);
        if let Some(wait) = crate::scripting::hooks::forward(self) {
            ctx.request_repaint_after(wait);
        }
        crate::fullscreen::hint(&ctx);
        self.screenshot(&ctx);
    }

    fn on_exit(&mut self) {
        self.emit(AppHook::AppExiting);
        crate::scripting::hooks::forward(self);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, PLOTS_KEY, &self.workspace.plots);
        eframe::set_value(storage, FEATURES_OPEN_KEY, &self.features_open);
        eframe::set_value(storage, NEXT_ID_KEY, &self.next_view_id);
        if self.state.cli.theme != Some(self.theme) {
            self.saved_theme = self.theme;
        }
        eframe::set_value(storage, THEME_KEY, &self.saved_theme);
        eframe::set_value(storage, PREFS_KEY, &self.state.prefs);
        eframe::set_value(storage, FEATURES_KEY, &self.state.features.settings);
        eframe::set_value(storage, VIEWS_KEY, &self.state.views.records());
        eframe::set_value(storage, SIDEBAR_KEY, &self.sidebar);
        let hidden = self.scripting.stock.layout_hidden();
        eframe::set_value(storage, STOCK_HIDDEN_KEY, &hidden);
        crate::fullscreen::strip_saved(storage);
    }
}
