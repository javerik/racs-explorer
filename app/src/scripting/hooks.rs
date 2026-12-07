//! Host side of `rx.on` (#12): forwards every [`AppHook`] to the scripts that subscribed to it, and
//! parks actions until the scripts with a matching `before_*` hook allowed them. The GUI never waits.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rx_script::api::hooks::{HooksApi, REQUEST};
use rx_script::hooks::{Decision, Latest, VetoQueue};
use rx_script::{ApiModule, HookDoc, HookEvent, HostRequest, HostValue, ScriptId, ScriptState};

use crate::actions::{AppAction, AppHook};
use crate::app::ExplorerApp;

/// Hooks of which a script only gets the latest event, at a limited rate.
const COALESCED: [&str; 2] = ["frame_shown", "frame"];

const BEFORE_ACTION: &str = "before_action";

/// (name, when)
const VETO_HOOKS: [(&str, &str); 4] = [
    (
        "before_feature_write",
        "A feature is about to be written or executed.",
    ),
    (
        "before_stream_start",
        "The live image or a snapshot is about to start.",
    ),
    ("before_file_save", "A file is about to be saved."),
    (BEFORE_ACTION, "Any action is about to run."),
];

/// Every hook and what its event contains.
pub fn hook_docs() -> Vec<HookDoc> {
    let doc = |name: &str, payload: String| HookDoc {
        name: name.into(),
        payload,
    };
    // Scripts subscribe after the first frame, so they never see `app_started`.
    let mut hooks: Vec<HookDoc> = AppHook::REFERENCE
        .iter()
        .filter(|e| e.name != "app_started")
        .map(|e| {
            let params: Vec<_> = e.params.iter().map(|(n, t)| format!("{n}: {t}")).collect();
            doc(e.name, format!("{{{}}} {}", params.join(", "), e.doc))
        })
        .collect();
    hooks.extend(VETO_HOOKS.map(|(name, when)| {
        let cancel = "Return false and a reason to cancel it.";
        doc(
            name,
            format!("{{action: string, params: table}} {when} {cancel}"),
        )
    }));
    hooks.push(doc(
        "ui_event",
        "Something happened to a widget of this script.".into(),
    ));
    hooks
}

/// The markdown reference (`docs/scripting/hooks.md`).
pub fn hook_markdown() -> String {
    let mut out = String::from(
        "# Script hooks\n\n\
         Every hook is available to `rx.on`, `rx.once` and `rx.hooks`. The `before_*` hooks can\n\
         cancel the action by returning `false` and a reason; the other hooks only report. Events\n\
         arrive while the script sleeps and after its main chunk returned. See the\n\
         [scripting guide](guide.md#hooks-and-events).\n\n\
         | Hook | Event payload |\n| --- | --- |\n",
    );
    for hook in hook_docs() {
        let payload = hook.payload.replace('|', "\\|").replace('\n', " ");
        out.push_str(&format!("| `{}` | {} |\n", hook.name, payload));
    }
    out
}

/// The `rx_script::ApiModule`s of this namespace.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    vec![Arc::new(HooksApi { hooks: hook_docs() })]
}

/// This namespace's part of [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    /// Connected to the app's hooks while a script has subscriptions.
    bus: Option<Receiver<AppHook>>,
    subscribed: HashMap<ScriptId, HashSet<String>>,
    latest: HashMap<(ScriptId, String), Latest>,
    parked: VetoQueue<AppAction>,
    /// Actions that run now have been through `parked`.
    releasing: bool,
}

impl State {
    /// Actions wait for the answer of scripts.
    pub fn is_deciding(&self) -> bool {
        self.parked.deadline().is_some()
    }

    fn subscribers(&self, hook: &str) -> Vec<ScriptId> {
        self.subscribed
            .iter()
            .filter(|(_, names)| names.contains(hook))
            .map(|(id, _)| *id)
            .collect()
    }
}

/// Answers a request of this namespace.
pub fn handle(app: &mut ExplorerApp, _ctx: &egui::Context, req: HostRequest) {
    let script = req.script;
    let state = &mut app.scripting.hooks;
    match (req.op.as_str(), req.args.as_slice()) {
        ("subscribe", [HostValue::Str(name)]) => {
            let names = state.subscribed.entry(script).or_default();
            names.insert(name.clone());
            state.bus.get_or_insert_with(|| app.hooks.subscribe());
        }
        ("unsubscribe", [HostValue::Str(name)]) => {
            if let Some(names) = state.subscribed.get_mut(&script) {
                names.remove(name);
            }
            state.latest.remove(&(script, name.clone()));
        }
        ("veto_reply", [HostValue::Int(id), HostValue::Bool(allow), reason]) => {
            let veto = (!allow).then(|| match reason {
                HostValue::Str(reason) => reason.clone(),
                _ => String::new(),
            });
            state.parked.answer(*id, script, veto);
        }
        _ => return req.unsupported(),
    }
    req.reply.ok(vec![]);
}

/// Once per frame: runs or drops the parked actions that are decided.
pub fn tick(app: &mut ExplorerApp, ctx: &egui::Context) {
    let host = &mut app.scripting;
    let running: HashSet<ScriptId> = host
        .scripts
        .iter()
        .filter(|s| s.state() == ScriptState::Running)
        .map(|s| s.info().id)
        .collect();
    let State {
        subscribed,
        latest,
        parked,
        ..
    } = &mut host.hooks;
    latest.retain(|(id, _), _| running.contains(id));
    subscribed.retain(|id, _| {
        let keep = running.contains(id);
        if !keep {
            parked.forget(*id);
        }
        keep
    });
    if host.hooks.subscribed.values().all(HashSet::is_empty) {
        host.hooks.bus = None;
    }

    while let Some(decision) = app.scripting.hooks.parked.next(Instant::now()) {
        match decision {
            Decision::Run { item, unresponsive } => {
                for id in unresponsive {
                    let name = script_name(app, id);
                    app.log_line(format!(
                        "Script {name} did not answer before_* hooks in time, three times in a row"
                    ));
                }
                let name = item.name();
                app.scripting.hooks.releasing = true;
                let result = app.dispatch(ctx, item);
                app.scripting.hooks.releasing = false;
                if let Err(e) = result {
                    log::warn!("{name}: {e}");
                }
                // The next action works on the image this one opened.
                app.refresh_image(ctx, true);
            }
            Decision::Vetoed {
                item,
                script,
                reason,
            } => {
                let (script, name) = (script_name(app, script), item.name());
                app.log_line(format!("Script {script} cancelled {name}: {reason}"));
            }
        }
    }
    if let Some(deadline) = app.scripting.hooks.parked.deadline() {
        ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
    }
}

fn script_name(app: &ExplorerApp, id: ScriptId) -> String {
    let script = app.scripting.script(id);
    script.map_or_else(|| id.to_string(), |s| s.info().name.clone())
}

/// Sends an event to one script, whether it subscribed or not. Frame events wait for [`forward`].
/// False if the script ended or is too far behind.
pub fn deliver_to(app: &mut ExplorerApp, script: ScriptId, event: HookEvent) -> bool {
    let host = &mut app.scripting;
    if COALESCED.contains(&event.name.as_str()) {
        let key = (script, event.name.clone());
        host.hooks.latest.entry(key).or_default().push(event);
        return true;
    }
    host.script(script).is_some_and(|s| s.deliver(event))
}

/// At the end of a frame: sends the scripts what happened. Returns when to call it again if events
/// are held back.
pub fn forward(app: &mut ExplorerApp) -> Option<Duration> {
    let bus = app.scripting.hooks.bus.as_ref();
    let hooks: Vec<AppHook> = bus.map_or_else(Vec::new, |bus| bus.try_iter().collect());
    for hook in hooks {
        let scripts = app.scripting.hooks.subscribers(hook.name());
        if scripts.is_empty() {
            continue;
        }
        let event = HookEvent {
            name: hook.name().into(),
            payload: params(&hook),
        };
        for script in scripts {
            deliver_to(app, script, event.clone());
        }
    }

    let every = Duration::from_secs(1) / app.state.prefs.script_frame_rate.max(1);
    let now = Instant::now();
    let host = &mut app.scripting;
    let mut held_back = false;
    for ((id, _), latest) in &mut host.hooks.latest {
        let Some(script) = host.scripts.iter().find(|s| s.info().id == *id) else {
            continue;
        };
        if let Some(event) = latest.take(now, every, script.queued() > 0) {
            script.deliver(event);
        }
        held_back |= latest.is_waiting();
    }
    held_back.then_some(every)
}

/// The `params` of an action or hook as a table.
fn params(value: &impl serde::Serialize) -> HostValue {
    serde_json::to_value(value)
        .ok()
        .and_then(|mut v| serde_json::from_value(v.get_mut("params")?.take()).ok())
        .unwrap_or(HostValue::List(vec![]))
}

/// The hook for this kind of action, besides `before_action`.
fn veto_hook(action: &AppAction) -> Option<&'static str> {
    use AppAction::*;
    Some(match action {
        WriteFeature { .. } | ExecuteFeature { .. } => "before_feature_write",
        StartLive | Snapshot => "before_stream_start",
        SaveTiff { .. }
        | SaveGendc { .. }
        | ExportImage { .. }
        | ExportProfile { .. }
        | SaveConfig { .. } => "before_file_save",
        _ => return None,
    })
}

/// Gives the action back if it can run now. Otherwise it is parked and scripts are asked; [`tick`]
/// runs it later.
pub fn ask_scripts(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    action: AppAction,
) -> Option<AppAction> {
    let state = &mut app.scripting.hooks;
    if state.releasing || state.subscribed.is_empty() {
        return Some(action);
    }
    let mut asked: Vec<(ScriptId, &str)> = Vec::new();
    for hook in veto_hook(&action).into_iter().chain([BEFORE_ACTION]) {
        asked.extend(state.subscribers(hook).into_iter().map(|id| (id, hook)));
    }
    if asked.is_empty() {
        return Some(action);
    }
    let payload = BTreeMap::from([
        ("action".to_string(), action.name().into()),
        ("params".to_string(), params(&action)),
    ]);
    let timeout = Duration::from_millis(app.state.prefs.script_veto_ms);
    let scripts: Vec<ScriptId> = asked.iter().map(|(id, _)| *id).collect();
    let requests = state
        .parked
        .park(action, &scripts, Instant::now() + timeout);
    for ((script, hook), request) in asked.into_iter().zip(requests) {
        let mut payload = payload.clone();
        payload.insert(REQUEST.into(), request.into());
        let event = HookEvent {
            name: hook.into(),
            payload: HostValue::Map(payload),
        };
        // A script that does not get the event counts as one that does not answer.
        deliver_to(app, script, event);
    }
    ctx.request_repaint_after(timeout);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::test_rig::ScriptRig;
    use rx_script::AllowAll;

    const COMMITTED_HOOKS: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../docs/scripting/hooks.md"
    ));

    #[test]
    fn hook_reference_is_current() {
        let generated = hook_markdown();
        if std::env::var_os("RX_UPDATE_DOCS").is_some() {
            let path =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/scripting/hooks.md");
            std::fs::write(path, generated).unwrap();
            return;
        }
        assert_eq!(
            COMMITTED_HOOKS, generated,
            "docs/scripting/hooks.md is stale; run `RX_UPDATE_DOCS=1 cargo test -p racs-explorer \
             hook_reference_is_current`"
        );
    }

    #[test]
    fn every_hook_is_documented() {
        let hooks = hook_docs();
        assert!(hooks.iter().any(|hook| hook.name == "frame_shown"));
        assert!(hooks.iter().any(|hook| hook.name == "before_action"));
        assert!(hooks.iter().any(|hook| hook.name == "ui_event"));
        for hook in hooks {
            assert!(!hook.name.is_empty());
            assert!(
                !hook.payload.trim().is_empty(),
                "{} has no payload",
                hook.name
            );
        }
    }
    use serde_json::json;

    const WAIT: Duration = Duration::from_secs(20);

    fn wait(rig: &mut ScriptRig, what: &str, done: impl Fn(&ScriptRig) -> bool) {
        let start = Instant::now();
        while !done(rig) {
            assert!(start.elapsed() < WAIT, "{what}");
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
    }

    /// Starts a script and waits until it printed `ready`.
    fn start(rig: &mut ScriptRig, source: &str) -> ScriptId {
        let id = rig.spawn_with(&format!("{source}\nprint('ready')"), Arc::new(AllowAll));
        wait(rig, "ready", |rig| rig.output_of(id).contains("ready"));
        id
    }

    fn write_width(rig: &mut ScriptRig) {
        let result = rig.dispatch(AppAction::WriteFeature {
            name: "Width".into(),
            value: json!(256),
        });
        assert_eq!(result, Ok(json!({ "parked": true })));
        assert!(!rig.seen.iter().any(|h| h.name() == "action_executed"));
    }

    fn logged(rig: &ScriptRig, text: &str) -> bool {
        rig.app.state.log.iter().any(|line| line.contains(text))
    }

    /// With the fake camera open and no hooks seen yet.
    fn camera_rig() -> ScriptRig {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        rig.seen.clear();
        rig
    }

    #[test]
    fn scripts_get_app_hooks() {
        let mut rig = camera_rig();
        let id = start(
            &mut rig,
            "rx.once('stream_started', function() print('started') end)
             rx.once('frame_shown', function(ev) print('frame', math.type(ev.frame_id)) end)
             rx.once('action_executed', function(ev) print('action', ev.name) end)",
        );
        rig.dispatch(AppAction::StartLive).unwrap();
        assert_eq!(rig.wait_script(id, WAIT), ScriptState::Finished);
        let out = rig.output_of(id);
        for text in ["started", "frame\tinteger", "action\tstart_live"] {
            assert!(out.contains(text), "{out}");
        }
        rig.frame();
        assert!(rig.app.scripting.hooks.bus.is_none());
    }

    #[test]
    fn a_slow_script_gets_the_latest_frame_only() {
        let mut rig = ScriptRig::new();
        let id = start(
            &mut rig,
            "rx.on('frame_shown', function(ev) print('frame ' .. ev.frame_id) rx.sleep(50) end)",
        );
        for frame_id in 1..=2000 {
            rig.app.emit(AppHook::FrameShown { frame_id });
            forward(&mut rig.app);
            assert!(rig.app.scripting.script(id).unwrap().queued() <= 1);
        }
        wait(&mut rig, "last frame", |rig| {
            rig.output_of(id).contains("frame 2000")
        });
        assert!(rig.output_of(id).lines().count() < 100);
    }

    #[test]
    fn allowed_action_runs() {
        let mut rig = camera_rig();
        rig.app.state.prefs.script_veto_ms = 20_000;
        let id = start(
            &mut rig,
            "rx.on('before_feature_write', function(ev)
               print(ev.action, ev.params.name, ev.params.value)
             end)",
        );
        let start = Instant::now();
        write_width(&mut rig);
        rig.wait_hook("feature_written", WAIT);
        assert!(start.elapsed() < Duration::from_secs(10), "no timeout");
        assert!(rig.output_of(id).contains("write_feature\tWidth\t256"));
    }

    #[test]
    fn vetoed_action_is_dropped() {
        let mut rig = camera_rig();
        rig.app.state.prefs.script_veto_ms = 20_000;
        start(
            &mut rig,
            "rx.on('before_action', function() return false, 'locked' end)",
        );
        write_width(&mut rig);
        wait(&mut rig, "veto", |rig| {
            logged(rig, "cancelled write_feature: locked")
        });
        assert!(!rig.app.scripting.hooks.is_deciding());
        assert!(!rig.seen.iter().any(|h| h.name() == "action_executed"));
    }

    #[test]
    fn reads_wait_for_parked_writes() {
        use crate::features::FeatureRequest;
        let mut rig = camera_rig();
        rig.app.state.prefs.script_veto_ms = 20_000;
        start(
            &mut rig,
            "rx.on('before_feature_write', function() rx.sleep(100) end)",
        );
        write_width(&mut rig);
        let read = FeatureRequest::Read(vec!["Width".into()], true);
        rig.app.state.features.requests.push(read);
        rig.frame();
        assert!(!rig.app.state.features.requests.is_empty());
        rig.wait_hook("feature_written", WAIT);
        rig.frame();
        assert!(rig.app.state.features.requests.is_empty());
    }

    #[test]
    fn silent_script_only_delays_the_action() {
        let mut rig = camera_rig();
        start(
            &mut rig,
            "rx.on('before_feature_write', function() while true do end end)",
        );
        for _ in 0..3 {
            assert!(!logged(&rig, "three times in a row"));
            rig.seen.clear();
            let start = Instant::now();
            write_width(&mut rig);
            rig.wait_hook("feature_written", WAIT);
            assert!(start.elapsed() >= Duration::from_millis(200));
        }
        assert!(logged(&rig, "three times in a row"));
    }

    #[test]
    fn exit_is_forwarded() {
        let mut rig = ScriptRig::new();
        let id = start(
            &mut rig,
            "rx.once('app_exiting', function() print('bye') end)",
        );
        eframe::App::on_exit(&mut rig.app);
        rig.wait_script(id, WAIT);
        assert!(rig.output_of(id).contains("bye"));
    }
}
