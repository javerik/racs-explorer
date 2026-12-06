//! Host side of rx.camera (#8).
//!
//! Effects are [`AppAction`]s, so scripts and the GUI behave the same. The camera worker answers one
//! command after the other, so what a script waits for ([`Wait`]) ends with the next matching worker
//! event. Everything but [`Gui`] works without the GUI, through [`CameraHost`].

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use rx_camera::acquisition::AcqStats;
use rx_camera::aravis_port::genicam::Value as Number;
use rx_camera::discovery::NicDiscovery;
use rx_camera::feature_model::{FeatureState, ValueKind};
use rx_camera::genicam_meta::{GenicamMeta, NodeMeta, Visibility};
use rx_camera::worker::{Cmd, ConfigOp, Event, FileOp, Session, WorkerHandle};
use rx_script::api::camera::CameraApi;
use rx_script::{ApiModule, HostRequest, HostValue, ReplySender};
use serde_json::{json, Value as Json};

use crate::actions::{value_to_json, ActionResult, AppAction};
use crate::app::ExplorerApp;
use crate::prefs::Prefs;

const NO_CAMERA: &str = "no camera open";

/// The `rx_script::ApiModule`s of this namespace.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    vec![Arc::new(CameraApi)]
}

/// What the requests need from the application.
pub trait CameraHost {
    fn run(&mut self, action: AppAction) -> ActionResult;
    fn worker(&self) -> &WorkerHandle;
    fn session(&self) -> Option<&Session>;
    fn live(&self) -> bool;
    fn prefs(&mut self) -> &mut Prefs;
    /// A search for cameras is running / a camera is being opened.
    fn discovering(&self) -> bool;
    fn connecting(&self) -> bool;
}

struct Gui<'a> {
    app: &'a mut ExplorerApp,
    ctx: &'a egui::Context,
}

impl CameraHost for Gui<'_> {
    fn run(&mut self, action: AppAction) -> ActionResult {
        self.app.dispatch(self.ctx, action)
    }

    fn worker(&self) -> &WorkerHandle {
        self.app.state.worker()
    }

    fn session(&self) -> Option<&Session> {
        self.app.state.session.as_ref()
    }

    fn live(&self) -> bool {
        self.app.state.live
    }

    fn prefs(&mut self) -> &mut Prefs {
        &mut self.app.state.prefs
    }

    fn discovering(&self) -> bool {
        self.app.discovering()
    }

    fn connecting(&self) -> bool {
        self.app.connecting()
    }
}

/// The worker event a script waits for.
enum Wait {
    Discovered,
    Opened,
    Closed,
    /// Value of a feature.
    Value(String),
    /// Value and description of a feature.
    Info(String, Arc<GenicamMeta>),
    Written(String),
    Started,
    Stopped,
    Snapshot,
    Config(ConfigOp, PathBuf),
    File(FileOp, PathBuf),
}

struct Pending {
    wait: Wait,
    /// Someone else's command of the same kind is still running; its event comes first.
    skip: bool,
    reply: ReplySender,
}

/// This namespace's part of [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    pending: Vec<Pending>,
    /// Answers for the next [`tick`](State::tick), when the application has handled their events too.
    done: Vec<(ReplySender, ActionResult)>,
    /// Files of the open camera; it reports them a moment after it was opened.
    files: Option<Vec<String>>,
    /// Requests that need `files`.
    parked: Vec<HostRequest>,
}

/// Answers a request of this namespace (now, or later from [`tick`]).
pub fn handle(app: &mut ExplorerApp, ctx: &egui::Context, req: HostRequest) {
    let mut state = std::mem::take(&mut app.scripting.camera);
    state.request(&mut Gui { app, ctx }, req);
    app.scripting.camera = state;
}

/// Once per frame.
pub fn tick(app: &mut ExplorerApp, ctx: &egui::Context) {
    let mut state = std::mem::take(&mut app.scripting.camera);
    state.tick(&mut Gui { app, ctx });
    app.scripting.camera = state;
}

/// What becomes of a request.
enum Next {
    Done(Json),
    Wait(Wait),
    Unsupported,
}

impl State {
    pub fn request(&mut self, host: &mut impl CameraHost, req: HostRequest) {
        let needs_files = matches!(req.op.as_str(), "files" | "download" | "upload");
        if needs_files && host.session().is_some() && self.files.is_none() {
            self.parked.push(req);
            return;
        }
        // Before the action starts another one.
        let (discovering, connecting) = (host.discovering(), host.connecting());
        match self.start(host, &req.op, &req.args) {
            Err(e) => answer(req.reply, Err(e)),
            Ok(Next::Done(value)) => answer(req.reply, Ok(value)),
            Ok(Next::Unsupported) => req.unsupported(),
            Ok(Next::Wait(wait)) => {
                let first = |same: fn(&Wait) -> bool| !self.pending.iter().any(|p| same(&p.wait));
                let skip = match wait {
                    Wait::Discovered => discovering && first(|w| matches!(w, Wait::Discovered)),
                    Wait::Opened => connecting && first(|w| matches!(w, Wait::Opened)),
                    _ => false,
                };
                let reply = req.reply;
                self.pending.push(Pending { wait, skip, reply });
            }
        }
    }

    pub fn tick(&mut self, host: &mut impl CameraHost) {
        for (reply, result) in self.done.drain(..) {
            answer(reply, result);
        }
        if self.files.is_some() || host.session().is_none() {
            for req in std::mem::take(&mut self.parked) {
                self.request(host, req);
            }
        }
    }

    fn start(
        &self,
        host: &mut impl CameraHost,
        op: &str,
        args: &[HostValue],
    ) -> Result<Next, String> {
        let value = |i: usize| args.get(i).unwrap_or(&HostValue::Nil);
        let opt_text = |i| match value(i) {
            HostValue::Str(s) => Some(s.clone()),
            _ => None,
        };
        let text = |i| opt_text(i).ok_or_else(|| "expected text".to_string());
        let int = |i| match value(i) {
            HostValue::Int(i) => u64::try_from(*i).ok(),
            _ => None,
        };
        let done = |value: Json| Ok(Next::Done(value));
        match op {
            "discover" => {
                let include_loopback = match value(1) {
                    HostValue::Bool(on) => Some(*on),
                    _ => None,
                };
                let set = |p: &mut Prefs| set_some(&mut p.discovery_timeout_ms, int(0));
                run_with(host, set, AppAction::Discover { include_loopback })?;
                Ok(Next::Wait(Wait::Discovered))
            }
            "open" => {
                let device = text(0)?;
                host.run(match device.as_str() {
                    "fake" => AppAction::ConnectFake,
                    _ => AppAction::Connect { device },
                })?;
                Ok(Next::Wait(Wait::Opened))
            }
            "close" if host.session().is_none() => done(Json::Null),
            "close" => {
                host.run(AppAction::Disconnect)?;
                Ok(Next::Wait(Wait::Closed))
            }
            "is_open" => done(host.session().is_some().into()),
            "is_live" => done(host.live().into()),
            "stats" => done(stats_json(&host.worker().stats())),

            "info" if *value(0) == HostValue::Nil => {
                let s = host.session().ok_or(NO_CAMERA)?;
                done(session_json(s, host.live()))
            }
            "get" | "info" => {
                let name = text(0)?;
                let meta = host.session().ok_or(NO_CAMERA)?.meta.clone();
                if meta.get(&name).is_none() {
                    return Err(format!("the camera has no feature '{name}'"));
                }
                host.worker().send(Cmd::Read {
                    names: vec![name.clone()],
                    invalidate: true,
                });
                Ok(Next::Wait(match op {
                    "get" => Wait::Value(name),
                    _ => Wait::Info(name, meta),
                }))
            }
            "set" => {
                let name = text(0)?;
                let value = serde_json::to_value(value(1)).map_err(|e| e.to_string())?;
                // Also NaN and the infinities.
                if value.is_null() {
                    return Err("the value must be a number, a bool or text".into());
                }
                host.run(AppAction::WriteFeature {
                    name: name.clone(),
                    value,
                })?;
                Ok(Next::Wait(Wait::Written(name)))
            }
            "execute" => {
                let name = text(0)?;
                host.run(AppAction::ExecuteFeature { name: name.clone() })?;
                Ok(Next::Wait(Wait::Written(name)))
            }
            "list" => {
                let meta = &host.session().ok_or(NO_CAMERA)?.meta;
                let category = opt_text(0).unwrap_or_else(|| "Root".into());
                let level = opt_text(1).map_or(Ok(Visibility::Guru), |v| level(&v))?;
                done(list(meta, &category, level, "")?)
            }
            "search" => {
                let meta = &host.session().ok_or(NO_CAMERA)?.meta;
                done(list(meta, "Root", Visibility::Guru, &text(0)?)?)
            }

            "start" => {
                let size = int(0).map(u16::try_from).transpose();
                let size = size.map_err(|e| format!("packet_size: {e}"))?;
                let set = |p: &mut Prefs| {
                    p.override_packet_size |= size.is_some();
                    set_some(&mut p.gev_packet_size, size);
                };
                run_with(host, set, AppAction::StartLive)?;
                Ok(Next::Wait(Wait::Started))
            }
            "stop" if !host.live() => done(Json::Null),
            "stop" => {
                host.run(AppAction::StopLive)?;
                Ok(Next::Wait(Wait::Stopped))
            }
            "snapshot" => {
                let set = |p: &mut Prefs| set_some(&mut p.timeout_ms, int(0));
                run_with(host, set, AppAction::Snapshot)?;
                Ok(Next::Wait(Wait::Snapshot))
            }

            "save_config" | "load_config" => {
                let file = PathBuf::from(text(0)?);
                let path = Some(file.clone());
                let (action, op) = match op {
                    "save_config" => (AppAction::SaveConfig { path }, ConfigOp::Save),
                    _ => (AppAction::LoadConfig { path }, ConfigOp::Load),
                };
                host.run(action)?;
                Ok(Next::Wait(Wait::Config(op, file)))
            }
            "files" => {
                host.session().ok_or(NO_CAMERA)?;
                done(json!(self.files))
            }
            "download" | "upload" => {
                let (entry, file) = (Some(text(0)?), PathBuf::from(text(1)?));
                let path = Some(file.clone());
                let (action, op) = match op {
                    "download" => (AppAction::FileDownload { entry, path }, FileOp::Download),
                    _ => (AppAction::FileUpload { entry, path }, FileOp::Upload),
                };
                host.run(action)?;
                Ok(Next::Wait(Wait::File(op, file)))
            }
            _ => Ok(Next::Unsupported),
        }
    }

    /// Sees every worker event before the application does. True if a script waited for it.
    pub fn on_event(&mut self, ev: &Event) -> bool {
        match ev {
            Event::Discovered(nics) => self.finish(
                |w| matches!(w, Wait::Discovered),
                |_| Ok(devices_json(nics)),
            ),
            Event::Opened(s) => {
                self.files = None;
                self.finish(
                    |w| matches!(w, Wait::Opened),
                    |_| Ok(session_json(s, false)),
                )
            }
            Event::OpenFailed(e) => {
                self.closed();
                self.finish(|w| matches!(w, Wait::Opened), |_| Err(e.clone()))
            }
            Event::Closed => {
                self.closed();
                false
            }
            Event::FileAccessInfo { entries, .. } => {
                self.files = Some(entries.clone());
                false
            }
            Event::States(states) => match states.as_slice() {
                [(name, state)] => self.finish(
                    |w| matches!(w, Wait::Value(n) | Wait::Info(n, _) if n == name),
                    |w| match w {
                        Wait::Info(_, meta) => Ok(info_json(meta, name, state)),
                        _ => match &state.error {
                            Some(e) => Err(e.clone()),
                            None => Ok(value_to_json(&state.value)),
                        },
                    },
                ),
                _ => false,
            },
            Event::Written { name, result } => self.finish(
                |w| matches!(w, Wait::Written(n) if n == name),
                |_| result.clone().map(|()| Json::Null),
            ),
            Event::AcqStarted => self.finish(|w| matches!(w, Wait::Started), |_| Ok(Json::Null)),
            Event::AcqStopped => self.finish(|w| matches!(w, Wait::Stopped), |_| Ok(Json::Null)),
            Event::SnapshotDone { ok } => {
                self.finish(|w| matches!(w, Wait::Snapshot), |_| Ok((*ok).into()))
            }
            Event::AcqError(e) => self.finish(
                |w| matches!(w, Wait::Started | Wait::Snapshot),
                |_| Err(e.clone()),
            ),
            Event::ConfigDone {
                op,
                path,
                result,
                log,
                ..
            } => self.finish(
                |w| matches!(w, Wait::Config(o, p) if o == op && p == path),
                |_| result.clone().map(|_| json!(log)),
            ),
            Event::FileDone {
                op, path, result, ..
            } => self.finish(
                |w| matches!(w, Wait::File(o, p) if o == op && p == path),
                |_| result.clone().map(|_| Json::Null),
            ),
            _ => false,
        }
    }

    /// Answers the first request that waits for this event.
    fn finish(
        &mut self,
        is: impl Fn(&Wait) -> bool,
        result: impl FnOnce(&Wait) -> ActionResult,
    ) -> bool {
        let Some(i) = self.pending.iter().position(|p| is(&p.wait)) else {
            return false;
        };
        if std::mem::take(&mut self.pending[i].skip) {
            return false;
        }
        let p = self.pending.remove(i);
        self.done.push((p.reply, result(&p.wait)));
        true
    }

    /// The worker drops commands without a camera, so nothing else would answer these.
    fn closed(&mut self) {
        self.files = None;
        for p in std::mem::take(&mut self.pending) {
            let result = match p.wait {
                Wait::Discovered | Wait::Opened => {
                    self.pending.push(p);
                    continue;
                }
                Wait::Closed => Ok(Json::Null),
                _ => Err("the camera was closed".into()),
            };
            self.done.push((p.reply, result));
        }
    }
}

fn answer(reply: ReplySender, result: ActionResult) {
    match result {
        Ok(value) => reply.ok(vec![serde_json::from_value(value).unwrap_or_default()]),
        Err(e) => reply.fail(e),
    }
}

fn set_some<T>(target: &mut T, value: Option<T>) {
    if let Some(value) = value {
        *target = value;
    }
}

/// Runs an action with changed preferences; they only last for this call.
fn run_with(
    host: &mut impl CameraHost,
    change: impl FnOnce(&mut Prefs),
    action: AppAction,
) -> ActionResult {
    let before = host.prefs().clone();
    change(host.prefs());
    let result = host.run(action);
    *host.prefs() = before;
    result
}

// --- What scripts see ---

fn devices_json(nics: &[NicDiscovery]) -> Json {
    let found = nics.iter().flat_map(|n| {
        let devices = n.result.as_deref().unwrap_or_default();
        devices.iter().map(|d| {
            json!({
                "id": d.id,
                "vendor": d.manufacturer,
                "model": d.model,
                "serial": d.serial,
                "version": d.version,
                "ip": d.current_ip.to_string(),
                "mac": d.mac.to_string(),
                "nic": n.nic.name,
            })
        })
    });
    found.collect()
}

pub fn session_json(s: &Session, live: bool) -> Json {
    let i = &s.info;
    json!({
        "vendor": i.vendor,
        "model": i.model,
        "serial": i.serial,
        "version": i.version,
        "mac": i.mac,
        "ip": i.ip,
        "key": i.key,
        "live": live,
    })
}

pub fn stats_json(s: &AcqStats) -> Json {
    json!({
        "running": s.running,
        "frames": s.frames,
        "corrupt": s.corrupt,
        "frame_rate": s.frame_rate,
        "bandwidth": s.bandwidth_mib,
    })
}

fn kind_name(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::Int => "integer",
        ValueKind::Float => "float",
        ValueKind::Bool => "boolean",
        ValueKind::Enum => "enumeration",
        ValueKind::Str => "string",
        ValueKind::Command => "command",
        ValueKind::Register => "register",
        ValueKind::Category => "category",
        ValueKind::Other => "other",
    }
}

fn level(name: &str) -> Result<Visibility, String> {
    [Visibility::Beginner, Visibility::Expert, Visibility::Guru]
        .into_iter()
        .find(|v| v.as_str().eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("visibility '{name}' is not Beginner, Expert or Guru"))
}

/// The features below a category with their own category, in document order.
fn walk<'a>(
    meta: &'a GenicamMeta,
    category: &'a NodeMeta,
    seen: &mut HashSet<&'a str>,
    out: &mut Vec<(&'a NodeMeta, &'a str)>,
) {
    for node in category.features.iter().filter_map(|n| meta.get(n)) {
        if !seen.insert(&node.name) {
            continue;
        }
        if node.kind == "Category" {
            walk(meta, node, seen, out);
        } else {
            out.push((node, &category.name));
        }
    }
}

fn feature_json(meta: &GenicamMeta, node: &NodeMeta, category: Option<&str>) -> Json {
    json!({
        "name": node.name,
        "display_name": node.display(),
        "type": kind_name(ValueKind::of(&node.kind)),
        "category": category,
        "visibility": node.visibility.as_str(),
        "access": meta.access_mode(&node.name),
    })
}

/// The features below `category` that are visible at `level` and have `text` in their name.
pub fn list(
    meta: &GenicamMeta,
    category: &str,
    level: Visibility,
    text: &str,
) -> Result<Json, String> {
    let root = meta
        .get(category)
        .filter(|n| n.kind == "Category")
        .ok_or_else(|| format!("the camera has no category '{category}'"))?;
    let mut found = Vec::new();
    walk(meta, root, &mut HashSet::new(), &mut found);
    let text = text.trim().to_lowercase();
    let has_text = |s: &str| s.to_lowercase().contains(&text);
    Ok(found
        .into_iter()
        .filter(|(n, _)| n.visibility.visible_at(level))
        .filter(|(n, _)| has_text(&n.name) || has_text(n.display()))
        .map(|(n, category)| feature_json(meta, n, Some(category)))
        .collect())
}

fn info_json(meta: &GenicamMeta, name: &str, state: &FeatureState) -> Json {
    let Some(node) = meta.get(name) else {
        return Json::Null;
    };
    let mut found = Vec::new();
    if let Some(root) = meta.get("Root") {
        walk(meta, root, &mut HashSet::new(), &mut found);
    }
    let category = found.iter().find(|(n, _)| n.name == name).map(|f| f.1);
    let number = |n: Option<&Number>| match n {
        Some(Number::Int(i)) => json!(i),
        Some(Number::Float(f)) => json!(f),
        None => Json::Null,
    };
    let info = state.info.as_ref();
    let entries = info.and_then(|i| i.entries.as_ref()).map(|entries| {
        let entry = |e: &rx_camera::aravis_port::genicam::EnumEntryState| {
            let meta = node.entries.iter().find(|m| m.name == e.name);
            json!({
                "name": e.name,
                "display_name": meta.map_or(e.name.as_str(), |m| m.display()),
                "value": e.value,
                "available": e.available,
            })
        };
        entries.iter().map(entry).collect::<Json>()
    });
    let mut out = feature_json(meta, node, category);
    out["description"] = json!(node.description.as_ref().or(node.tooltip.as_ref()));
    out["unit"] = json!(info.and_then(|i| i.unit.as_ref()).or(node.unit.as_ref()));
    out["min"] = number(info.and_then(|i| i.min.as_ref()));
    out["max"] = number(info.and_then(|i| i.max.as_ref()));
    out["inc"] = number(info.and_then(|i| i.inc.as_ref()));
    out["entries"] = entries.unwrap_or_default();
    out["available"] = state.available().into();
    out["locked"] = state.locked().into();
    out["value"] = value_to_json(&state.value);
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use aravis_port_fakecamera::{minimal_genicam_xml, FakeCamera, FakeCameraConfig, VendorXml};
    use rx_camera::worker::OpenTarget;
    use rx_script::{DenyAll, ScriptState};

    use super::*;
    use crate::actions::AppHook;
    use crate::scripting::test_rig::ScriptRig;

    const WAIT: Duration = Duration::from_secs(30);

    fn ok(rig: &mut ScriptRig, source: &str) {
        let (state, out) = rig.run(source);
        assert_eq!(state, ScriptState::Finished, "{out}");
    }

    fn with_camera(source: &str) -> ScriptRig {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        ok(&mut rig, source);
        rig
    }

    #[test]
    fn open_and_close() {
        let mut rig = ScriptRig::new();
        ok(
            &mut rig,
            r#"
            local cam = rx.camera
            assert(not cam.is_open())
            local fine, e = pcall(cam.get, "Width")
            assert(not fine and e:find("no camera open"), e)
            local session = cam.open("fake")
            assert(session.key == "fake" and cam.info().serial == session.serial)
            assert(cam.is_open() and not cam.is_live())
            assert(#cam.files() == 0)
            fine, e = pcall(cam.download, "UserSetCurrent", "x.bin")
            assert(not fine and e:find("no file access"), e)
            cam.close()
            assert(not cam.is_open())
            cam.close()
            fine, e = pcall(cam.open, "no such camera")
            assert(not fine and e:find("not found"), e)
            "#,
        );
        assert!(rig.seen.iter().any(|h| h.name() == "device_closed"));
    }

    #[test]
    fn a_failed_open_leaves_no_camera() {
        let mut rig = with_camera(
            r#"
            local fine, e = pcall(rx.camera.open, "127.0.0.99")
            assert(not fine, "nothing there")
            assert(not rx.camera.is_open())
            "#,
        );
        rig.frame();
        assert!(rig.app.state.session.is_none());
    }

    #[test]
    fn features() {
        let rig = with_camera(
            r#"
            local cam = rx.camera
            cam.set("Gain", 7)
            assert(cam.get("Gain") == 7)
            cam.set("ExposureTime", 1500)
            assert(cam.get("ExposureTime") == 1500.0)
            cam.set("ReverseX", true)
            assert(cam.get("ReverseX") == true)
            cam.execute("TriggerSoftware")
            assert(cam.get("TriggerSoftware") == nil)

            local i = cam.info("Gain")
            assert(i.type == "integer" and i.value == 7 and i.access == "RW", i.type)
            assert(i.min and i.max and i.available)
            local format = cam.info("PixelFormat")
            assert(format.type == "enumeration" and #format.entries > 0)
            assert(format.value == cam.get("PixelFormat"))

            local all = cam.list()
            local some = cam.list{category = "Scan3dControl", visibility = "guru"}
            assert(#some > 0 and #some < #all)
            assert(some[1].category == "Scan3dControl")
            assert(not pcall(cam.list, {category = "Gain"}))
            assert(not pcall(cam.list, {visibility = "all"}))
            local found = cam.search("exposuret")
            assert(#found == 1 and found[1].name == "ExposureTime")

            for _, call in ipairs{
                function() cam.get("NoSuchFeature") end,
                function() cam.set("NoSuchFeature", 1) end,
                function() cam.set("Gain", nil) end,
                function() cam.set("Gain", 0/0) end,
                function() cam.set("PixelFormat", "NoSuchFormat") end,
            } do
                local fine, e = pcall(call)
                assert(not fine and #e > 0)
            end
            "#,
        );
        let written = |name: &str| AppHook::FeatureWritten {
            name: name.into(),
            error: None,
        };
        assert!(rig.seen.contains(&written("Gain")));
        assert!(rig.seen.contains(&written("TriggerSoftware")));
        // The feature panel shows it.
        let gain = &rig.app.state.features.states["Gain"];
        assert_eq!(value_to_json(&gain.value), json!(7));
    }

    #[test]
    fn acquisition() {
        let rig = with_camera(
            r#"
            local cam = rx.camera
            assert(cam.snapshot{timeout_ms = 10000} == true)
            assert(not cam.is_live())
            cam.start{packet_size = 1400}
            assert(cam.is_live() and cam.info().live)
            local fine, e = pcall(cam.snapshot)
            assert(not fine and e:find("stop the live image first"), e)
            local deadline = 500
            while cam.stats().frames == 0 and deadline > 0 do
                rx.sleep(10)
                deadline = deadline - 1
            end
            local s = cam.stats()
            assert(s.running and s.frames > 0 and s.corrupt and s.bandwidth)
            cam.stop()
            cam.stop()
            assert(not cam.is_live())
            "#,
        );
        assert!(rig.app.state.shown.is_some());
        let defaults = Prefs::default();
        assert_eq!(rig.app.state.prefs.timeout_ms, defaults.timeout_ms);
        assert!(!rig.app.state.prefs.override_packet_size);
    }

    #[test]
    fn config_round_trip() {
        // The built-in fake camera has nothing to save.
        let xml = String::from_utf8(minimal_genicam_xml(640, 480)).unwrap();
        let gain = r#"<Integer Name="Gain">"#;
        let xml = xml.replace(gain, &format!("{gain}<Streamable>Yes</Streamable>"));
        let fake = FakeCamera::start(FakeCameraConfig {
            genicam_xml: Some(VendorXml::new(xml.into_bytes())),
            ..Default::default()
        })
        .unwrap();
        let mut rig = ScriptRig::new();
        let target = OpenTarget::Addr(fake.local_addr());
        rig.app.state.worker().send(Cmd::Open(target));
        rig.wait_hook("device_opened", WAIT);

        let dir = std::env::temp_dir().join(format!("rx-script-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.cfg");
        let source = format!(
            r#"
            local cam, path = rx.camera, {path:?}
            cam.set("Gain", 42)
            cam.save_config(path)
            cam.set("Gain", 3)
            assert(#cam.load_config(path) == 0)
            assert(cam.get("Gain") == 42)
            local fine, e = pcall(cam.load_config, path .. ".missing")
            assert(not fine and #e > 0)
            "#
        );
        ok(&mut rig, &source);
        assert!(rig
            .seen
            .contains(&AppHook::FileSaved { path: path.clone() }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn writing_needs_permission() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        let source = r#"
            local cam = rx.camera
            assert(cam.get("Gain") and #cam.list() > 0)
            for what, call in pairs{
                ["camera%-write"] = function() cam.set("Gain", 9) end,
                ["camera%-write "] = function() cam.execute("TriggerSoftware") end,
                ["camera%-write:"] = function() cam.load_config("a.cfg") end,
                ["fs%-write"] = function() cam.save_config("a.cfg") end,
                ["camera%-files"] = function() cam.upload("a", "a.bin") end,
                ["camera%-files:"] = function() cam.download("a", "a.bin") end,
            } do
                local fine, e = pcall(call)
                assert(not fine and e:find("permission denied: " .. what:gsub("[ :]$", "")), e)
            end
        "#;
        let id = rig.spawn_with(source, Arc::new(DenyAll));
        let state = rig.wait_script(id, WAIT);
        assert_eq!(state, ScriptState::Finished, "{}", rig.output_of(id));
        assert!(!rig.seen.iter().any(|h| h.name() == "feature_written"));
    }

    #[test]
    fn discovery_on_loopback() {
        let mut rig = ScriptRig::new();
        ok(
            &mut rig,
            r#"
            for _, d in ipairs(rx.camera.discover{timeout_ms = 100, loopback = true}) do
                assert(d.id and d.ip and d.mac and d.nic)
            end
            assert(not pcall(rx.camera.discover, {timeout = 100}))
            "#,
        );
    }

    /// The user's camera opens first; the script still gets the answer to its own request.
    #[test]
    fn open_while_another_camera_opens() {
        let mut rig = ScriptRig::new();
        rig.dispatch(AppAction::ConnectFake).unwrap();
        ok(
            &mut rig,
            r#"assert(not pcall(rx.camera.open, "127.0.0.99"))"#,
        );
        assert!(rig.seen.iter().any(|h| h.name() == "device_opened"));
        assert!(rig.app.state.session.is_none());
    }
}
