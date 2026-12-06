//! Host side of rx.frame (#9): serves the shown frame and waits for the next one from `tick`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rx_camera::acquisition::Frame;
use rx_script::api::frame::FrameApi;
use rx_script::{ApiModule, HostRequest, HostValue, ReplySender};

use crate::app::ExplorerApp;

/// The `rx_script::ApiModule`s of this namespace.
pub fn modules() -> Vec<Arc<dyn ApiModule>> {
    vec![Arc::new(FrameApi)]
}

/// This namespace's part of [`super::ScriptHost`].
#[derive(Default)]
pub struct State {
    /// `rx.frame.wait` calls still waiting for a newer frame.
    waits: Vec<Wait>,
}

struct Wait {
    reply: ReplySender,
    /// Frame shown when the wait started; a different `Arc` is the next frame.
    seen: Option<Arc<Frame>>,
    deadline: Instant,
}

/// Answers a request of this namespace (now, or later from [`tick`]).
pub fn handle(app: &mut ExplorerApp, _ctx: &egui::Context, req: HostRequest) {
    match req.op.as_str() {
        "current" => match app.state.shown.clone() {
            Some(frame) => req.reply.send(Ok((
                Vec::new(),
                Some(Box::new(frame) as Box<dyn std::any::Any + Send>),
            ))),
            None => req.reply.ok(Vec::new()),
        },
        "wait" => {
            let timeout_ms = req
                .args
                .first()
                .and_then(|value| match value {
                    HostValue::Int(ms) => Some(*ms),
                    HostValue::Float(ms) => Some(*ms as i64),
                    _ => None,
                })
                .unwrap_or(0)
                .max(0);
            let deadline = Instant::now()
                .checked_add(Duration::from_millis(timeout_ms as u64))
                .unwrap_or_else(Instant::now);
            let wait = Wait {
                reply: req.reply,
                seen: app.state.shown.clone(),
                deadline,
            };
            if timeout_ms == 0 {
                wait.reply.ok(Vec::new());
            } else {
                app.scripting.frame.waits.push(wait);
            }
        }
        _ => req.unsupported(),
    }
}

/// Once per frame: answers waits whose frame has arrived or whose timeout elapsed.
pub fn tick(app: &mut ExplorerApp, _ctx: &egui::Context) {
    if app.scripting.frame.waits.is_empty() {
        return;
    }
    let now = Instant::now();
    let shown = app.state.shown.clone();
    let waits = std::mem::take(&mut app.scripting.frame.waits);
    for wait in waits {
        let newer = match (&shown, &wait.seen) {
            (Some(shown), Some(seen)) => !Arc::ptr_eq(shown, seen),
            (Some(_), None) => true,
            _ => false,
        };
        if newer {
            let frame = shown.clone().expect("checked above");
            wait.reply.send(Ok((
                Vec::new(),
                Some(Box::new(frame) as Box<dyn std::any::Any + Send>),
            )));
        } else if now >= wait.deadline {
            wait.reply.ok(Vec::new());
        } else {
            app.scripting.frame.waits.push(wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::actions::AppAction;
    use crate::scripting::test_rig::ScriptRig;
    use rx_script::ScriptState;
    use std::time::Duration;

    #[test]
    fn current_frame_from_the_fake_camera() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        rig.dispatch(AppAction::StartLive).expect("start live");
        rig.wait_hook("frame_shown", Duration::from_secs(20));

        let (state, out) = rig.run(
            "local f = assert(rx.frame.current())
             local parts = f:parts()
             assert(#parts >= 1)
             assert(f:get(1, 0, 0) ~= nil)
             print(f:id(), #parts, parts[1].width, parts[1].height)",
        );
        assert_eq!(state, ScriptState::Finished, "{out}");
        assert!(!out.is_empty(), "no output");
    }

    #[test]
    fn wait_returns_a_newer_frame() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        rig.dispatch(AppAction::StartLive).expect("start live");
        rig.wait_hook("frame_shown", Duration::from_secs(20));

        let (state, out) = rig.run(
            "local first = assert(rx.frame.current())
             local next = rx.frame.wait{timeout_ms = 10000}
             assert(next)
             print(first:id(), next:id())",
        );
        assert_eq!(state, ScriptState::Finished, "{out}");
        let mut ids = out.split_whitespace();
        let first: u64 = ids.next().expect("first id").parse().unwrap();
        let next: u64 = ids.next().expect("next id").parse().unwrap();
        assert!(next > first, "wait returned {next}, current was {first}");
    }
}
