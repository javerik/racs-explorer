//! The tools: description for the agent, and [`ToolCall`], a call with checked arguments.

use rx_script::Capability;
use serde::Deserialize;
use serde_json::{json, Value as Json};

/// Longest `timeout_ms` of `run_lua`.
const MAX_TIMEOUT_MS: u64 = 600_000;
const MAX_LOG_LINES: usize = 2000;

#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// JSON schema of the arguments, always an object.
    pub input_schema: Json,
    /// Changes nothing in the application or on the camera.
    pub read_only: bool,
}

pub fn tools() -> Vec<Tool> {
    let tool = |name, description, properties: Json, required: &[&str]| Tool {
        name,
        description,
        input_schema: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }),
        read_only: !matches!(name, "run_lua" | "stop_script" | "create_plugin"),
    };
    vec![
        tool(
            "get_app_state",
            "The open camera, live image, analysis views and a summary of the shown frame.",
            json!({}),
            &[],
        ),
        tool(
            "list_api",
            "All functions scripts can use (rx.*), one signature per line.",
            json!({}),
            &[],
        ),
        tool(
            "describe_api",
            "Documentation of a function (rx.camera.set) or of all functions in a namespace (rx.camera).",
            json!({"name": {"type": "string", "description": "Function or namespace"}}),
            &["name"],
        ),
        tool(
            "list_hooks",
            "The events scripts can subscribe to with rx.on, and what they contain.",
            json!({}),
            &[],
        ),
        tool(
            "get_features",
            "The features of the open camera with their current values. Values are only read if at \
             most 100 features match.",
            json!({"filter": {
                "type": "string",
                "description": "Part of the feature name, ignoring case; default: all features",
            }}),
            &[],
        ),
        tool(
            "get_frame_stats",
            "Statistics of the raw pixel values in the shown frame: count, min, max, mean, std, range.",
            json!({
                "part": {"type": "integer", "minimum": 1, "description": "Part of the frame, from 1"},
                "rect": {
                    "type": "array",
                    "items": {"type": "integer", "minimum": 0},
                    "minItems": 4,
                    "maxItems": 4,
                    "description": "[x0, y0, x1, y1], inclusive, from 0; default: the whole part",
                },
            }),
            &["part"],
        ),
        tool(
            "get_log",
            "The last lines of the application log.",
            json!({"n": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_LOG_LINES,
                "description": "Number of lines, default 100",
            }}),
            &[],
        ),
        tool(
            "run_lua",
            "Runs a Lua script in the application and returns what it printed, its return values and \
             errors. The user sees the code and has to approve it. A script that opens windows or \
             registers hooks answers after its last line and runs on in the background.",
            json!({
                "code": {"type": "string", "description": "Lua 5.5 source"},
                "timeout_ms": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_TIMEOUT_MS,
                    "description": "The script is stopped if its last line is not reached in this \
                                    time, default 30000. Time in which the user is asked for \
                                    permissions does not count. Windows and hooks have no limit.",
                },
            }),
            &["code"],
        ),
        tool(
            "stop_script",
            "Stops a script that run_lua left running in the background (windows, hooks). Only \
             scripts of this client.",
            json!({"script": {
                "type": "integer",
                "minimum": 1,
                "description": "The number run_lua gave",
            }}),
            &["script"],
        ),
        tool(
            "create_plugin",
            "Offers to save Lua code as a plugin, so the user can run it again from the plugin \
             manager or at every start. Opens a form with your values, where the user can change \
             them and installs or cancels. Answers when the user has decided. Use it when the user \
             asks to keep or reuse code. The code runs as the plugin's main.lua: give the final \
             code that worked, complete, not a diff.",
            json!({
                "name": {"type": "string", "description": "Short name shown to the user"},
                "description": {"type": "string", "description": "What the plugin does, one or two sentences"},
                "code": {"type": "string", "description": "Lua 5.5 source of the whole plugin"},
                "capabilities": {
                    "type": "array",
                    "description": "Permissions the code needs; a plugin may only ask for these. \
                                    Default: guessed from the code.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {"type": "string", "enum": [
                                "net-http", "fs-read", "fs-write", "camera-write",
                                "camera-files", "app-control",
                            ]},
                            "hosts": {
                                "type": "array",
                                "items": {"type": "string"},
                                "description": "net-http only: host names, *.example.com allowed",
                            },
                            "scope": {
                                "type": "string",
                                "description": "fs-read and fs-write only: an absolute folder or \
                                                file; relative paths are below the plugin's data \
                                                folder",
                            },
                        },
                        "required": ["kind"],
                        "additionalProperties": false,
                    },
                },
                "autostart": {
                    "type": "boolean",
                    "description": "Start the plugin when the application starts, default false",
                },
            }),
            &["name", "description", "code"],
        ),
        tool(
            "screenshot",
            "A picture of the application window (PNG). Not available in headless mode.",
            json!({}),
            &[],
        ),
    ]
}

/// A tool call with checked arguments.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(
    tag = "tool",
    content = "args",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ToolCall {
    GetAppState {},
    ListApi {},
    DescribeApi {
        name: String,
    },
    ListHooks {},
    GetFeatures {
        #[serde(default)]
        filter: String,
    },
    GetFrameStats {
        /// From 1.
        part: u32,
        /// Inclusive corners x0, y0, x1, y1.
        #[serde(default)]
        rect: Option<[u16; 4]>,
    },
    GetLog {
        #[serde(default = "default_log_lines")]
        n: usize,
    },
    RunLua {
        code: String,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
    StopScript {
        script: u64,
    },
    CreatePlugin(PluginDraft),
    Screenshot {},
}

/// What `create_plugin` proposes. The user sees it in a form and decides.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginDraft {
    pub name: String,
    pub description: String,
    pub code: String,
    /// `None`: the agent left it to the application to guess them from the code.
    #[serde(default)]
    pub capabilities: Option<Vec<Capability>>,
    #[serde(default)]
    pub autostart: bool,
}

fn default_log_lines() -> usize {
    100
}

fn default_timeout_ms() -> u64 {
    30_000
}

impl ToolCall {
    /// Checks the name and the arguments (an object, or nothing).
    pub fn parse(name: &str, args: Json) -> Result<Self, String> {
        if !tools().iter().any(|tool| tool.name == name) {
            return Err(format!("unknown tool '{name}'"));
        }
        let args = match args {
            Json::Null => json!({}),
            args @ Json::Object(_) => args,
            _ => return Err(format!("{name}: the arguments must be an object")),
        };
        let call = serde_json::from_value(json!({"tool": name, "args": args}));
        let call: Self = call.map_err(|e| format!("{name}: {e}"))?;
        let range = |what, value: u64, max: u64| match value {
            v if (1..=max).contains(&v) => Ok(()),
            _ => Err(format!("{name}: {what} must be from 1 to {max}")),
        };
        match &call {
            Self::GetFrameStats { part, .. } => range("part", u64::from(*part), u32::MAX.into())?,
            Self::GetLog { n } => range("n", *n as u64, MAX_LOG_LINES as u64)?,
            Self::RunLua { timeout_ms, .. } => range("timeout_ms", *timeout_ms, MAX_TIMEOUT_MS)?,
            _ => {}
        }
        Ok(call)
    }

    /// The same as [`Tool::read_only`].
    pub fn read_only(&self) -> bool {
        !matches!(
            self,
            Self::RunLua { .. } | Self::StopScript { .. } | Self::CreatePlugin(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_are_objects_that_describe_the_arguments() {
        for tool in tools() {
            let schema = &tool.input_schema;
            assert_eq!(schema["type"], "object", "{}", tool.name);
            let properties = schema["properties"].as_object().unwrap();
            for (name, property) in properties {
                assert!(property["type"].is_string(), "{}.{name}", tool.name);
                assert!(property["description"].is_string(), "{}.{name}", tool.name);
            }
            for name in schema["required"].as_array().unwrap() {
                assert!(properties.contains_key(name.as_str().unwrap()));
            }
            // Every described property is known to the parser.
            let args: serde_json::Map<_, _> = properties
                .iter()
                .map(|(name, property)| {
                    let value = match property["type"].as_str().unwrap() {
                        "integer" => json!(1),
                        "boolean" => json!(true),
                        "array" if property["items"]["type"] == "object" => json!([]),
                        "array" => json!([0, 0, 1, 1]),
                        _ => json!("x"),
                    };
                    (name.clone(), value)
                })
                .collect();
            ToolCall::parse(tool.name, args.into()).unwrap();
        }
    }

    #[test]
    fn defaults() {
        let call = ToolCall::parse("run_lua", json!({"code": "x()"})).unwrap();
        let (code, timeout_ms) = ("x()".into(), 30_000);
        assert_eq!(call, ToolCall::RunLua { code, timeout_ms });
        let call = ToolCall::parse("get_log", Json::Null).unwrap();
        assert_eq!(call, ToolCall::GetLog { n: 100 });
    }

    #[test]
    fn plugin_drafts() {
        let args = json!({"name": "Logger", "description": "Logs", "code": "print(1)"});
        let ToolCall::CreatePlugin(draft) = ToolCall::parse("create_plugin", args).unwrap() else {
            panic!("not a plugin");
        };
        assert_eq!(draft.capabilities, None);
        assert!(!draft.autostart);

        let args = json!({
            "name": "Uploader",
            "description": "Uploads",
            "code": "x()",
            "autostart": true,
            "capabilities": [
                {"kind": "net-http", "hosts": ["example.com"]},
                {"kind": "fs-write", "scope": "/tmp/out"},
                {"kind": "camera-write"},
            ],
        });
        let ToolCall::CreatePlugin(draft) = ToolCall::parse("create_plugin", args).unwrap() else {
            panic!("not a plugin");
        };
        assert!(draft.autostart);
        let capabilities = draft.capabilities.unwrap();
        assert_eq!(
            capabilities,
            [
                Capability::NetHttp {
                    hosts: vec!["example.com".into()]
                },
                Capability::FsWrite {
                    scope: "/tmp/out".into()
                },
                Capability::CameraWrite,
            ]
        );
        assert!(!ToolCall::CreatePlugin(PluginDraft {
            capabilities: None,
            ..draft
        })
        .read_only());
    }

    #[test]
    fn wrong_arguments_are_explained() {
        for (name, args, message) in [
            ("format_disk", json!({}), "unknown tool 'format_disk'"),
            ("run_lua", json!({}), "missing field `code`"),
            ("run_lua", json!({"code": 5}), "invalid type"),
            (
                "run_lua",
                json!({"code": "", "timeout_ms": 0}),
                "timeout_ms must be",
            ),
            ("run_lua", json!("return 1"), "must be an object"),
            ("get_app_state", json!({"x": 1}), "unknown field `x`"),
            ("get_log", json!({"lines": 5}), "unknown field `lines`"),
            ("get_frame_stats", json!({"part": 0}), "part must be"),
            (
                "create_plugin",
                json!({"name": "a", "description": "b", "code": "c", "capabilities": [{"kind": "root"}]}),
                "unknown variant `root`",
            ),
            (
                "create_plugin",
                json!({"name": "a", "description": "b"}),
                "missing field `code`",
            ),
            (
                "get_frame_stats",
                json!({"part": 1, "rect": [1, 2]}),
                "length",
            ),
        ] {
            let error = ToolCall::parse(name, args).unwrap_err();
            assert!(error.contains(message), "{error}");
        }
    }
}
