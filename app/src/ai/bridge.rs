//! Tool calls of AI agents (#24). MCP server and chat hold an [`AgentBridge`] and call tools from any
//! thread; [`tick`] runs them on the GUI thread, after asking the user where `rx-agent` requires it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rx_agent::{
    approval, call_tool, Approval, PluginDraft, Reply, RunEnd, RunReport, ToolCall, ToolHost,
    ToolResult,
};
use rx_camera::feature_model::FeatureState;
use rx_camera::genicam_meta::Visibility;
use rx_camera::worker::Cmd;
use rx_data::raster::{Line, Point};
use rx_script::api::frame::stats_of_part;
use rx_script::{
    Capability, Denied, Origin, PermissionGate, Registry, ScriptHandle, ScriptId, ScriptInfo,
    ScriptState, SpawnOptions,
};
use serde_json::{json, Value as Json};

use crate::actions::value_to_json;
use crate::app::ExplorerApp;
use crate::scripting::host_camera;
use crate::scripting::permissions::{AppPermissionGate, PROMPT_TIMEOUT};

/// More features than this are listed without values: reading them takes long.
const MAX_FEATURE_VALUES: usize = 100;
const FEATURES_TIMEOUT: Duration = Duration::from_secs(30);
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(5);
/// How often to look for timeouts while something is open.
const POLL: Duration = Duration::from_millis(100);

struct Request {
    client: String,
    /// From the in-app chat, which the user can let run code without asking.
    chat: bool,
    tool: String,
    args: Json,
    reply: Reply,
}

/// Calls tools from any thread. Cheap to clone.
#[derive(Clone)]
pub struct AgentBridge {
    client: String,
    chat: bool,
    requests: Sender<Request>,
    ctx: egui::Context,
}

impl AgentBridge {
    /// The same bridge for another client; the user sees this name.
    pub fn for_client(&self, client: &str) -> Self {
        // Control characters could fake lines of the log.
        let client = client.chars().filter(|c| !c.is_control()).take(40);
        Self {
            client: client.collect(),
            chat: false,
            ..self.clone()
        }
    }

    /// The bridge of the in-app chat: its code runs without asking while the user has turned on
    /// auto-approve. External clients cannot get this, whatever they call themselves.
    pub fn for_chat(&self, client: &str) -> Self {
        Self {
            chat: true,
            ..self.for_client(client)
        }
    }

    /// Queues a call. The result may take as long as the user needs to approve the call, so never
    /// wait for it on the GUI thread. The receiver fails when the app closes.
    pub fn call(&self, tool: &str, args: Json) -> Receiver<ToolResult> {
        let (reply, result) = Reply::new();
        // Fails only after the app is gone; `reply` is dropped with the request.
        let _ = self.requests.send(Request {
            client: self.client.clone(),
            chat: self.chat,
            tool: tool.into(),
            args,
            reply,
        });
        self.ctx.request_repaint();
        result
    }
}

/// Code the user has to look at.
struct Question {
    client: String,
    call: ToolCall,
    reply: Reply,
    asked: Instant,
}

struct Run {
    script: ScriptId,
    client: String,
    reply: Reply,
    timeout: Duration,
    /// Time left; stands still while the user is asked for a permission.
    left: Duration,
    seen: Instant,
    /// Its last output arrives one frame after the end.
    ended: bool,
}

struct FeatureRead {
    /// What the answer lists, without the values.
    list: Json,
    names: Vec<String>,
    reply: Reply,
    asked: Instant,
}

/// The agent part of [`ExplorerApp`].
pub struct State {
    bridge: AgentBridge,
    incoming: Receiver<Request>,
    /// Waiting for the user; the first one is shown.
    questions: Vec<Question>,
    runs: Vec<Run>,
    reads: Vec<FeatureRead>,
    screenshots: Vec<(Instant, Reply)>,
    /// Does not change while the app runs.
    registry: Option<Registry>,
    /// Chat code runs without asking; off at every start. Shared with the gates of running code,
    /// so turning it off stops the automatic permissions at once.
    chat_auto_approve: Arc<AtomicBool>,
    /// Scripts whose `run_lua` answered while their windows or hooks keep them running, with
    /// their client.
    background: Vec<(ScriptId, String)>,
}

impl State {
    pub fn new(ctx: &egui::Context) -> Self {
        let (requests, incoming) = channel();
        Self {
            bridge: AgentBridge {
                client: "agent".into(),
                chat: false,
                requests,
                ctx: ctx.clone(),
            },
            incoming,
            questions: Vec::new(),
            runs: Vec::new(),
            reads: Vec::new(),
            screenshots: Vec::new(),
            registry: None,
            chat_auto_approve: Arc::new(AtomicBool::new(false)),
            background: Vec::new(),
        }
    }

    pub fn chat_auto_approve(&self) -> bool {
        self.chat_auto_approve.load(Ordering::Relaxed)
    }

    pub fn set_chat_auto_approve(&mut self, on: bool) {
        self.chat_auto_approve.store(on, Ordering::Relaxed);
    }

    pub fn bridge(&self) -> &AgentBridge {
        &self.bridge
    }

    /// Feature values the worker read.
    pub fn on_states(&mut self, states: &[(String, FeatureState)]) {
        let same = |r: &FeatureRead| r.names.iter().eq(states.iter().map(|(name, _)| name));
        let Some(i) = self.reads.iter().position(same) else {
            return;
        };
        let mut read = self.reads.remove(i);
        let features = read.list.as_array_mut().into_iter().flatten();
        for (feature, (_, state)) in features.zip(states) {
            feature["value"] = value_to_json(&state.value);
            feature["available"] = state.available().into();
            feature["locked"] = state.locked().into();
            if let Some(error) = &state.error {
                feature["error"] = error.as_str().into();
            }
        }
        read.reply.send(ToolResult::json(&read.list));
    }
}

/// Once per frame, after the scripts' requests and output were handled.
pub fn tick(app: &mut ExplorerApp, ctx: &egui::Context) {
    let requests: Vec<Request> = app.agent.incoming.try_iter().collect();
    for request in requests {
        receive(app, ctx, request);
    }
    ask(app, ctx);
    finish_runs(app, ctx);

    let state = &mut app.agent;
    let offline = app.state.session.is_none();
    state.reads.retain(|r| {
        let waiting = !offline && r.asked.elapsed() < FEATURES_TIMEOUT;
        if !waiting {
            let error = "the camera did not answer";
            r.reply.send(ToolResult::error(error));
        }
        waiting
    });
    state.screenshots.retain(|(asked, reply)| {
        let waiting = asked.elapsed() < SCREENSHOT_TIMEOUT;
        if !waiting {
            // Ignored if the picture arrived.
            let error = "the window is not drawn now (minimised?)";
            reply.send(ToolResult::error(error));
        }
        waiting
    });
    let open = !state.questions.is_empty() || !state.runs.is_empty();
    if open || !state.reads.is_empty() || !state.screenshots.is_empty() {
        ctx.request_repaint_after(POLL);
    }
}

fn receive(app: &mut ExplorerApp, ctx: &egui::Context, request: Request) {
    let Request {
        client,
        chat,
        tool,
        args,
        reply,
    } = request;
    let call = match ToolCall::parse(&tool, args) {
        Ok(call) => call,
        Err(error) => {
            app.log_line(format!("Agent {client}: rejected a call, {error:?}"));
            return reply.send(ToolResult::error(error));
        }
    };
    match approval(&call) {
        Approval::NotNeeded => {
            app.log_line(format!("Agent {client}: {tool}"));
            run(app, ctx, &client, call, reply, false);
        }
        // Nobody can look at the code.
        Approval::Required if app.scripting.headless => {
            if app.state.cli.mcp_grant.is_empty() {
                app.log_line(format!("Agent {client}: {tool} denied"));
                let error = "The code was not run: not allowed in headless mode.";
                return reply.send(ToolResult::error(error));
            }
            app.log_line(format!("Agent {client}: {tool}"));
            run(app, ctx, &client, call, reply, false);
        }
        Approval::Required if chat && app.agent.chat_auto_approve() => {
            app.log_line(format!("Agent {client}: {tool} auto-approved"));
            run(app, ctx, &client, call, reply, true);
        }
        Approval::Required => {
            app.log_line(format!("Agent {client}: {tool}, waiting for approval"));
            app.agent.questions.push(Question {
                client,
                call,
                reply,
                asked: Instant::now(),
            });
        }
    }
}

/// `auto`: the chat's auto-approve let the code run, so its gate allows what that covers.
fn run(
    app: &mut ExplorerApp,
    ctx: &egui::Context,
    client: &str,
    call: ToolCall,
    reply: Reply,
    auto: bool,
) {
    let mut gui = Gui {
        app,
        ctx,
        client,
        auto,
    };
    call_tool(&mut gui, call, reply);
}

/// The permissions of auto-approved chat code: it may operate the camera and the application
/// without asking; files, network and processes are asked for as usual.
struct AutoApproveGate {
    on: Arc<AtomicBool>,
    inner: Arc<dyn PermissionGate>,
}

impl PermissionGate for AutoApproveGate {
    fn check(&self, script: &ScriptInfo, capability: &Capability) -> Result<(), Denied> {
        let covered = matches!(
            capability,
            Capability::CameraWrite | Capability::CameraFiles | Capability::AppControl
        );
        if covered && self.on.load(Ordering::Relaxed) {
            Ok(())
        } else {
            self.inner.check(script, capability)
        }
    }
}

/// Shows the oldest question.
fn ask(app: &mut ExplorerApp, ctx: &egui::Context) {
    let Some(question) = app.agent.questions.first() else {
        return;
    };
    let decision = if question.asked.elapsed() >= PROMPT_TIMEOUT {
        Some(Err("the user did not answer"))
    } else {
        dialog(ctx, question).map(|yes| yes.then_some(()).ok_or("denied by user"))
    };
    if let Some(decision) = decision {
        decide(app, ctx, decision);
    }
}

/// Ends the oldest question.
pub(super) fn decide(app: &mut ExplorerApp, ctx: &egui::Context, decision: Result<(), &str>) {
    let question = app.agent.questions.remove(0);
    let client = question.client;
    match decision {
        Ok(()) => {
            app.log_line(format!("Agent {client}: run_lua approved"));
            run(app, ctx, &client, question.call, question.reply, false);
        }
        Err(reason) => {
            app.log_line(format!("Agent {client}: run_lua not run, {reason}"));
            let error = format!("The code was not run: {reason}.");
            question.reply.send(ToolResult::error(error));
        }
    }
}

fn dialog(ctx: &egui::Context, question: &Question) -> Option<bool> {
    let ToolCall::RunLua { code, .. } = &question.call else {
        return Some(false);
    };
    let mut answer = None;
    egui::Modal::new(egui::Id::unique("agent_approval")).show(ctx, |ui| {
        ui.set_width(640.0);
        ui.heading("Run Agent Code");
        ui.label(format!(
            "The AI agent “{}” wants to run this Lua script:",
            question.client
        ));
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .max_height(ctx.content_rect().height() * 0.6)
            .show(ui, |ui| {
                // Wraps, so that no code hides at the right.
                let mut code = code.as_str();
                let edit = egui::TextEdit::multiline(&mut code).code_editor();
                ui.add(edit.desired_width(f32::INFINITY));
            });
        ui.add_space(4.0);
        ui.weak("It can operate the camera and this application. You are asked for permissions it needs.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Approve").clicked() {
                answer = Some(true);
            }
            let deny = ui.button("Deny");
            if deny.on_hover_text("The agent gets an error").clicked() {
                answer = Some(false);
            }
        });
    });
    answer
}

/// Answers the calls whose scripts ended, and stops those that take too long.
fn finish_runs(app: &mut ExplorerApp, ctx: &egui::Context) {
    let now = Instant::now();
    for mut run in std::mem::take(&mut app.agent.runs) {
        let host = &app.scripting;
        if !host.permissions.is_asking(run.script) {
            run.left = run.left.saturating_sub(now - run.seen);
        }
        run.seen = now;
        let state = host.state(run.script);
        // Its last line ran; windows or hooks keep it alive. The agent need not wait for them.
        let background = host
            .script(run.script)
            .is_some_and(ScriptHandle::waits_for_events);
        let end = match state {
            Some(ScriptState::Running) if !background && run.left.is_zero() => {
                RunEnd::TimedOut(run.timeout)
            }
            Some(ScriptState::Running) if !background => {
                app.agent.runs.push(run);
                continue;
            }
            // Output arrives one frame late.
            _ if !run.ended => {
                run.ended = true;
                app.agent.runs.push(run);
                ctx.request_repaint();
                continue;
            }
            Some(ScriptState::Running) => RunEnd::Background(run.script.0),
            Some(ScriptState::Finished) => RunEnd::Finished,
            Some(ScriptState::Failed(error)) => RunEnd::Failed(error),
            Some(ScriptState::Stopped) | None => RunEnd::Stopped,
        };
        let output = host.output.iter().filter(|o| o.script == run.script);
        let report = RunReport {
            output: output.cloned().collect(),
            returned: host
                .script(run.script)
                .map_or_else(Vec::new, |s| s.returned()),
            end,
        };
        let how = match &report.end {
            RunEnd::Background(_) => {
                let line = format!("run_lua runs on in the background as script {}", run.script);
                app.log_line(format!("Agent {}: {line}", run.client));
                run.reply.send(report.into_result());
                app.agent.background.push((run.script, run.client));
                continue;
            }
            RunEnd::Finished => "finished",
            RunEnd::Failed(_) => "failed",
            RunEnd::Stopped => "stopped",
            RunEnd::TimedOut(_) => "stopped after its timeout",
        };
        // Dropping the handle stops the script.
        let scripts = &mut app.scripting.scripts;
        scripts.retain(|s| s.info().id != run.script);
        app.log_line(format!("Agent {}: run_lua {how}", run.client));
        run.reply.send(report.into_result());
    }
    // Forgets background scripts that ended.
    let host = &mut app.scripting;
    let ended: Vec<ScriptId> = app
        .agent
        .background
        .iter()
        .map(|(id, _)| *id)
        .filter(|&id| host.state(id) != Some(ScriptState::Running))
        .collect();
    app.agent.background.retain(|(id, _)| !ended.contains(id));
    host.scripts.retain(|s| !ended.contains(&s.info().id));
}

/// Stops the scripts of `client` whose `run_lua` has not answered yet; those in the background
/// stay (the user closes their windows).
pub(super) fn stop_runs(app: &mut ExplorerApp, client: &str) {
    for run in app.agent.runs.iter().filter(|r| r.client == client) {
        app.scripting.stop(run.script);
    }
}

impl Gui<'_> {
    /// Ids of this client's scripts that answered `run_lua` and still run.
    fn background_scripts(&self) -> Vec<u64> {
        let app = &self.app;
        let running = |id| app.scripting.state(id) == Some(ScriptState::Running);
        let own = app
            .agent
            .background
            .iter()
            .filter(|(_, c)| c == self.client);
        own.filter(|(id, _)| running(*id))
            .map(|(id, _)| id.0)
            .collect()
    }
}

struct Gui<'a> {
    app: &'a mut ExplorerApp,
    ctx: &'a egui::Context,
    client: &'a str,
    auto: bool,
}

impl ToolHost for Gui<'_> {
    fn app_state(&mut self) -> Json {
        let app = &self.app;
        let s = &app.state;
        let device = s.session.as_ref();
        let views =
            s.views.map.values().map(
                |v| json!({"id": v.id, "kind": v.kind(), "title": v.title(), "shapes": v.shapes}),
            );
        let frame = s.shown.as_ref().map(|f| {
            let parts = f.layout.parts.iter().zip(1..).map(|(p, index)| {
                json!({
                    "index": index,
                    "purpose": p.purpose.name(),
                    "region": p.region_id.label(),
                    "width": p.width,
                    "height": p.height,
                    "pixel_format": p.pixel_format.name(),
                })
            });
            json!({
                "id": f.frame_id,
                "timestamp_ns": f.timestamp_ns,
                "parts": parts.collect::<Json>(),
            })
        });
        json!({
            "device": device.map(|d| host_camera::session_json(d, s.live)),
            "connecting": app.connecting(),
            "live": s.live,
            "stream": host_camera::stats_json(&s.worker().stats()),
            "views": views.collect::<Json>(),
            "frame": frame,
            "background_scripts": self.background_scripts(),
        })
    }

    fn stop_script(&mut self, script: u64) -> Result<String, String> {
        let id = ScriptId(script);
        let own = self.background_scripts().contains(&script);
        if !own {
            return Err(format!(
                "script {script} is not a running background script of this client"
            ));
        }
        self.app.scripting.stop(id);
        self.app
            .log_line(format!("Agent {}: stopped script {script}", self.client));
        Ok(format!("Script {script} stopped."))
    }

    fn registry(&mut self) -> Result<&Registry, String> {
        let cache = &mut self.app.agent.registry;
        if cache.is_none() {
            let registry = self.app.scripting.registry();
            *cache = Some(registry.map_err(|e| e.to_string())?);
        }
        cache.as_ref().ok_or_else(String::new)
    }

    fn log(&mut self, n: usize) -> Vec<String> {
        let log = &self.app.state.log;
        log[log.len().saturating_sub(n)..].to_vec()
    }

    fn features(&mut self, filter: String, reply: Reply) {
        let Some(session) = &self.app.state.session else {
            return reply.send(ToolResult::error("no camera open"));
        };
        let list = match host_camera::list(&session.meta, "Root", Visibility::Guru, &filter) {
            Ok(list) => list,
            Err(error) => return reply.send(ToolResult::error(error)),
        };
        let features = list.as_array().into_iter().flatten();
        let names: Vec<String> = features
            .filter_map(|f| f["name"].as_str().map(Into::into))
            .collect();
        if names.is_empty() || names.len() > MAX_FEATURE_VALUES {
            return reply.send(ToolResult::json(&list));
        }
        self.app.state.worker().send(Cmd::Read {
            names: names.clone(),
            invalidate: true,
        });
        self.app.agent.reads.push(FeatureRead {
            list,
            names,
            reply,
            asked: Instant::now(),
        });
    }

    fn frame_stats(&mut self, part: u32, rect: Option<[u16; 4]>, reply: Reply) {
        let Some(frame) = self.app.state.shown.clone() else {
            return reply.send(ToolResult::error("no frame is shown"));
        };
        let rect = rect.map(|r| {
            let [x0, y0, x1, y1] = r.map(i32::from);
            Line::new(Point::new(x0, y0), Point::new(x1, y1))
        });
        // Large parts take longer than a frame.
        std::thread::spawn(move || {
            reply.send(match stats_of_part(&frame, part.into(), rect) {
                Ok(s) => ToolResult::json(&json!({
                    "frame": frame.frame_id,
                    "count": s.count,
                    "min": s.min,
                    "max": s.max,
                    "mean": s.mean,
                    "std": s.std,
                    "range": s.range,
                })),
                Err(error) => ToolResult::error(error.message()),
            });
        });
    }

    fn run_lua(&mut self, code: String, timeout: Duration, reply: Reply) {
        let client = self.client.to_string();
        let origin = Origin::Agent {
            client: client.clone(),
        };
        let grants = &self.app.state.cli.mcp_grant;
        let on = self.app.agent.chat_auto_approve.clone();
        let host = &mut self.app.scripting;
        let gate: Arc<dyn PermissionGate> = match host.headless {
            true => Arc::new(AppPermissionGate::headless(grants.clone())),
            false if self.auto => Arc::new(AutoApproveGate {
                on,
                inner: host.gate_for(&origin, None),
            }),
            false => host.gate_for(&origin, None),
        };
        let script = host.spawn(code, origin, gate, SpawnOptions::default());
        self.app.agent.runs.push(Run {
            script,
            client,
            reply,
            timeout,
            left: timeout,
            seen: Instant::now(),
            ended: false,
        });
    }

    fn create_plugin(&mut self, draft: PluginDraft, reply: Reply) {
        if self.app.scripting.headless {
            return reply.send(ToolResult::error("not available in headless mode"));
        }
        self.app.propose_plugin(self.client, draft, reply);
    }

    fn screenshot(&mut self, reply: Reply) {
        if self.app.scripting.headless {
            return reply.send(ToolResult::error("not available in headless mode"));
        }
        self.app
            .agent
            .screenshots
            .push((Instant::now(), reply.clone()));
        let done = move |image: Arc<egui::ColorImage>| {
            std::thread::spawn(move || {
                let mut file = Vec::new();
                reply.send(match crate::app::encode_png(&mut file, &image) {
                    Ok(()) => ToolResult::png(file),
                    Err(error) => ToolResult::error(error.to_string()),
                });
            });
        };
        let command = egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(done));
        self.ctx.send_viewport_cmd(command);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::TryRecvError;

    use rx_agent::{Content, INSTRUCTIONS};
    use rx_script::ScriptHandle;

    use super::*;
    use crate::scripting::test_rig::ScriptRig;

    fn wait(rig: &mut ScriptRig, result: &Receiver<ToolResult>) -> (String, bool) {
        let start = Instant::now();
        loop {
            rig.frame();
            match result.try_recv() {
                Ok(result) => match result.content {
                    Content::Text(text) => return (text, result.is_error),
                    Content::Png(_) => panic!("not text"),
                },
                Err(TryRecvError::Empty) => {}
                Err(e) => panic!("{e}"),
            }
            assert!(start.elapsed() < Duration::from_secs(30), "no result");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn call(rig: &mut ScriptRig, tool: &str, args: Json) -> (String, bool) {
        let result = rig.app.agent.bridge().for_client("test").call(tool, args);
        wait(rig, &result)
    }

    /// `run_lua`, with the answer of the user.
    fn lua(rig: &mut ScriptRig, args: Json, answer: Result<(), &str>) -> (String, bool) {
        let bridge = rig.app.agent.bridge().for_client("test");
        let result = bridge.call("run_lua", args);
        rig.frame();
        assert_eq!(rig.app.agent.questions.len(), 1);
        assert!(rig.app.scripting.scripts.is_empty(), "runs unapproved");
        let ctx = rig.ctx.clone();
        decide(&mut rig.app, &ctx, answer);
        wait(rig, &result)
    }

    fn logged(rig: &ScriptRig, text: &str) -> bool {
        rig.app.state.log.iter().any(|line| line.contains(text))
    }

    #[test]
    fn approved_code_runs() {
        let mut rig = ScriptRig::new();
        let args = json!({"code": "print('hello') return 1 + 1, {a = true}"});
        let (text, is_error) = lua(&mut rig, args, Ok(()));
        assert_eq!(text, "Output:\nhello\n\nReturned:\n2\n{\"a\":true}");
        assert!(!is_error);
        assert!(logged(&rig, "Agent test: run_lua approved"));
        assert!(logged(&rig, "Agent test: run_lua finished"));
        assert!(rig.app.scripting.scripts.is_empty());

        let (text, is_error) = lua(&mut rig, json!({"code": "error('boom')"}), Ok(()));
        assert!(is_error && text.matches("boom").count() == 1, "{text}");
    }

    #[test]
    fn denied_code_does_not_run() {
        let mut rig = ScriptRig::new();
        let args = json!({"code": "print('hello')"});
        let (text, is_error) = lua(&mut rig, args, Err("denied by the user"));
        assert!(is_error && text.contains("denied by the user"), "{text}");
        assert!(rig.app.scripting.output.is_empty());
        assert!(logged(&rig, "denied by the user"));
    }

    #[test]
    fn slow_code_is_stopped() {
        let mut rig = ScriptRig::new();
        let args = json!({"code": "print('a') rx.sleep(60000)", "timeout_ms": 200});
        let (text, is_error) = lua(&mut rig, args, Ok(()));
        assert!(is_error && text.contains("after 200 ms"), "{text}");
        assert!(text.starts_with("Output:\na\n"), "{text}");
    }

    /// The user's "always allow" for their own scripts is not for agents, and the time the user needs
    /// to answer does not count.
    #[test]
    fn agents_ask_for_every_permission() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        let write = rx_script::Capability::CameraWrite;
        rig.app.scripting.permissions.grants.store().record(
            rx_plugin::LOCAL_SCRIPTS,
            write,
            rx_plugin::Decision::Allow,
            None,
        );
        let bridge = rig.app.agent.bridge().for_client("test");
        let args = json!({"code": "rx.camera.set('Gain', 7)", "timeout_ms": 1000});
        let result = bridge.call("run_lua", args);
        rig.frame();
        let ctx = rig.ctx.clone();
        decide(&mut rig.app, &ctx, Ok(()));
        let script = rig
            .app
            .scripting
            .scripts
            .last()
            .map(|s: &ScriptHandle| s.info().id);
        let script = script.unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1500) {
            rig.frame();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(rig.app.scripting.permissions.is_asking(script));
        assert_eq!(result.try_recv(), Err(TryRecvError::Empty));
        rig.app.scripting.stop(script);
        assert!(wait(&mut rig, &result).1);
    }

    /// Waits a while and tells whether the newest script asks the user for a permission.
    fn newest_script_asks(rig: &mut ScriptRig) -> Option<ScriptId> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1500) {
            rig.frame();
            let script = rig.app.scripting.scripts.last().map(|s| s.info().id);
            if let Some(script) = script.filter(|&s| rig.app.scripting.permissions.is_asking(s)) {
                return Some(script);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn chat_auto_approve_runs_code_and_operates_the_camera() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        assert!(!rig.app.agent.chat_auto_approve(), "off at start");
        rig.app.agent.set_chat_auto_approve(true);
        let bridge = rig.app.agent.bridge().for_chat("AI chat");
        let args = json!({"code": "rx.camera.set('Gain', 7) return 'set'", "timeout_ms": 5000});
        let result = bridge.call("run_lua", args);
        rig.frame();
        assert!(rig.app.agent.questions.is_empty(), "asked for the code");
        let (text, is_error) = wait(&mut rig, &result);
        assert!(!is_error, "{text}");
        assert!(text.contains("set"), "{text}");
        assert!(logged(&rig, "Agent AI chat: run_lua auto-approved"));
    }

    #[test]
    fn chat_auto_approve_still_asks_for_files() {
        let mut rig = ScriptRig::new();
        rig.app.agent.set_chat_auto_approve(true);
        let bridge = rig.app.agent.bridge().for_chat("AI chat");
        let path = std::env::temp_dir().join("rx-auto-approve-test.txt");
        let code = format!("rx.io.write_text({:?}, 'a')", path.display().to_string());
        let result = bridge.call("run_lua", json!({"code": code, "timeout_ms": 5000}));
        let script = newest_script_asks(&mut rig).expect("did not ask for fs-write");
        assert_eq!(result.try_recv(), Err(TryRecvError::Empty));
        rig.app.scripting.stop(script);
        assert!(wait(&mut rig, &result).1);
        assert!(!path.exists());
    }

    #[test]
    fn auto_approve_is_only_for_the_chat() {
        let mut rig = ScriptRig::new();
        rig.app.agent.set_chat_auto_approve(true);
        // An MCP client that calls itself like the chat.
        let bridge = rig.app.agent.bridge().for_client("AI chat");
        let _result = bridge.call("run_lua", json!({"code": "return 1"}));
        rig.frame();
        assert_eq!(rig.app.agent.questions.len(), 1);
        assert!(rig.app.scripting.scripts.is_empty(), "runs unapproved");
    }

    #[test]
    fn turning_auto_approve_off_asks_again() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        rig.app.agent.set_chat_auto_approve(true);
        let bridge = rig.app.agent.bridge().for_chat("AI chat");
        let code = "rx.sleep(300) rx.camera.set('Gain', 7)";
        let result = bridge.call("run_lua", json!({"code": code, "timeout_ms": 5000}));
        rig.frame();
        assert!(rig.app.agent.questions.is_empty());
        rig.app.agent.set_chat_auto_approve(false);
        let script = newest_script_asks(&mut rig).expect("did not ask for camera-write");
        rig.app.scripting.stop(script);
        assert!(wait(&mut rig, &result).1);
    }

    #[test]
    fn scripts_with_hooks_answer_and_run_on_in_the_background() {
        let mut rig = ScriptRig::new();
        let code = "rx.on('frame_shown', function() end) print('ready')";
        let (text, is_error) = lua(&mut rig, json!({"code": code, "timeout_ms": 300}), Ok(()));
        assert!(!is_error, "{text}");
        assert!(
            text.starts_with("Output:\nready\n\nThe script runs on"),
            "{text}"
        );
        let script = rig.app.scripting.scripts.last().unwrap().info().id;
        assert!(text.contains(&format!("script {script}")), "{text}");

        // No timeout for the background, and the agent sees it.
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(500) {
            rig.frame();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(rig.app.scripting.state(script), Some(ScriptState::Running));
        let (state, _) = call(&mut rig, "get_app_state", json!({}));
        let state: Json = serde_json::from_str(&state).unwrap();
        assert_eq!(state["background_scripts"], json!([script.0]));

        // Only its own client stops it, without approval.
        let other = rig.app.agent.bridge().for_client("other");
        let result = other.call("stop_script", json!({"script": script.0}));
        assert!(wait(&mut rig, &result).1);
        let (text, is_error) = call(&mut rig, "stop_script", json!({"script": script.0}));
        assert!(!is_error, "{text}");
        assert!(rig.app.agent.questions.is_empty());
        let start = Instant::now();
        while rig.app.scripting.state(script).is_some() {
            assert!(start.elapsed() < Duration::from_secs(5), "not stopped");
            rig.frame();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(call(&mut rig, "stop_script", json!({"script": script.0})).1);
        assert!(logged(&rig, "runs on in the background as script"));
    }

    /// The case from testing: GUI code used to keep the agent waiting until its timeout.
    #[test]
    fn a_window_does_not_keep_the_agent_waiting() {
        let mut rig = ScriptRig::new();
        let code = "rx.ui.window{id = 'w', title = 'AI', children = {rx.ui.label{text = 'hi'}}}";
        let started = Instant::now();
        let (text, is_error) = lua(&mut rig, json!({"code": code}), Ok(()));
        assert!(!is_error, "{text}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "waited for the window"
        );
        assert!(text.contains("runs on in the background"), "{text}");
        rig.frame();
        assert_eq!(rig.app.scripting.ui.windows().len(), 1);
    }

    #[test]
    fn app_state_and_features() {
        let mut rig = ScriptRig::new();
        let (text, _) = call(&mut rig, "get_app_state", json!({}));
        let state: Json = serde_json::from_str(&text).unwrap();
        assert_eq!(state["device"], Json::Null);
        assert!(call(&mut rig, "get_features", json!({})).1);
        assert!(call(&mut rig, "get_frame_stats", json!({"part": 1})).1);

        rig.open_fake();
        rig.run("assert(rx.camera.snapshot{timeout_ms = 10000})");
        rig.frame();
        let (text, _) = call(&mut rig, "get_app_state", json!({}));
        let state: Json = serde_json::from_str(&text).unwrap();
        assert_eq!(state["device"]["key"], "fake");
        assert_eq!(state["live"], false);
        assert_eq!(state["frame"]["parts"][0]["index"], 1);
        assert_eq!(state["views"][0]["kind"], "line_plot");

        let (text, _) = call(&mut rig, "get_features", json!({"filter": "exposuret"}));
        let features: Json = serde_json::from_str(&text).unwrap();
        assert_eq!(features[0]["name"], "ExposureTime");
        assert!(features[0]["value"].is_number(), "{text}");

        let args = json!({"part": 1, "rect": [0, 0, 3, 1]});
        let (text, _) = call(&mut rig, "get_frame_stats", args);
        let stats: Json = serde_json::from_str(&text).unwrap();
        assert_eq!(stats["count"], 8);
        assert!(call(&mut rig, "get_frame_stats", json!({"part": 99})).1);
    }

    #[test]
    fn calls_are_logged() {
        let mut rig = ScriptRig::new();
        let (text, _) = call(&mut rig, "get_log", json!({"n": 1}));
        assert!(text.contains("Agent test: get_log"), "{text}");
        assert!(call(&mut rig, "get_log", json!({"n": 0})).1);
        assert!(logged(&rig, "Agent test: rejected a call"));
    }

    /// The instructions only name functions that exist, and their recipes work.
    #[test]
    fn instructions_are_correct() {
        let mut rig = ScriptRig::new();
        let (api, _) = call(&mut rig, "list_api", json!({}));
        let is_name = |c: char| c.is_ascii_lowercase() || matches!(c, '.' | '_');
        for (i, _) in INSTRUCTIONS.match_indices("rx.") {
            let text = &INSTRUCTIONS[i..];
            let name = &text[..text.find(|c| !is_name(c)).unwrap_or(text.len())];
            let name = name.trim_end_matches('.');
            assert!(name == "rx" || api.contains(name), "{name} does not exist");
        }

        rig.open_fake();
        let recipes: Vec<_> = INSTRUCTIONS.split("```lua").skip(1).collect();
        assert!(!recipes.is_empty());
        for recipe in recipes {
            let recipe = recipe.split("```").next().unwrap();
            let (state, out) = rig.run(recipe);
            assert_eq!(state, ScriptState::Finished, "{recipe}\n{out}");
        }
    }
}
