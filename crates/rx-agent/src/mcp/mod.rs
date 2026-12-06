//! MCP server: [`Mcp`] answers the messages, [`McpServer`] is its HTTP transport (ADR 0007).
//!
//! Two generations of the protocol are served side by side. Up to 2025-11-25 a client opens a session
//! with `initialize`; since 2026-07-28 every request stands alone and describes its client in `_meta`.

mod http;

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::prelude::{Engine, BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use serde_json::{json, Value as Json};

pub use http::McpServer;

use crate::{tools, Content, ToolResult, INSTRUCTIONS};

/// Without sessions.
const MODERN: &str = "2026-07-28";
/// With sessions, newest first.
const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CLIENT: &str = "io.modelcontextprotocol/clientInfo";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const HEADER_MISMATCH: i32 = -32020;
const UNSUPPORTED_VERSION: i32 = -32022;

/// File name below `docs/scripting` and content.
const DOCS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/docs.rs"));
const URI: &str = "racs-explorer://scripting/";

/// Runs a tool call of a client: `(client, tool, arguments)`.
pub type Call = Box<dyn Fn(&str, &str, Json) -> Receiver<ToolResult> + Send + Sync>;

/// A secret that cannot be guessed, safe in HTTP headers.
pub fn random_token() -> String {
    BASE64_URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

/// What the user sees.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    /// The client that was active last.
    pub client: Option<String>,
    /// Name of the tool called last.
    pub last_call: Option<String>,
}

struct State {
    token: String,
    /// Session id and client name.
    sessions: HashMap<String, String>,
    status: Status,
}

/// The protocol, independent of the transport.
pub struct Mcp {
    call: Call,
    state: Mutex<State>,
}

/// The HTTP headers that belong to the protocol.
#[derive(Debug, Clone, Default)]
pub struct Headers {
    /// `Mcp-Session-Id`
    pub session: Option<String>,
    /// `MCP-Protocol-Version`
    pub version: Option<String>,
    /// `Mcp-Method`
    pub method: Option<String>,
    /// `Mcp-Name`
    pub name: Option<String>,
}

pub struct Response {
    /// HTTP status.
    pub status: u16,
    /// `Mcp-Session-Id` of a new session.
    pub session: Option<String>,
    pub body: Body,
}

pub enum Body {
    Empty,
    Json(Json),
    Call(PendingCall),
}

/// A tool call that may take as long as the user needs to approve it.
pub struct PendingCall {
    id: Json,
    modern: bool,
    result: Receiver<ToolResult>,
}

impl PendingCall {
    /// The response message, or `None` after the timeout.
    pub fn wait(&self, timeout: Duration) -> Option<Json> {
        let result = match self.result.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => return None,
            Err(RecvTimeoutError::Disconnected) => ToolResult::error("the application was closed"),
        };
        let content = match result.content {
            Content::Text(text) => json!({"type": "text", "text": text}),
            Content::Png(file) => json!({
                "type": "image",
                "data": BASE64_STANDARD.encode(file),
                "mimeType": "image/png",
            }),
        };
        let result = json!({"content": [content], "isError": result.is_error});
        Some(message(&self.id, result, self.modern))
    }
}

struct Error {
    status: u16,
    code: i32,
    message: String,
    data: Option<Json>,
}

impl Error {
    fn new(status: u16, code: i32, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            data: None,
        }
    }
}

impl Mcp {
    pub fn new(token: String, call: Call) -> Self {
        let state = State {
            token,
            sessions: HashMap::new(),
            status: Status::default(),
        };
        Self {
            call,
            state: Mutex::new(state),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn token(&self) -> String {
        self.state().token.clone()
    }

    pub fn status(&self) -> Status {
        self.state().status.clone()
    }

    /// Ends all sessions. The new token keeps the clients from coming back on their own.
    pub fn disconnect_all(&self) {
        let mut state = self.state();
        state.token = random_token();
        state.sessions.clear();
        state.status = Status::default();
    }

    /// Returns whether there was such a session.
    pub fn end_session(&self, id: &str) -> bool {
        let mut state = self.state();
        let client = state.sessions.remove(id);
        if client.is_some() && state.status.client == client {
            state.status.client = None;
        }
        client.is_some()
    }

    /// Answers one message.
    pub fn handle(&self, headers: &Headers, body: &[u8]) -> Response {
        let request: Json = serde_json::from_slice(body).unwrap_or_default();
        self.answer(headers, &request).unwrap_or_else(|e| {
            let mut error = json!({"code": e.code, "message": e.message});
            if let Some(data) = e.data {
                error["data"] = data;
            }
            let body = json!({"jsonrpc": "2.0", "id": request["id"], "error": error});
            Response {
                status: e.status,
                session: None,
                body: Body::Json(body),
            }
        })
    }

    fn answer(&self, headers: &Headers, request: &Json) -> Result<Response, Error> {
        if request.is_null() {
            return Err(Error::new(400, PARSE_ERROR, "the body is not JSON"));
        }
        if !request.is_object() {
            let message = "the body must be one JSON-RPC message";
            return Err(Error::new(400, INVALID_REQUEST, message));
        }
        let params = &request["params"];
        let id = &request["id"];
        let method = request["method"].as_str().unwrap_or_default();
        let respond = |session, body| Response {
            status: 200,
            session,
            body,
        };
        if method == "initialize" && !id.is_null() {
            let (session, result) = self.initialize(params);
            let body = Body::Json(message(id, result, false));
            return Ok(respond(Some(session), body));
        }

        let modern = !params["_meta"][META_VERSION].is_null();
        let client = match modern {
            true => check_modern(headers, method, params)?,
            false => self.check_session(headers)?,
        };
        self.state().status.client = Some(client.clone());
        // Notifications, and responses to requests that this server never sends.
        if id.is_null() || method.is_empty() {
            return Ok(Response {
                status: 202,
                session: None,
                body: Body::Empty,
            });
        }
        let result = match method {
            "server/discover" => json!({
                "supportedVersions": [MODERN, LEGACY[0], LEGACY[1]],
                "capabilities": capabilities(),
                "instructions": INSTRUCTIONS,
            }),
            "ping" => json!({}),
            "tools/list" => list_tools(),
            "tools/call" => {
                let result = self.call_tool(&client, params)?;
                let id = id.clone();
                let call = PendingCall { id, modern, result };
                return Ok(respond(None, Body::Call(call)));
            }
            "resources/list" => list_resources(),
            "resources/read" => read_resource(params)?,
            _ => {
                let status = if modern { 404 } else { 200 };
                let message = format!("unknown method '{method}'");
                return Err(Error::new(status, METHOD_NOT_FOUND, message));
            }
        };
        let mut body = message(id, result, modern);
        if modern {
            // Nothing here changes while the application runs.
            body["result"]["ttlMs"] = 300_000.into();
            body["result"]["cacheScope"] = "private".into();
        }
        Ok(respond(None, Body::Json(body)))
    }

    fn initialize(&self, params: &Json) -> (String, Json) {
        let client = client_name(&params["clientInfo"]);
        let session = random_token();
        let mut state = self.state();
        state.sessions.insert(session.clone(), client.clone());
        state.status.client = Some(client);
        let wanted = params["protocolVersion"].as_str();
        let version = LEGACY.into_iter().find(|v| Some(*v) == wanted);
        let result = json!({
            "protocolVersion": version.unwrap_or(LEGACY[0]),
            "capabilities": capabilities(),
            "serverInfo": server_info(),
            "instructions": INSTRUCTIONS,
        });
        (session, result)
    }

    /// Returns the name of the client.
    fn check_session(&self, headers: &Headers) -> Result<String, Error> {
        if let Some(version) = &headers.version {
            if !LEGACY.contains(&version.as_str()) {
                return Err(unsupported_version(version));
            }
        }
        let Some(session) = &headers.session else {
            let message = "Mcp-Session-Id is missing; start with initialize";
            return Err(Error::new(400, INVALID_REQUEST, message));
        };
        let client = self.state().sessions.get(session).cloned();
        // With this status clients start a new session.
        client.ok_or_else(|| Error::new(404, INVALID_REQUEST, "the session has ended"))
    }

    fn call_tool(&self, client: &str, params: &Json) -> Result<Receiver<ToolResult>, Error> {
        let name = params["name"].as_str().unwrap_or_default();
        if !tools().iter().any(|tool| tool.name == name) {
            let message = format!("unknown tool '{name}'");
            return Err(Error::new(200, INVALID_PARAMS, message));
        }
        self.state().status.last_call = Some(name.into());
        Ok((self.call)(client, name, params["arguments"].clone()))
    }
}

/// Checks a request without session and returns the name of the client.
fn check_modern(headers: &Headers, method: &str, params: &Json) -> Result<String, Error> {
    let meta = &params["_meta"];
    let version = meta[META_VERSION].as_str().unwrap_or_default();
    let name = match method {
        "tools/call" => params["name"].as_str(),
        "resources/read" => params["uri"].as_str(),
        _ => None,
    };
    let mut expected = vec![
        ("MCP-Protocol-Version", &headers.version, version),
        ("Mcp-Method", &headers.method, method),
    ];
    expected.extend(name.map(|name| ("Mcp-Name", &headers.name, name)));
    for (header, value, expected) in expected {
        if value.as_deref().and_then(decode_header).as_deref() != Some(expected) {
            let message = format!("Header mismatch: {header} must be the same as in the body");
            return Err(Error::new(400, HEADER_MISMATCH, message));
        }
    }
    if version != MODERN {
        return Err(unsupported_version(version));
    }
    if !meta[META_CAPABILITIES].is_object() {
        let message = format!("_meta needs {META_CAPABILITIES}");
        return Err(Error::new(400, INVALID_PARAMS, message));
    }
    Ok(client_name(&meta[META_CLIENT]))
}

/// Values that are not plain ASCII come as `=?base64?…?=`.
fn decode_header(value: &str) -> Option<String> {
    let encoded = value.strip_prefix("=?base64?");
    match encoded.and_then(|v| v.strip_suffix("?=")) {
        Some(encoded) => String::from_utf8(BASE64_STANDARD.decode(encoded).ok()?).ok(),
        None => Some(value.into()),
    }
}

fn unsupported_version(requested: &str) -> Error {
    let supported = [MODERN, LEGACY[0], LEGACY[1]];
    Error {
        data: Some(json!({"supported": supported, "requested": requested})),
        ..Error::new(400, UNSUPPORTED_VERSION, "Unsupported protocol version")
    }
}

fn client_name(info: &Json) -> String {
    let name = info["name"].as_str().unwrap_or_default();
    let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    match name.trim() {
        "" => "unknown client".into(),
        name => name.into(),
    }
}

fn server_info() -> Json {
    json!({"name": "racs-explorer", "version": env!("CARGO_PKG_VERSION")})
}

fn capabilities() -> Json {
    json!({"tools": {}, "resources": {}})
}

fn message(id: &Json, mut result: Json, modern: bool) -> Json {
    if modern {
        result["resultType"] = "complete".into();
        result["_meta"] = json!({META_SERVER: server_info()});
    }
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn list_tools() -> Json {
    let tools = tools().into_iter().map(|tool| {
        json!({
            "name": tool.name,
            "description": tool.description,
            "inputSchema": tool.input_schema,
            "annotations": {"readOnlyHint": tool.read_only},
        })
    });
    json!({"tools": tools.collect::<Json>()})
}

fn mime_type(name: &str) -> &'static str {
    match name.rsplit('.').next() {
        Some("json") => "application/json",
        Some("md") => "text/markdown",
        _ => "text/plain",
    }
}

fn list_resources() -> Json {
    let resources = DOCS.iter().map(
        |(name, _)| json!({"uri": format!("{URI}{name}"), "name": name, "mimeType": mime_type(name)}),
    );
    json!({"resources": resources.collect::<Json>()})
}

fn read_resource(params: &Json) -> Result<Json, Error> {
    let uri = params["uri"].as_str().unwrap_or_default();
    let name = uri.strip_prefix(URI);
    let Some((name, text)) = DOCS.iter().find(|(n, _)| Some(*n) == name) else {
        return Err(Error {
            data: Some(json!({"uri": uri})),
            ..Error::new(200, INVALID_PARAMS, "Resource not found")
        });
    };
    Ok(json!({"contents": [{"uri": uri, "mimeType": mime_type(name), "text": text}]}))
}

#[cfg(test)]
mod tests;
