//! What AI agents can do with the application, independent of how they are connected (MCP, chat):
//! the [`tools`] with their JSON schemas, which calls need the user's [`approval`], and
//! [`call_tool`], which runs a call against a [`ToolHost`]. [`mcp`] serves them to other programs.
#![forbid(unsafe_code)]

mod host;
pub mod mcp;
mod policy;
mod result;
mod tools;

pub use host::{call_tool, ToolHost};
pub use policy::{approval, Approval};
pub use result::{Content, Reply, RunEnd, RunReport, ToolResult};
pub use tools::{tools, PluginDraft, Tool, ToolCall};

/// How to use the application, for the agent: MCP server instructions and system prompt of the chat.
pub const INSTRUCTIONS: &str = include_str!("instructions.md");
