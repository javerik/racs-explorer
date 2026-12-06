//! The app's outside interface: every user action as an [`AppAction`], every notable event as an
//! [`AppHook`]. Menus, toolbars and shortcuts run actions through `ExplorerApp::dispatch`; other
//! threads (scripts, AI tools) send them with an [`ActionSender`] and watch a [`HookBus`] receiver.
//!
//! Both enums are plain data. As JSON: `{"action": "open_image", "params": {"path": "a.tif"}}` and
//! `{"hook": "file_opened", "params": {"path": "a.tif"}}`. The names are the scripting API: keep
//! them stable.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

use rx_camera::feature_model::{Value, ValueKind};
use rx_data::plot_area::Side;
use rx_data::range::RangeMode;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::image_view::{ScaleMode, Tool};
use crate::lineplot::ExportKind;
use crate::shapes::Shape;
use crate::views::ViewKind;
use crate::wizard::WizardKind;

/// What an action returns (`null` when there is nothing to tell), or why it did not run. Camera
/// commands return as soon as they are sent; hooks report how they ended.
pub type ActionResult = Result<Json, String>;

/// Reference entry of an action or a hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiEntry {
    pub name: &'static str,
    pub doc: &'static str,
    /// (name, Rust type)
    pub params: &'static [(&'static str, &'static str)],
}

/// Defines a tagged enum together with its reference table, so names and docs cannot drift.
macro_rules! api_enum {
    (
        $(#[$meta:meta])*
        pub enum $Enum:ident ($tag:literal) {
            $(
                $(#[doc = $doc:literal])+
                $name:literal => $Variant:ident $({
                    $( $(#[$field_meta:meta])* $field:ident: $ty:ty ),* $(,)?
                })?
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(tag = $tag, content = "params")]
        pub enum $Enum {
            $(
                $(#[doc = $doc])+
                #[serde(rename = $name)]
                $Variant $({ $( $(#[$field_meta])* $field: $ty ),* })?
            ),*
        }

        // The reference table is for the scripting host and the generated docs (#1).
        #[allow(dead_code)]
        impl $Enum {
            pub const REFERENCE: &'static [ApiEntry] = &[
                $( ApiEntry {
                    name: $name,
                    doc: concat!($($doc),+).trim_ascii(),
                    params: &[ $( $( (stringify!($field), stringify!($ty)) ),* )? ],
                } ),*
            ];

            pub fn names() -> impl Iterator<Item = &'static str> {
                Self::REFERENCE.iter().map(|e| e.name)
            }

            pub fn name(&self) -> &'static str {
                match self {
                    $( Self::$Variant { .. } => $name ),*
                }
            }
        }
    };
}

/// Parts of the window that can be shown and hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    Cameras,
    Features,
    /// Details drawer, device and stream facts.
    Info,
    /// Details drawer, messages.
    Log,
    /// Lua console.
    Console,
    /// AI chat.
    Chat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Dark or Light, like the system.
    #[serde(alias = "auto")]
    System,
    Dark,
    Light,
    Paper,
    CobaltDark,
    CobaltLight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelpPage {
    Network,
    About,
    Manual,
    Scripting,
}

api_enum! {
    /// Everything a user can do. File actions without a `path` ask for it in a dialog; with a
    /// `path` no dialog opens.
    pub enum AppAction ("action") {
        // Device
        /// Search the network for cameras.
        "discover" => Discover { include_loopback: Option<bool> },
        /// Open a camera by MAC, serial number, IP address or discovery id.
        "connect" => Connect { device: String },
        /// Open the built-in fake camera.
        "connect_fake" => ConnectFake,
        /// Close the camera (not while live).
        "disconnect" => Disconnect,
        /// Start the live image.
        "start_live" => StartLive,
        /// Stop the live image.
        "stop_live" => StopLive,
        /// Grab a single image.
        "snapshot" => Snapshot,
        /// Set the camera AOI in sensor pixels (Areascan, not while live).
        "set_aoi" => SetAoi { x: i64, y: i64, width: i64, height: i64 },
        /// Reset the camera AOI to the full sensor.
        "reset_aoi" => ResetAoi,
        /// Write a camera feature (number, bool, or text for strings and enumeration entries).
        "write_feature" => WriteFeature { name: String, value: Json },
        /// Execute a camera command feature.
        "execute_feature" => ExecuteFeature { name: String },

        // Files
        /// Open an 8/16-bit grey TIFF.
        "open_image" => OpenImage { path: Option<PathBuf> },
        /// Open a GenDC container. `upload_config`: send an embedded camera configuration to the
        /// camera; without it the user is asked, but only if no `path` is given.
        "open_gendc" => OpenGendc { path: Option<PathBuf>, upload_config: Option<bool> },
        /// Save every part of the shown image as TIFF; returns the files written.
        "save_tiff" => SaveTiff { path: Option<PathBuf> },
        /// Save the shown image as a GenDC container. `embed_config`: include the camera
        /// configuration; without it the user is asked, but only if no `path` is given.
        "save_gendc" => SaveGendc { path: Option<PathBuf>, embed_config: Option<bool> },
        /// Export the shown image; the extension decides: .bin, .xyz or .stl.
        "export_image" => ExportImage { path: Option<PathBuf> },
        /// Export the profiles of a line plot as `csv` or `json`.
        "export_profile" => ExportProfile { view: u32, format: ExportKind, path: Option<PathBuf> },
        /// Save the camera configuration (.cfg).
        "save_config" => SaveConfig { path: Option<PathBuf> },
        /// Load a camera configuration (.cfg).
        "load_config" => LoadConfig { path: Option<PathBuf> },
        /// Download a file from the camera. `entry`: its FileSelector entry; asked for if missing.
        "file_download" => FileDownload { entry: Option<String>, path: Option<PathBuf> },
        /// Upload a file to the camera. `entry`: its FileSelector entry; asked for if missing.
        "file_upload" => FileUpload { entry: Option<String>, path: Option<PathBuf> },

        // Analysis views and their shapes
        /// New analysis view; returns its id. Without a `shape` it takes the drawn line or area,
        /// else the whole image.
        "create_view" => CreateView { kind: ViewKind, shape: Option<Shape> },
        /// Close an analysis view.
        "close_view" => CloseView { view: u32 },
        /// Bring back the view closed a moment ago.
        "undo_close_view" => UndoCloseView,
        /// Give a view a shape: added to a line plot, else replacing the view's shape.
        "attach_shape" => AttachShape { view: u32, shape: Shape },
        /// Change one shape of a view. `dragging`: more changes follow right away.
        "move_shape" => MoveShape {
            view: u32,
            index: usize,
            shape: Shape,
            #[serde(default)]
            dragging: bool,
        },
        /// Remove this line from every line plot.
        "remove_line" => RemoveLine { shape: Shape },
        /// Put the views below or beside the image.
        "set_side" => SetSide { side: Side },
        /// Line up all views and show the Features panel.
        "reset_layout" => ResetLayout,

        // Image view
        /// Choose the mouse tool of the image.
        "set_tool" => SetTool { tool: Tool },
        /// Set or (without a `shape`) discard the line or area drawn in the image.
        "set_selection" => SetSelection { shape: Option<Shape> },
        /// Show another part of the image (0 = first).
        "select_part" => SelectPart { index: usize },
        /// Use a bundled colour palette.
        "set_palette" => SetPalette { name: String },
        /// Load a colour palette (.pal).
        "load_palette" => LoadPalette { path: Option<PathBuf> },
        /// Scale the image: `fit`, `fill` or `original`.
        "set_scale" => SetScale { mode: ScaleMode },
        /// Show the image at this zoom (1 = original size).
        "set_zoom" => SetZoom { zoom: f32 },
        /// Colour range: `full`, `auto` or `manual`. `window`: the manual [min, max], else what
        /// is on screen.
        "set_range" => SetRange { mode: RangeMode, window: Option<(i64, i64)> },
        /// Ignore zeros (invalid pixels) in the auto range and the histogram.
        "set_ignore_zeros" => SetIgnoreZeros { on: bool },

        // Window
        /// Open the `image` or `three_d` wizard.
        "open_wizard" => OpenWizard { wizard: WizardKind },
        /// Show or hide a panel.
        "show_panel" => ShowPanel { panel: Panel, show: bool },
        /// Open the script editor.
        "open_editor" => OpenEditor,
        /// Open the plugins in the settings.
        "show_plugin_manager" => ShowPluginManager,
        /// Open the Preferences window.
        "show_preferences" => ShowPreferences,
        /// Change preferences; the ones not named keep their value.
        "set_preferences" => SetPreferences { values: serde_json::Map<String, Json> },
        /// Switch between the dark and the light look.
        "set_theme" => SetTheme { theme: Theme },
        /// Show the `network` or `about` window, or open the `manual`.
        "show_help" => ShowHelp { page: HelpPage },
        /// Close the app.
        "exit" => Exit,
    }
}

api_enum! {
    /// What happened in the app.
    pub enum AppHook ("hook") {
        /// The app shows its first frame.
        "app_started" => AppStarted,
        /// The app is closing.
        "app_exiting" => AppExiting,
        /// An action ran (not sent for the steps of a drag).
        "action_executed" => ActionExecuted { name: String },
        /// A camera was opened. `key` opens it again.
        "device_opened" => DeviceOpened {
            key: String,
            vendor: String,
            model: String,
            serial: String,
            ip: String,
        },
        /// A camera could not be opened.
        "device_open_failed" => DeviceOpenFailed { error: String },
        /// The camera was closed.
        "device_closed" => DeviceClosed,
        /// The connection to the camera was lost.
        "device_lost" => DeviceLost,
        /// The live image started.
        "stream_started" => StreamStarted,
        /// The live image stopped.
        "stream_stopped" => StreamStopped,
        /// The stream was restarted to apply a feature.
        "stream_restarted" => StreamRestarted { feature: String, reason: String },
        /// Live image or snapshot failed.
        "stream_failed" => StreamFailed { error: String },
        /// A new image is shown.
        "frame_shown" => FrameShown { frame_id: u64 },
        /// A snapshot ended. `ok`: false without an image within the timeout.
        "snapshot_done" => SnapshotDone { ok: bool },
        /// A feature was written or executed. `error`: why it failed.
        "feature_written" => FeatureWritten { name: String, error: Option<String> },
        /// A feature has a new value.
        "feature_changed" => FeatureChanged { name: String, value: Json },
        /// A file was read (image, container, palette, camera configuration, upload).
        "file_opened" => FileOpened { path: PathBuf },
        /// A file was written (image, container, export, camera configuration, download).
        "file_saved" => FileSaved { path: PathBuf },
        /// An analysis view was opened.
        "view_created" => ViewCreated { view: u32, kind: ViewKind },
        /// An analysis view was closed.
        "view_closed" => ViewClosed { view: u32 },
        /// The shapes of a view changed. `dragging`: more changes follow right away.
        "shape_changed" => ShapeChanged { view: u32, shapes: Vec<Shape>, dragging: bool },
        /// A plugin was installed or updated.
        "plugin_installed" => PluginInstalled { id: String, version: String },
        /// A plugin was started.
        "plugin_started" => PluginStarted { id: String },
        /// A plugin is no longer running. `error`: why it failed.
        "plugin_stopped" => PluginStopped { id: String, error: Option<String> },
    }
}

impl AppAction {
    /// An action from its name and parameters (an object; nothing or an empty one if it has none).
    #[allow(dead_code)] // scripting host (#1)
    pub fn from_name(name: &str, params: Json) -> Result<Self, String> {
        let entry = Self::REFERENCE
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| format!("unknown action '{name}'"))?;
        let params = match params {
            Json::Null => serde_json::Map::new(),
            // An empty Lua table does not say which of the two it is.
            Json::Array(a) if a.is_empty() => serde_json::Map::new(),
            Json::Object(o) => o,
            _ => return Err(format!("{name}: parameters must be an object")),
        };
        // A misspelt optional `path` would open a dialog instead.
        if let Some(k) = params
            .keys()
            .find(|k| !entry.params.iter().any(|p| p.0 == *k))
        {
            return Err(format!("{name}: unknown parameter '{k}'"));
        }
        let mut action = serde_json::json!({ "action": name });
        if !entry.params.is_empty() {
            action["params"] = Json::Object(params);
        }
        serde_json::from_value(action).map_err(|e| format!("{name}: {e}"))
    }

    /// Writing `value` to a feature, or executing it.
    pub fn feature(name: String, value: &Value) -> Self {
        match value {
            Value::Command => Self::ExecuteFeature { name },
            v => Self::WriteFeature {
                name,
                value: value_to_json(v),
            },
        }
    }
}

pub fn value_to_json(v: &Value) -> Json {
    match v {
        Value::Int(i) => (*i).into(),
        Value::Float(f) => (*f).into(),
        Value::Bool(b) => (*b).into(),
        Value::Enum(s) | Value::Str(s) => s.as_str().into(),
        Value::Command | Value::None => Json::Null,
    }
}

/// `v` as a value for a feature of this kind. JSON does not tell strings from enumeration entries
/// and callers may not tell 5 from 5.0; everything else is passed on as it is.
pub fn value_from_json(kind: ValueKind, v: &Json) -> Result<Value, String> {
    Ok(match v {
        Json::Null => Value::None,
        Json::Bool(b) => Value::Bool(*b),
        Json::String(s) if kind == ValueKind::Str => Value::Str(s.clone()),
        Json::String(s) => Value::Enum(s.clone()),
        Json::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) if kind != ValueKind::Float => Value::Int(i),
            (_, Some(f)) if kind == ValueKind::Int && f.fract() == 0.0 && f.abs() < 9e15 => {
                Value::Int(f as i64)
            }
            (_, Some(f)) => Value::Float(f),
            _ => return Err(format!("{n} is out of range")),
        },
        _ => return Err("the value must be a number, a bool or text".into()),
    })
}

/// An action waiting for the next frame.
pub struct ActionRequest {
    pub action: AppAction,
    /// Where the result goes.
    pub reply: Option<Sender<ActionResult>>,
}

/// Runs actions from any thread; they execute at the start of the next frame, in order.
#[derive(Clone)]
pub struct ActionSender {
    tx: Sender<ActionRequest>,
    ctx: egui::Context,
}

impl ActionSender {
    pub fn new(ctx: egui::Context) -> (Self, Receiver<ActionRequest>) {
        let (tx, rx) = channel();
        (Self { tx, ctx }, rx)
    }

    /// Makes the app draw a frame soon (and run what is queued).
    pub fn wake(&self) {
        self.ctx.request_repaint();
    }

    #[allow(dead_code)] // scripting host (#1)
    pub fn send(&self, action: AppAction) {
        self.push(action, None);
    }

    /// Like `send`, with the result. Never wait for it on the GUI thread.
    #[allow(dead_code)] // scripting host (#1)
    pub fn call(&self, action: AppAction) -> Receiver<ActionResult> {
        let (tx, rx) = channel();
        self.push(action, Some(tx));
        rx
    }

    fn push(&self, action: AppAction, reply: Option<Sender<ActionResult>>) {
        // Fails only after the app is gone; `reply` is dropped with it.
        let _ = self.tx.send(ActionRequest { action, reply });
        self.wake();
    }
}

/// Sends hooks to everyone who subscribed. Receivers may live on any thread.
#[derive(Default)]
pub struct HookBus {
    subscribers: Vec<Sender<AppHook>>,
}

impl HookBus {
    /// Hooks from now on. Dropping the receiver ends the subscription.
    #[allow(dead_code)] // scripting host (#1)
    pub fn subscribe(&mut self) -> Receiver<AppHook> {
        let (tx, rx) = channel();
        self.subscribers.push(tx);
        rx
    }

    /// Someone listens (to skip work that only hooks need).
    pub fn active(&self) -> bool {
        !self.subscribers.is_empty()
    }

    pub fn emit(&mut self, hook: AppHook) {
        self.subscribers.retain(|s| s.send(hook.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shapes::ShapeKind;
    use serde_json::json;

    fn one_of_each() -> Vec<AppAction> {
        use AppAction::*;
        let path = || Some(PathBuf::from("/tmp/a.b"));
        let shape = Shape::new(ShapeKind::Line, [1, 2], [3, 4]);
        let name = || "ExposureTime".to_string();
        vec![
            Discover {
                include_loopback: Some(true),
            },
            Connect {
                device: "10.0.0.2".into(),
            },
            ConnectFake,
            Disconnect,
            StartLive,
            StopLive,
            Snapshot,
            SetAoi {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            },
            ResetAoi,
            WriteFeature {
                name: name(),
                value: json!(12.5),
            },
            ExecuteFeature { name: name() },
            OpenImage { path: path() },
            OpenGendc {
                path: path(),
                upload_config: Some(false),
            },
            SaveTiff { path: None },
            SaveGendc {
                path: path(),
                embed_config: None,
            },
            ExportImage { path: path() },
            ExportProfile {
                view: 1,
                format: ExportKind::Csv,
                path: path(),
            },
            SaveConfig { path: path() },
            LoadConfig { path: path() },
            FileDownload {
                entry: Some(name()),
                path: path(),
            },
            FileUpload {
                entry: None,
                path: None,
            },
            CreateView {
                kind: ViewKind::Plot3d,
                shape: Some(shape),
            },
            CloseView { view: 3 },
            UndoCloseView,
            AttachShape { view: 3, shape },
            MoveShape {
                view: 3,
                index: 1,
                shape,
                dragging: true,
            },
            RemoveLine { shape },
            SetSide { side: Side::Beside },
            ResetLayout,
            SetTool { tool: Tool::Area },
            SetSelection { shape: Some(shape) },
            SelectPart { index: 1 },
            SetPalette {
                name: "grey".into(),
            },
            LoadPalette { path: path() },
            SetScale {
                mode: ScaleMode::Original,
            },
            SetZoom { zoom: 1.5 },
            SetRange {
                mode: RangeMode::Manual,
                window: Some((5, 90)),
            },
            SetIgnoreZeros { on: true },
            OpenWizard {
                wizard: WizardKind::ThreeD,
            },
            ShowPanel {
                panel: Panel::Log,
                show: true,
            },
            OpenEditor,
            ShowPluginManager,
            ShowPreferences,
            SetPreferences {
                values: serde_json::Map::from_iter([("timeout_ms".to_string(), json!(100))]),
            },
            SetTheme { theme: Theme::Dark },
            ShowHelp {
                page: HelpPage::About,
            },
            Exit,
        ]
    }

    #[test]
    fn actions_round_trip() {
        let all = one_of_each();
        let names: Vec<_> = all.iter().map(AppAction::name).collect();
        assert!(
            names.iter().copied().eq(AppAction::names()),
            "one of each, in order"
        );
        for a in all {
            let text = serde_json::to_string(&a).unwrap();
            assert_eq!(serde_json::from_str::<AppAction>(&text).unwrap(), a);
            // The way scripts build it.
            let v = serde_json::to_value(&a).unwrap();
            assert_eq!(v["action"], a.name());
            let params = v.get("params").cloned().unwrap_or_default();
            assert_eq!(AppAction::from_name(a.name(), params).unwrap(), a);
        }
    }

    #[test]
    fn actions_from_names() {
        let open = AppAction::OpenImage { path: None };
        for empty in [json!(null), json!({}), json!([])] {
            assert_eq!(AppAction::from_name("open_image", empty).unwrap(), open);
        }
        let err = |n, p| AppAction::from_name(n, p).unwrap_err();
        assert!(err("open_image", json!({"pth": "a"})).contains("unknown parameter 'pth'"));
        assert!(err("exit", json!({"now": true})).contains("unknown parameter"));
        assert!(err("connect", json!({})).contains("device"));
        assert!(err("fly", json!({})).contains("unknown action"));
        // Lower-case names work everywhere.
        let shape = json!({"kind": "line", "start": [0, 0], "end": [4, 0]});
        AppAction::from_name("attach_shape", json!({"view": 1, "shape": shape})).unwrap();
        AppAction::from_name("set_side", json!({"side": "beside"})).unwrap();
        AppAction::from_name("create_view", json!({"kind": "line_plot"})).unwrap();
    }

    #[test]
    fn reference_is_complete() {
        for e in AppAction::REFERENCE.iter().chain(AppHook::REFERENCE) {
            assert!(e.doc.ends_with('.') || e.doc.ends_with('`'), "{e:?}");
        }
        let e = AppAction::REFERENCE
            .iter()
            .find(|e| e.name == "set_aoi")
            .unwrap();
        assert_eq!(e.params[0], ("x", "i64"));
        assert_eq!(e.doc.lines().count(), 1);
    }

    #[test]
    fn hooks_round_trip() {
        let h = AppHook::FileSaved {
            path: "/tmp/a".into(),
        };
        let v = serde_json::to_value(&h).unwrap();
        assert_eq!(
            v,
            json!({"hook": "file_saved", "params": {"path": "/tmp/a"}})
        );
        assert_eq!(serde_json::from_value::<AppHook>(v).unwrap(), h);
    }

    #[test]
    fn hook_bus_drops_dead_subscribers() {
        let mut bus = HookBus::default();
        bus.emit(AppHook::DeviceClosed);
        let rx = bus.subscribe();
        bus.emit(AppHook::DeviceLost);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [AppHook::DeviceLost]);
        drop(rx);
        bus.emit(AppHook::DeviceLost);
        assert!(!bus.active());
    }

    #[test]
    fn feature_values_survive() {
        for (kind, v) in [
            (ValueKind::Int, Value::Int(i64::MAX)),
            (ValueKind::Float, Value::Float(5.0)),
            (ValueKind::Float, Value::Float(0.1)),
            (ValueKind::Bool, Value::Bool(true)),
            (ValueKind::Enum, Value::Enum("Mono8".into())),
            (ValueKind::Str, Value::Str("Mono8".into())),
        ] {
            assert_eq!(value_from_json(kind, &value_to_json(&v)).unwrap(), v);
        }
        assert_eq!(
            value_from_json(ValueKind::Float, &json!(5)),
            Ok(Value::Float(5.0))
        );
        assert_eq!(
            value_from_json(ValueKind::Int, &json!(5.0)),
            Ok(Value::Int(5))
        );
        assert!(value_from_json(ValueKind::Int, &json!([5])).is_err());
    }
}
