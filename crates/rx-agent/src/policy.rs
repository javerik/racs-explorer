//! Which tool calls the user has to approve.

use crate::tools::ToolCall;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// Runs directly.
    NotNeeded,
    /// The user sees the code and allows or denies it.
    Required,
}

/// Read-only tools run directly, Lua code never does. No code counts as read-only: functions such as
/// `rx.camera.start` change things without asking for a permission. Stopping one of the client's own
/// background scripts needs no approval either. `create_plugin` only opens a form: the user installs
/// the plugin or not there.
pub fn approval(call: &ToolCall) -> Approval {
    let asks_itself = matches!(
        call,
        ToolCall::StopScript { .. } | ToolCall::CreatePlugin(_)
    );
    if call.read_only() || asks_itself {
        Approval::NotNeeded
    } else {
        Approval::Required
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::tools::tools;

    #[test]
    fn only_code_needs_approval() {
        for tool in tools() {
            let args = match tool.name {
                "run_lua" => json!({"code": "return 1"}),
                "describe_api" => json!({"name": "rx.log"}),
                "get_frame_stats" => json!({"part": 1}),
                "stop_script" => json!({"script": 1}),
                "create_plugin" => json!({"name": "a", "description": "b", "code": "c"}),
                _ => json!({}),
            };
            let call = ToolCall::parse(tool.name, args).unwrap();
            assert_eq!(call.read_only(), tool.read_only, "{}", tool.name);
            let expected = match tool.name {
                "run_lua" => Approval::Required,
                _ => Approval::NotNeeded,
            };
            assert_eq!(approval(&call), expected, "{}", tool.name);
        }
    }
}
