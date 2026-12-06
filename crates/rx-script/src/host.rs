//! Plain data exchanged between script threads and the host. Nothing here holds a Lua value.

use std::any::Any;
use std::fmt;
use std::path::PathBuf;

use crossbeam_channel::Sender;
use serde::{Deserialize, Serialize};

use crate::value::HostValue;

/// Identifies a script within the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ScriptId(pub u64);

impl fmt::Display for ScriptId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Where a script comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    Console,
    Editor,
    File(PathBuf),
    Plugin {
        id: String,
        /// Who signed the plugin; `None` if it is unsigned.
        signer: Option<String>,
    },
    /// Code written by an AI agent.
    Agent {
        /// Who runs the agent, e.g. `chat` or the name of an MCP client.
        client: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptInfo {
    pub id: ScriptId,
    pub name: String,
    pub origin: Origin,
}

/// Typed data next to the plain values of a request or reply, e.g. an `Arc<Frame>`.
pub type Payload = Box<dyn Any + Send>;

/// The answer to a [`HostRequest`]: result values and an optional typed payload.
pub type HostReply = Result<(Vec<HostValue>, Option<Payload>), HostError>;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    #[error("the application did not answer in time")]
    Timeout,
    /// The host is gone or dropped the request without an answer.
    #[error("the application is not available")]
    Closed,
    #[error("the script was stopped")]
    Stopped,
    #[error("'{0}' is not supported here")]
    Unsupported(String),
    #[error("{0}")]
    Failed(String),
}

/// A script asks the host to do something. Answer through `reply` now or later, from any thread;
/// only the script thread waits.
#[derive(Debug)]
pub struct HostRequest {
    pub id: u64,
    pub script: ScriptId,
    /// Namespace of the binding, e.g. `camera`.
    pub ns: String,
    /// Operation within the namespace, e.g. `set`.
    pub op: String,
    pub args: Vec<HostValue>,
    pub payload: Option<Payload>,
    pub reply: ReplySender,
}

impl HostRequest {
    /// Answers a request no handler knows.
    pub fn unsupported(self) {
        let what = format!("{}.{}", self.ns, self.op);
        self.reply.send(Err(HostError::Unsupported(what)));
    }
}

/// Answers one [`HostRequest`]. Dropping it unanswered fails the request with [`HostError::Closed`].
#[derive(Debug)]
pub struct ReplySender(pub(crate) Sender<HostReply>);

impl ReplySender {
    /// Sends the answer; ignored if the script no longer waits for it.
    pub fn send(self, reply: HostReply) {
        let _ = self.0.try_send(reply);
    }

    /// Answers with plain values.
    pub fn ok(self, values: Vec<HostValue>) {
        self.send(Ok((values, None)));
    }

    /// Answers with an error message, raised as a Lua error in the script.
    pub fn fail(self, message: impl Into<String>) {
        self.send(Err(HostError::Failed(message.into())));
    }
}

/// Something that happened in the application, delivered to a script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookEvent {
    pub name: String,
    pub payload: HostValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputStream {
    /// `print`
    Stdout,
    /// `rx.log` and `warn`
    Stderr,
    /// Uncaught errors, with traceback
    Error,
}

/// One line of script output (errors: the whole text), without the final newline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptOutput {
    pub script: ScriptId,
    pub stream: OutputStream,
    pub text: String,
}
