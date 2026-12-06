//! [`ToolHost`]: what the tools need from the application.

use std::time::Duration;

use rx_script::{Binding, Registry};
use serde_json::Value as Json;

use crate::result::{Reply, ToolResult};
use crate::tools::{PluginDraft, ToolCall};

/// The application as seen by the tools. Nothing here may block: what takes longer answers through
/// the [`Reply`].
pub trait ToolHost {
    fn app_state(&mut self) -> Json;

    /// Everything scripts can use.
    fn registry(&mut self) -> Result<&Registry, String>;

    /// The last `n` lines, oldest first.
    fn log(&mut self, n: usize) -> Vec<String>;

    fn features(&mut self, filter: String, reply: Reply);

    /// `part` from 1; `rect`: inclusive corners x0, y0, x1, y1.
    fn frame_stats(&mut self, part: u32, rect: Option<[u16; 4]>, reply: Reply);

    /// Runs code the user approved and answers with a [`RunReport`](crate::RunReport).
    fn run_lua(&mut self, code: String, timeout: Duration, reply: Reply);

    /// Stops a background script of this client.
    fn stop_script(&mut self, script: u64) -> Result<String, String>;

    /// Shows the draft to the user, who installs it or not, and answers then. This is the user's
    /// approval: the host must not install without it.
    fn create_plugin(&mut self, draft: PluginDraft, reply: Reply) {
        drop(draft);
        reply.send(ToolResult::error("not available in headless mode"));
    }

    fn screenshot(&mut self, reply: Reply) {
        reply.send(ToolResult::error("not available in headless mode"));
    }
}

/// Runs a call. Ask for the user's [`approval`](crate::approval) first.
pub fn call_tool(host: &mut impl ToolHost, call: ToolCall, reply: Reply) {
    let result = match call {
        ToolCall::GetAppState {} => ToolResult::json(&host.app_state()),
        ToolCall::ListApi {} => with_registry(host, |r| Ok(list_api(r))),
        ToolCall::DescribeApi { name } => with_registry(host, |r| describe_api(r, &name)),
        ToolCall::ListHooks {} => with_registry(host, |r| Ok(list_hooks(r))),
        ToolCall::GetLog { n } => ToolResult::text(host.log(n).join("\n")),
        ToolCall::GetFeatures { filter } => return host.features(filter, reply),
        ToolCall::GetFrameStats { part, rect } => return host.frame_stats(part, rect, reply),
        ToolCall::RunLua { code, timeout_ms } => {
            return host.run_lua(code, Duration::from_millis(timeout_ms), reply)
        }
        ToolCall::StopScript { script } => match host.stop_script(script) {
            Ok(text) => ToolResult::text(text),
            Err(error) => ToolResult::error(error),
        },
        ToolCall::CreatePlugin(draft) => return host.create_plugin(draft, reply),
        ToolCall::Screenshot {} => return host.screenshot(reply),
    };
    reply.send(result);
}

fn with_registry(
    host: &mut impl ToolHost,
    f: impl FnOnce(&Registry) -> Result<String, String>,
) -> ToolResult {
    match host.registry().and_then(f) {
        Ok(text) => ToolResult::text(text),
        Err(error) => ToolResult::error(error),
    }
}

fn list_api(registry: &Registry) -> String {
    let line = |b: &Binding| {
        let permission = b.capability.as_ref();
        let permission = permission.map_or(String::new(), |c| format!("  [needs {c}]"));
        format!("{}{}{permission}", b.path(), b.signature)
    };
    let lines: Vec<_> = registry.bindings.iter().map(line).collect();
    lines.join("\n")
}

/// `name`: a function or a namespace, with or without `rx.`.
fn describe_api(registry: &Registry, name: &str) -> Result<String, String> {
    let name = name.trim();
    let path = match name.strip_prefix("rx.") {
        Some(_) => name.to_string(),
        None => format!("rx.{name}"),
    };
    let inside = format!("{path}.");
    let matches = |b: &&Binding| b.path() == path || b.path().starts_with(&inside);
    let found = Registry {
        bindings: registry.bindings.iter().filter(matches).cloned().collect(),
        hooks: Vec::new(),
    };
    if found.bindings.is_empty() {
        return Err(format!("there is no '{name}'; list_api has all functions"));
    }
    Ok(found.to_markdown())
}

fn list_hooks(registry: &Registry) -> String {
    let line = |h: &rx_script::HookDoc| format!("{}: {}", h.name, h.payload);
    let lines: Vec<_> = registry.hooks.iter().map(line).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use rx_script::{Capability, HostValue};
    use serde_json::json;

    use super::*;
    use crate::result::{Content, RunEnd, RunReport};

    struct Mock(Registry);

    impl ToolHost for Mock {
        fn app_state(&mut self) -> Json {
            json!({"live": false})
        }

        fn registry(&mut self) -> Result<&Registry, String> {
            Ok(&self.0)
        }

        fn log(&mut self, n: usize) -> Vec<String> {
            vec!["line".into(); n]
        }

        fn features(&mut self, filter: String, reply: Reply) {
            reply.send(ToolResult::text(filter));
        }

        fn frame_stats(&mut self, part: u32, rect: Option<[u16; 4]>, reply: Reply) {
            reply.send(ToolResult::text(format!("{part} {rect:?}")));
        }

        fn run_lua(&mut self, code: String, _: Duration, reply: Reply) {
            let report = RunReport {
                output: Vec::new(),
                returned: vec![HostValue::Str(code)],
                end: RunEnd::Finished,
            };
            reply.send(report.into_result());
        }
        fn stop_script(&mut self, script: u64) -> Result<String, String> {
            Ok(format!("stopped {script}"))
        }
    }

    fn call(name: &str, args: Json) -> (String, bool) {
        let bindings = vec![
            Binding::new("", "log").signature("(msg: string)"),
            Binding::new("camera", "get").signature("(feature: string): any"),
            Binding::new("camera", "set")
                .doc("Writes a feature.")
                .requires(Capability::CameraWrite),
        ];
        let mut registry = Registry {
            bindings,
            hooks: Vec::new(),
        };
        registry.hook("frame_shown", "{frame_id: u64}");
        let (reply, result) = Reply::new();
        call_tool(
            &mut Mock(registry),
            ToolCall::parse(name, args).unwrap(),
            reply,
        );
        let result = result.recv().unwrap();
        match result.content {
            Content::Text(text) => (text, result.is_error),
            Content::Png(_) => panic!("not text"),
        }
    }

    #[test]
    fn calls_reach_the_host() {
        for (name, args, text) in [
            ("get_app_state", json!({}), "{\n  \"live\": false\n}"),
            ("get_log", json!({"n": 2}), "line\nline"),
            ("get_features", json!({"filter": "gain"}), "gain"),
            (
                "get_frame_stats",
                json!({"part": 2, "rect": [0, 1, 2, 3]}),
                "2 Some([0, 1, 2, 3])",
            ),
            ("run_lua", json!({"code": "x"}), "Returned:\n\"x\""),
            ("stop_script", json!({"script": 3}), "stopped 3"),
            ("list_hooks", json!({}), "frame_shown: {frame_id: u64}"),
        ] {
            assert_eq!(call(name, args), (text.to_string(), false), "{name}");
        }
        let (text, is_error) = call("screenshot", json!({}));
        assert!(is_error && text.contains("headless"), "{text}");
        let args = json!({"name": "a", "description": "b", "code": "c"});
        let (text, is_error) = call("create_plugin", args);
        assert!(is_error && text.contains("headless"), "{text}");
    }

    #[test]
    fn api_reference() {
        let (text, _) = call("list_api", json!({}));
        assert_eq!(
            text,
            "rx.log(msg: string)\nrx.camera.get(feature: string): any\n\
             rx.camera.set()  [needs camera-write]"
        );
        let (text, _) = call("describe_api", json!({"name": "rx.camera.set"}));
        assert!(
            text.contains("Writes a feature.") && !text.contains("get"),
            "{text}"
        );
        let (text, _) = call("describe_api", json!({"name": "camera"}));
        assert!(
            text.contains("rx.camera.set") && text.contains("rx.camera.get"),
            "{text}"
        );
        assert!(call("describe_api", json!({"name": "rx.cam"})).1);
    }
}
