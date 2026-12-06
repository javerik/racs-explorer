//! CameraWorker: the only thread that talks GVCP. The GUI sends [`Cmd`]s and polls [`Event`]s,
//! so it never blocks on the network (docs/architecture.md, "Threading and data flow").

use std::collections::HashSet;
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use aravis_port::net::DiscoveredDevice;
use aravis_port::Camera;
use crossbeam_channel::{unbounded, RecvTimeoutError, Sender};

use crate::acquisition::{AcqStats, FrameSlot, Receiver};
use crate::apptree::AppTree;
use crate::camera_io::DeviceCam;
use crate::discovery::{discover_all, NicDiscovery};
use crate::feature_model::{FeatureState, Value, ValueKind};
use crate::genicam_meta::GenicamMeta;
use crate::nic::{list_nics, Nic};

/// What to connect to.
#[derive(Debug, Clone)]
pub enum OpenTarget {
    Device(DiscoveredDevice),
    Addr(SocketAddrV4),
    /// In-process fake camera (feature `fake`, `racs-explorer --fake`).
    Fake,
}

#[derive(Debug)]
pub enum Cmd {
    Discover {
        include_loopback: bool,
        timeout: Duration,
    },
    Open(OpenTarget),
    Close,
    /// Read value + dynamic info of these features (one [`Event::States`] reply).
    Read {
        names: Vec<String>,
        invalidate: bool,
    },
    /// Write a value or execute a command (`Value::Command`).
    Write {
        name: String,
        value: Value,
    },
    /// Start continuous acquisition. `packet_size`: override GevSCPSPacketSize, else keep the device's.
    StartLive {
        packet_size: Option<u16>,
        timeout: Duration,
    },
    StopLive,
    /// Single frame: AcquisitionMode=SingleFrame unless WARP/rolling shutter.
    Snapshot {
        packet_size: Option<u16>,
        timeout: Duration,
    },
    /// Search the largest working packet size (Preferences "Maximize packet size").
    AutoPacketSize,
    /// Set the AOI to a drawn rectangle, or reset it to the full sensor (`None`). Not while live.
    SetAoi(Option<crate::aoi::AoiRequest>),
    /// Download FileSelector entry `name` into `path` (reply [`Event::FileDone`]). Not while live.
    FileDownload {
        name: String,
        path: PathBuf,
    },
    /// Upload `path` as FileSelector entry `name` (reply [`Event::FileDone`]). Not while live.
    FileUpload {
        name: String,
        path: PathBuf,
    },
    /// Save the camera configuration `.cfg` (reply [`Event::ConfigDone`]). Not while live.
    SaveConfig {
        path: PathBuf,
    },
    /// Load a `.cfg` (reply [`Event::ConfigDone`], then [`Event::FeaturesChanged`]). Not while live.
    LoadConfig {
        path: PathBuf,
    },
    Shutdown,
}

/// Direction of a [`Cmd::FileDownload`] / [`Cmd::FileUpload`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOp {
    Download,
    Upload,
}

/// Which configuration command an [`Event::ConfigDone`] answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigOp {
    Save,
    Load,
}

/// Static facts about the open device.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub vendor: String,
    pub model: String,
    pub serial: String,
    pub version: String,
    pub mac: String,
    pub ip: String,
    /// Discovery id / label used to reopen the device (saved in settings).
    pub key: String,
}

/// Everything the GUI needs about an open device.
#[derive(Debug, Clone)]
pub struct Session {
    pub info: DeviceInfo,
    pub meta: Arc<GenicamMeta>,
    pub xml: Arc<str>,
    pub legacy_register_access: bool,
    /// Features whose `pIsLocked` depends on `TLParamsLocked`: the device locks them while
    /// streaming, so writing one stops and restarts the stream (see [`Event::StreamRestarted`]).
    pub stream_locked: Arc<HashSet<String>>,
}

#[derive(Debug)]
pub enum Event {
    Nics(Vec<Nic>),
    Discovered(Vec<NicDiscovery>),
    Opened(Session),
    OpenFailed(String),
    Closed,
    States(Vec<(String, FeatureState)>),
    Written {
        name: String,
        result: Result<(), String>,
    },
    ConnectionLost,
    AcqStarted,
    /// A write needed the stream stopped (feature locked while streaming) or changed the payload
    /// or layout: the worker stopped, wrote and started the stream again. Still live unless an
    /// [`Event::AcqError`] follows.
    StreamRestarted {
        feature: String,
        reason: String,
    },
    AcqStopped,
    SnapshotDone {
        ok: bool,
    },
    AcqError(String),
    Log(String),
    /// Result of [`Cmd::AutoPacketSize`]: the GevSCPSPacketSize now in use.
    PacketSize {
        size: u32,
        previous: u32,
        /// False when the device sends no test packets (size kept).
        negotiated: bool,
    },
    /// Device event from the GVCP message channel (F-703).
    Device(crate::events::DeviceEvent),
    /// Sent right after [`Event::Opened`]: FileAccess support and the
    /// available FileSelector entries (for the up/download dialog).
    FileAccessInfo {
        supported: bool,
        entries: Vec<String>,
    },
    /// Reply to [`Cmd::FileDownload`] / [`Cmd::FileUpload`]; `Ok` holds a log line.
    FileDone {
        op: FileOp,
        name: String,
        path: PathBuf,
        result: Result<String, String>,
    },
    /// Reply to [`Cmd::SaveConfig`] / [`Cmd::LoadConfig`]. `Ok` holds a summary line; `log`
    /// holds fallbacks taken and (load) apply/verification errors and warnings.
    ConfigDone {
        op: ConfigOp,
        path: PathBuf,
        source: Option<crate::config::ConfigSource>,
        result: Result<String, String>,
        log: Vec<String>,
    },
    /// Device values may all have changed (after LoadConfig or a file upload): rebuild the
    /// feature tree from the session's `meta` and re-read every value.
    FeaturesChanged,
}

pub struct WorkerHandle {
    tx: Sender<Cmd>,
    rx: crossbeam_channel::Receiver<Event>,
    join: Option<JoinHandle<()>>,
    frames: Arc<FrameSlot>,
    stats: Arc<std::sync::Mutex<AcqStats>>,
}

impl WorkerHandle {
    /// Spawn the worker. `wake` is called after every event (e.g. `ctx.request_repaint()`).
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, cmd_rx) = unbounded();
        let (ev_tx, rx) = unbounded();
        let frames = Arc::new(FrameSlot::default());
        let stats = Arc::new(std::sync::Mutex::new(AcqStats::default()));
        let worker = Worker {
            tx: ev_tx,
            wake: Arc::new(wake),
            open: None,
            frames: frames.clone(),
            stats: stats.clone(),
            live: None,
        };
        let join = std::thread::Builder::new()
            .name("camera-worker".into())
            .spawn(move || worker.run(cmd_rx))
            .expect("spawn camera worker");
        Self {
            tx,
            rx,
            join: Some(join),
            frames,
            stats,
        }
    }

    /// Latest received frame (latest-frame-wins).
    pub fn frames(&self) -> &Arc<FrameSlot> {
        &self.frames
    }

    pub fn stats(&self) -> AcqStats {
        self.stats.lock().expect("stats poisoned").clone()
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

struct Open {
    camera: Camera,
    tree: AppTree,
    meta: Arc<GenicamMeta>,
    stream_locked: Arc<HashSet<String>>,
    /// `vendor -- model -- serial`, the `# Device = …` line of a saved feature bag.
    label: String,
    lost_reported: bool,
    /// Message-channel listener (dropped before the camera on close).
    events: Option<crate::events::EventListener>,
    #[cfg(feature = "fake")]
    _fake: Option<aravis_port_fakecamera::FakeCamera>,
}

fn device_cam(o: &Open) -> DeviceCam<'_> {
    DeviceCam {
        meta: &o.meta,
        tree: &o.tree,
        device: o.camera.device(),
    }
}

struct Live {
    handle: aravis_port::StreamHandle,
    receiver: Receiver,
    /// Start parameters, reused when a write restarts the stream.
    packet_size: Option<u16>,
    timeout: Duration,
    /// PayloadSize at start (a write that changes it needs new buffers and a new layout).
    payload: Option<i64>,
}

/// Features the frame layout is built from (`layout_params`). Writing one while live restarts
/// the stream so the layout is rebuilt, also on devices that do not lock them via
/// `TLParamsLocked` (legacy XML) and when PayloadSize stays the same.
const LAYOUT_FEATURES: &[&str] = &[
    "PixelFormat",
    "Width",
    "Height",
    "CameraMode",
    "EnableDC0",
    "EnableDC1",
    "EnableDC2",
    "NumAois",
    "AoiHeight",
    "ProfilesPerFrame",
    "LinePitch",
    "ImageModeAoiSelector",
    "ComponentEnable",
    "RegionMode",
    "Scan3dMultiPeakMode",
    "Scan3dMultiPeakEnable",
    "GevSCCFGMultiPart",
    "DeviceScanType",
    "SensorMode",
];

struct Worker {
    tx: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
    open: Option<Open>,
    frames: Arc<FrameSlot>,
    stats: Arc<std::sync::Mutex<AcqStats>>,
    live: Option<Live>,
}

impl Worker {
    fn emit(&self, ev: Event) {
        let _ = self.tx.send(ev);
        (self.wake)();
    }

    fn run(mut self, rx: crossbeam_channel::Receiver<Cmd>) {
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Cmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(cmd) => self.handle(cmd),
                Err(RecvTimeoutError::Timeout) => {
                    self.check_connection();
                    self.update_stream_stats();
                }
            }
        }
        self.close();
    }

    fn check_connection(&mut self) {
        let lost = match &mut self.open {
            Some(o) if !o.lost_reported && !o.camera.has_control() => {
                o.lost_reported = true;
                true
            }
            _ => false,
        };
        if lost {
            self.emit(Event::ConnectionLost);
        }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Discover {
                include_loopback,
                timeout,
            } => match list_nics(include_loopback) {
                Ok(nics) => {
                    self.emit(Event::Nics(nics.clone()));
                    let found = discover_all(&nics, timeout);
                    self.emit(Event::Discovered(found));
                }
                Err(e) => {
                    self.emit(Event::Log(format!("interface enumeration failed: {e}")));
                    // Whoever waits for the result gets one.
                    self.emit(Event::Discovered(Vec::new()));
                }
            },
            Cmd::Open(target) => {
                self.close();
                match self.open(target) {
                    Ok(session) => {
                        self.emit(Event::Opened(session));
                        self.emit_file_access_info();
                    }
                    Err(e) => self.emit(Event::OpenFailed(e)),
                }
            }
            Cmd::Close => {
                self.close();
                self.emit(Event::Closed);
            }
            Cmd::Read { names, invalidate } => {
                let Some(o) = &self.open else { return };
                if invalidate {
                    o.tree.invalidate();
                }
                let states = names
                    .into_iter()
                    .map(|n| {
                        let s = read_state(o, &n);
                        (n, s)
                    })
                    .collect();
                self.emit(Event::States(states));
            }
            Cmd::Write { name, value } => {
                if self.open.is_none() {
                    return;
                }
                let result = if self.live.is_some() {
                    self.write_live(&name, &value)
                } else {
                    self.write_now(&name, &value)
                };
                if let Err(e) = &result {
                    log::warn!("write {name}: {e}");
                }
                self.emit(Event::Written { name, result });
            }
            Cmd::StartLive {
                packet_size,
                timeout,
            } => match self.start_live(packet_size, timeout) {
                Ok(()) => self.emit(Event::AcqStarted),
                Err(e) => self.emit(Event::AcqError(e)),
            },
            Cmd::StopLive => {
                if self.stop_live() {
                    self.emit(Event::AcqStopped);
                }
            }
            Cmd::Snapshot {
                packet_size,
                timeout,
            } => {
                let ok = self.snapshot(packet_size, timeout);
                match ok {
                    Ok(ok) => self.emit(Event::SnapshotDone { ok }),
                    Err(e) => self.emit(Event::AcqError(e)),
                }
            }
            Cmd::SetAoi(req) => {
                if self.live.is_some() {
                    return;
                }
                let Some(o) = &self.open else { return };
                let result = crate::aoi::apply(&o.tree, o.camera.device(), &o.meta, req);
                match &result {
                    Ok(line) => self.emit(Event::Log(line.clone())),
                    Err(e) => self.emit(Event::Log(format!("AOI: {e}"))),
                }
                self.emit(Event::Written {
                    name: "Width".into(),
                    result: result.map(|_| ()),
                });
            }
            Cmd::AutoPacketSize => {
                let Some(o) = &self.open else { return };
                let search = aravis_port::PacketSizeSearch {
                    min: 576,
                    max: 9000,
                    inc: 4,
                    exit_early: false,
                };
                match o.camera.auto_packet_size(&search) {
                    Ok(out) => {
                        self.emit(Event::Log(format!(
                            "Packet size {} (was {}){}",
                            out.packet_size,
                            out.previous,
                            if out.test_packets {
                                ", negotiated"
                            } else {
                                "; device sends no test packets, kept"
                            }
                        )));
                        self.emit(Event::PacketSize {
                            size: u32::from(out.packet_size),
                            previous: u32::from(out.previous),
                            negotiated: out.test_packets,
                        });
                    }
                    Err(e) => self.emit(Event::Log(format!("Packet size search failed: {e}"))),
                }
            }
            Cmd::FileDownload { name, path } => self.file_op(FileOp::Download, name, path),
            Cmd::FileUpload { name, path } => self.file_op(FileOp::Upload, name, path),
            Cmd::SaveConfig { path } => self.config_op(ConfigOp::Save, path),
            Cmd::LoadConfig { path } => self.config_op(ConfigOp::Load, path),
            Cmd::Shutdown => {}
        }
    }

    fn emit_file_access_info(&self) {
        let Some(o) = &self.open else { return };
        let mut cam = device_cam(o);
        let supported = crate::file_access::supported(&mut cam);
        let entries = if supported {
            crate::file_access::entries(&mut cam)
        } else {
            Vec::new()
        };
        log::info!(
            "FileAccess {}: {}",
            if supported {
                "supported"
            } else {
                "not supported"
            },
            crate::file_access::describe_support(&mut cam)
        );
        self.emit(Event::FileAccessInfo { supported, entries });
    }

    /// Precondition shared by file and configuration commands.
    fn idle_device(&self) -> Result<&Open, String> {
        if self.live.is_some() {
            return Err("stop the live image first".into());
        }
        self.open.as_ref().ok_or_else(|| "no device open".into())
    }

    fn file_op(&mut self, op: FileOp, name: String, path: PathBuf) {
        let result = self.idle_device().and_then(|o| {
            let mut cam = device_cam(o);
            match op {
                FileOp::Download => {
                    let data = crate::file_access::download(&mut cam, &name)?;
                    std::fs::write(&path, &data).map_err(|e| format!("{}: {e}", path.display()))?;
                    Ok(format!(
                        "Downloaded {name} ({} bytes) to {}",
                        data.len(),
                        path.display()
                    ))
                }
                FileOp::Upload => {
                    let data =
                        std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                    crate::file_access::upload(&mut cam, &name, &data)?;
                    o.tree.invalidate();
                    Ok(format!(
                        "Uploaded {} ({} bytes) as {name}",
                        path.display(),
                        data.len()
                    ))
                }
            }
        });
        let changed = op == FileOp::Upload && result.is_ok();
        self.emit(Event::FileDone {
            op,
            name,
            path,
            result,
        });
        if changed {
            self.emit(Event::FeaturesChanged);
        }
    }

    fn config_op(&mut self, op: ConfigOp, path: PathBuf) {
        let result = self.idle_device().and_then(|o| {
            let mut cam = device_cam(o);
            match op {
                ConfigOp::Save => crate::config::save_file(&mut cam, &path, Some(&o.label)),
                ConfigOp::Load => {
                    let r = crate::config::load_file(&mut cam, &path);
                    o.tree.invalidate();
                    r
                }
            }
        });
        let (source, log, result) = match result {
            Ok(r) => {
                let what = match r.source {
                    crate::config::ConfigSource::UserSetCurrent => "UserSetCurrent",
                    crate::config::ConfigSource::FeatureBag => "feature bag",
                };
                let line = match op {
                    ConfigOp::Save => format!("Save Configuration in {} ({what})", path.display()),
                    ConfigOp::Load => format!(
                        "Load Configuration from {} ({what}){}",
                        path.display(),
                        if r.verified { "" } else { "; see warnings" }
                    ),
                };
                (Some(r.source), r.log, Ok(line))
            }
            Err(e) => (None, Vec::new(), Err(e)),
        };
        // Even a failed load may have written part of the configuration.
        let changed = op == ConfigOp::Load && self.idle_device().is_ok();
        self.emit(Event::ConfigDone {
            op,
            path,
            source,
            result,
            log,
        });
        if changed {
            self.emit(Event::FeaturesChanged);
        }
    }

    fn has_feature(&self, name: &str) -> bool {
        self.open
            .as_ref()
            .is_some_and(|o| o.meta.get(name).is_some())
    }

    fn write_now(&self, name: &str, value: &Value) -> Result<(), String> {
        let o = self.open.as_ref().ok_or("no device open")?;
        let result = o.tree.write(o.camera.device(), name, value);
        // Dependent values (and everything after UserSetLoad) may have changed.
        o.tree.invalidate();
        result
    }

    fn payload_size(&self) -> Option<i64> {
        let o = self.open.as_ref()?;
        match o
            .tree
            .read(o.camera.device(), "PayloadSize", ValueKind::Int)
        {
            Ok(Value::Int(v)) => Some(v),
            _ => None,
        }
    }

    /// A write while streaming. Features whose `pIsLocked` depends on `TLParamsLocked` are
    /// written with the stream stopped and then restarted: the device either rejects them while
    /// acquiring or (live C6) accepts them but only applies them at the next AcquisitionStart
    /// (aravis-port `GenApiTree::lock_depends_on` docs). Every other write goes straight through
    /// and restarts the stream only if it changed PayloadSize or is a layout feature.
    fn write_live(&mut self, name: &str, value: &Value) -> Result<(), String> {
        let o = self.open.as_ref().ok_or("no device open")?;
        if o.stream_locked.contains(name) {
            return self
                .restart_around(name, "locked while streaming", |w| w.write_now(name, value));
        }
        self.write_now(name, value)?;
        let before = self.live.as_ref().and_then(|l| l.payload);
        let after = self.payload_size();
        let reason = if after != before {
            Some(format!(
                "PayloadSize {} → {}",
                before.map_or("?".into(), |v| v.to_string()),
                after.map_or("?".into(), |v| v.to_string())
            ))
        } else if LAYOUT_FEATURES.contains(&name) {
            Some("frame layout".to_string())
        } else {
            None
        };
        if let Some(reason) = reason {
            self.restart_around(name, &reason, |_| Ok(()))?;
        }
        Ok(())
    }

    /// Stop the stream, run `f`, start the stream again with the same parameters.
    fn restart_around(
        &mut self,
        name: &str,
        reason: &str,
        f: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some((packet_size, timeout)) = self.live.as_ref().map(|l| (l.packet_size, l.timeout))
        else {
            return f(self);
        };
        self.stop_live();
        let result = f(self);
        match self.start_live(packet_size, timeout) {
            Ok(()) => self.emit(Event::StreamRestarted {
                feature: name.to_string(),
                reason: reason.to_string(),
            }),
            Err(e) => {
                self.emit(Event::AcqStopped);
                self.emit(Event::AcqError(format!(
                    "restarting the stream after writing {name}: {e}"
                )));
            }
        }
        result
    }

    fn write_quiet(&self, name: &str, value: Value) {
        if let Some(o) = &self.open {
            if o.meta.get(name).is_some() {
                if let Err(e) = o.tree.write(o.camera.device(), name, &value) {
                    log::debug!("{name}: {e}");
                }
            }
        }
    }

    fn read_enum(&self, name: &str) -> Option<String> {
        let o = self.open.as_ref()?;
        match o.tree.read(o.camera.device(), name, ValueKind::Enum) {
            Ok(Value::Enum(s)) => Some(s),
            _ => None,
        }
    }

    /// Start order: ResetSequencerSensor, TLParamsLocked=1, start.
    fn start_live(&mut self, packet_size: Option<u16>, timeout: Duration) -> Result<(), String> {
        if self.live.is_some() {
            return Ok(());
        }
        if self.open.is_none() {
            return Err("no device open".into());
        }
        if self.has_feature("ResetSequencerSensor") {
            self.write_quiet("ResetSequencerSensor", Value::Command);
        }
        let (layout, source, norming) = {
            let o = self.open.as_ref().expect("checked");
            let (l, s) = crate::layout_params::build_layout(&o.tree, o.camera.device(), &o.meta);
            let n = crate::layout_params::build_norming(&o.tree, o.camera.device(), &o.meta, &l);
            (l, s, n)
        };
        self.emit(Event::Log(format!(
            "Layout ({source:?}): {}",
            layout
                .parts
                .iter()
                .map(|p| p.label())
                .collect::<Vec<_>>()
                .join(", ")
        )));
        let payload = self.payload_size();
        self.write_quiet("TLParamsLocked", Value::Int(1));
        let o = self.open.as_ref().expect("checked");
        let explicit_packet = packet_size.is_some();
        let packet_size =
            packet_size.unwrap_or_else(|| o.camera.stream_packet_size().unwrap_or(1500));
        let cfg = aravis_port::StreamConfig {
            packet_size,
            ..Default::default()
        };
        let (handle, pool) = o
            .camera
            .start_stream_channel_with_config(cfg)
            .map_err(|e| {
                self.write_quiet("TLParamsLocked", Value::Int(0));
                e.to_string()
            })?;
        o.tree.invalidate();
        {
            let mut s = self.stats.lock().expect("stats poisoned");
            *s = AcqStats {
                running: true,
                ..Default::default()
            };
        }
        let receiver = Receiver::spawn(
            pool,
            self.frames.clone(),
            self.stats.clone(),
            timeout,
            self.wake.clone(),
            crate::acquisition::Expected {
                layout: std::sync::Arc::new(layout),
                norming: norming.into(),
            },
        );
        self.live = Some(Live {
            handle,
            receiver,
            packet_size: explicit_packet.then_some(packet_size),
            timeout,
            payload,
        });
        Ok(())
    }

    /// Stop: receive thread, AcquisitionStop (via stop_stream), TLParamsLocked=0.
    fn stop_live(&mut self) -> bool {
        let Some(live) = self.live.take() else {
            return false;
        };
        live.receiver.stop();
        if let Some(o) = &self.open {
            let _ = o.camera.stop_stream(live.handle);
        }
        self.write_quiet("TLParamsLocked", Value::Int(0));
        if let Some(o) = &self.open {
            o.tree.invalidate();
        }
        self.stats.lock().expect("stats poisoned").running = false;
        true
    }

    fn snapshot(&mut self, packet_size: Option<u16>, timeout: Duration) -> Result<bool, String> {
        if self.live.is_some() {
            return Err("stop the live image first".into());
        }
        // Not for area-scan sensors in WARP / rolling-shutter modes.
        let warp = self.read_enum("DeviceScanType").as_deref() == Some("Areascan")
            && (self
                .read_enum("SensorReadoutMode")
                .is_some_and(|m| m != "Standard")
                || self
                    .read_enum("SensorSpeedMode")
                    .is_some_and(|m| m != "Standard"));
        let old_mode = if warp {
            None
        } else {
            self.read_enum("AcquisitionMode")
        };
        if old_mode.is_some() {
            self.write_quiet("AcquisitionMode", Value::Enum("SingleFrame".into()));
        }
        let seq0 = self.frames.seq();
        let started = self.start_live(packet_size, timeout);
        let mut ok = false;
        if started.is_ok() {
            let deadline = std::time::Instant::now() + timeout;
            while std::time::Instant::now() < deadline {
                if self.frames.seq() != seq0 {
                    ok = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.stop_live();
        }
        if let Some(m) = old_mode {
            self.write_quiet("AcquisitionMode", Value::Enum(m));
        }
        started.map(|()| ok)
    }

    fn update_stream_stats(&mut self) {
        if let Some(live) = &self.live {
            let st = live.handle.statistics();
            self.stats.lock().expect("stats poisoned").stream = Some(st);
        }
    }

    fn open(&mut self, target: OpenTarget) -> Result<Session, String> {
        #[cfg(feature = "fake")]
        let mut fake = None;
        let (camera, info, dev_addr) = match target {
            OpenTarget::Device(d) => {
                let cam = Camera::new(&d).map_err(|e| e.to_string())?;
                let addr = SocketAddrV4::new(d.current_ip, crate::force_ip::GVCP_PORT);
                (cam, info_from_discovery(&d), addr)
            }
            OpenTarget::Addr(addr) => {
                let cam = Camera::connect_addr(addr).map_err(|e| e.to_string())?;
                let info = DeviceInfo {
                    vendor: String::new(),
                    model: String::new(),
                    serial: String::new(),
                    version: String::new(),
                    mac: String::new(),
                    ip: addr.ip().to_string(),
                    key: addr.ip().to_string(),
                };
                (cam, info, addr)
            }
            #[cfg(feature = "fake")]
            OpenTarget::Fake => {
                let cfg = aravis_port_fakecamera::FakeCameraConfig::default();
                let f = aravis_port_fakecamera::FakeCamera::start(cfg.clone())
                    .map_err(|e| e.to_string())?;
                let cam = Camera::connect_addr(f.local_addr()).map_err(|e| e.to_string())?;
                let info = DeviceInfo {
                    vendor: cfg.manufacturer,
                    model: cfg.model,
                    serial: cfg.serial,
                    version: cfg.version,
                    mac: cfg.mac.to_string(),
                    ip: f.local_addr().to_string(),
                    key: "fake".into(),
                };
                let addr = f.local_addr();
                fake = Some(f);
                (cam, info, addr)
            }
            #[cfg(not(feature = "fake"))]
            OpenTarget::Fake => return Err("built without the `fake` feature".into()),
        };
        let xml: Arc<str> = Arc::from(camera.genicam_xml());
        let meta = Arc::new(GenicamMeta::parse(&xml).map_err(|e| e.to_string())?);
        let tree = AppTree::parse(&xml)?;
        let mut info = info;
        fill_from_bootstrap(&camera, &mut info);
        enable_multipart(&camera);
        let events = self.start_events(&camera, dev_addr);
        let label = [&info.vendor, &info.model, &info.serial]
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(" -- ");
        let stream_locked: Arc<HashSet<String>> = Arc::new(
            meta.names()
                .filter(|n| meta.get(n).is_some_and(|m| m.kind != "Category"))
                .filter(|n| camera.lock_depends_on(n, "TLParamsLocked").unwrap_or(false))
                .map(str::to_string)
                .collect(),
        );
        let session = Session {
            info,
            meta: meta.clone(),
            xml,
            legacy_register_access: tree.legacy,
            stream_locked: stream_locked.clone(),
        };
        self.open = Some(Open {
            camera,
            tree,
            meta,
            stream_locked,
            label,
            lost_reported: false,
            events,
            #[cfg(feature = "fake")]
            _fake: fake,
        });
        Ok(session)
    }

    /// Point message channel 0 at a local listener, so device events arrive from the start.
    /// Devices without a message channel (`N_MESSAGE_CHANNELS` = 0) get none.
    fn start_events(
        &self,
        camera: &Camera,
        dev_addr: SocketAddrV4,
    ) -> Option<crate::events::EventListener> {
        use crate::events::{EventListener, MCDA, MCP, MCTT};
        const N_MESSAGE_CHANNELS: u32 = 0x0900;
        let dev = camera.device();
        match dev.read_register(N_MESSAGE_CHANNELS) {
            Ok(n) if n > 0 => {}
            Ok(_) => {
                log::info!("device has no message channel; device events off");
                return None;
            }
            Err(e) => {
                log::info!("message channel count not readable ({e}); device events off");
                return None;
            }
        }
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        let listener = match EventListener::start(dev_addr.into(), move |e| {
            let _ = tx.send(Event::Device(e));
            wake();
        }) {
            Ok(l) => l,
            Err(e) => {
                self.emit(Event::Log(format!("device events: listener failed: {e}")));
                return None;
            }
        };
        let std::net::IpAddr::V4(ip) = listener.local.ip() else {
            return None;
        };
        let setup = dev
            .write_register(MCDA, u32::from(ip))
            .and_then(|()| dev.write_register(MCTT, 300))
            .and_then(|()| dev.write_register(MCP, u32::from(listener.local.port())));
        match setup {
            Ok(()) => {
                log::info!("device events on {}", listener.local);
                Some(listener)
            }
            Err(e) => {
                self.emit(Event::Log(format!(
                    "device events: message channel setup failed: {e}"
                )));
                None
            }
        }
    }

    fn close(&mut self) {
        self.stop_live();
        if let Some(o) = &mut self.open {
            if o.events.take().is_some() && !o.lost_reported {
                // Stop the device sending to a port that is about to close.
                let _ = o.camera.device().write_register(crate::events::MCP, 0);
            }
        }
        // Dropping the Camera releases control-channel privilege.
        self.open = None;
        self.frames.clear();
    }
}

/// Switch GVSP multi-part on when the device supports it:
/// GevSCC0 (0x0D20) capability bit 0x40 → set bit 0x40 in GevSCCFG0 (0x0D24).
fn enable_multipart(camera: &Camera) {
    const SCC0: u32 = 0x0D20;
    const SCCFG0: u32 = 0x0D24;
    const MP: u32 = 0x40;
    let dev = camera.device();
    if let (Ok(cap), Ok(cfg)) = (dev.read_register(SCC0), dev.read_register(SCCFG0)) {
        if cap & MP != 0 && cfg & MP == 0 {
            match dev.write_register(SCCFG0, cfg | MP) {
                Ok(()) => log::info!("GVSP multi-part enabled"),
                Err(e) => log::warn!("enabling multi-part failed: {e}"),
            }
        }
    }
}

/// Fill missing identity fields from the GigE Vision bootstrap registers (direct-address
/// connects have no discovery ack; vendor XMLs don't always carry Device* features).
fn fill_from_bootstrap(camera: &Camera, info: &mut DeviceInfo) {
    use aravis_port::core::bootstrap::offset as o;
    let dev = camera.device();
    let text = |addr: u32, len: usize| {
        dev.read_memory(addr, len)
            .map(|b| {
                let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                String::from_utf8_lossy(&b[..end]).trim().to_string()
            })
            .unwrap_or_default()
    };
    for (field, addr, len) in [
        (
            &mut info.vendor,
            o::MANUFACTURER_NAME,
            o::MANUFACTURER_NAME_LEN,
        ),
        (&mut info.model, o::MODEL_NAME, o::MODEL_NAME_LEN),
        (&mut info.version, o::DEVICE_VERSION, o::DEVICE_VERSION_LEN),
        (&mut info.serial, o::SERIAL_NUMBER, o::SERIAL_NUMBER_LEN),
    ] {
        if field.is_empty() {
            *field = text(addr, len);
        }
    }
    if info.mac.is_empty() {
        if let (Ok(hi), Ok(lo)) = (
            dev.read_register(o::MAC_HIGH),
            dev.read_register(o::MAC_LOW),
        ) {
            let b = [
                (hi >> 8) as u8,
                hi as u8,
                (lo >> 24) as u8,
                (lo >> 16) as u8,
                (lo >> 8) as u8,
                lo as u8,
            ];
            info.mac = b
                .iter()
                .map(|x| format!("{x:02x}"))
                .collect::<Vec<_>>()
                .join(":");
        }
    }
}

fn info_from_discovery(d: &DiscoveredDevice) -> DeviceInfo {
    DeviceInfo {
        vendor: d.manufacturer.clone(),
        model: d.model.clone(),
        serial: d.serial.clone(),
        version: d.version.clone(),
        mac: d.mac.to_string(),
        ip: d.current_ip.to_string(),
        key: d.id.clone(),
    }
}

fn read_state(o: &Open, name: &str) -> FeatureState {
    let kind = o
        .meta
        .get(name)
        .map(|m| ValueKind::of(&m.kind))
        .unwrap_or(ValueKind::Other);
    let info = o.tree.info(o.camera.device(), name).ok();
    let readable = o.meta.access_mode(name) != "WO" && info.as_ref().is_none_or(|i| i.available);
    let (value, error) = if readable {
        match o.tree.read(o.camera.device(), name, kind) {
            Ok(v) => (v, None),
            Err(e) => (Value::None, Some(e)),
        }
    } else if kind == ValueKind::Command {
        (Value::Command, None)
    } else {
        (Value::None, None)
    };
    FeatureState { value, info, error }
}
