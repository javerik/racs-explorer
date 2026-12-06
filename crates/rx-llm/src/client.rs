//! Blocking OpenAI-compatible chat client.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ureq::Agent;

use crate::options::Dialect;
use crate::provider::Provider;
use crate::secrets::{SecretError, SecretStore};
use crate::types::{
    ChatOutcome, ChatRequest, ChatResponse, Message, Role, StreamEvent, ToolCall, Usage,
};

/// Default timeout for establishing a connection.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default timeout for a single read while waiting for the response or stream.
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(120);

const DONE_MARKER: &str = concat!("[", "DONE", "]");

/// A model returned by `GET /models`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
}

impl ModelInfo {
    /// Creates a minimal model entry for a manually entered model id.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: None,
            context_length: None,
        }
    }
}

/// Errors returned by [`Client`].
#[derive(Debug, Error)]
pub enum LlmError {
    #[error("HTTP error {status}: {message}")]
    Http { status: u16, message: String },

    #[error("unauthorized: {message}")]
    Unauthorized { message: String },

    #[error("not found: {message}")]
    NotFound { message: String },

    #[error("rate limited: {message}")]
    RateLimited {
        message: String,
        retry_after: Option<u64>,
    },

    #[error("server error {status}: {message}")]
    Server { status: u16, message: String },

    #[error("network error: {0}")]
    Network(String),

    #[error("failed to decode response: {0}")]
    Decode(String),

    #[error("request cancelled")]
    Cancelled,

    #[error("request timed out")]
    Timeout,

    #[error(transparent)]
    Secret(#[from] SecretError),
}

/// A blocking client for one provider.
///
/// The client is intended to be used from a dedicated worker thread. It never
/// spawns threads and never logs secrets.
pub struct Client {
    provider: Provider,
    secrets: Box<dyn SecretStore>,
    agent: Agent,
}

impl Client {
    /// Creates a client with the default timeouts.
    pub fn new(provider: Provider, secret_store: Box<dyn SecretStore>) -> Self {
        Self::with_timeouts(
            provider,
            secret_store,
            DEFAULT_CONNECT_TIMEOUT,
            DEFAULT_READ_TIMEOUT,
        )
    }

    /// Creates a client with explicit connect and per-read timeouts.
    pub fn with_timeouts(
        provider: Provider,
        secret_store: Box<dyn SecretStore>,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Self {
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(connect_timeout))
            .timeout_recv_response(Some(read_timeout))
            .timeout_per_read(Some(read_timeout))
            .build();
        Self {
            provider,
            secrets: secret_store,
            agent: config.into(),
        }
    }

    /// The configured provider.
    pub fn provider(&self) -> &Provider {
        &self.provider
    }

    /// Lists models from `GET {base}/models`.
    ///
    /// OpenRouter additionally reports `name` and `context_length`. Providers
    /// that do not implement `/models` return [`LlmError::NotFound`]; use
    /// [`Client::list_models_or`] to fall back to a manually entered model id.
    pub fn list_models(&self) -> Result<Vec<ModelInfo>, LlmError> {
        let url = endpoint(&self.provider.base_url, "models");
        let builder = self.agent.get(&url).header("Accept", "application/json");
        let builder = self.authorize(builder)?;
        let mut response = builder.call().map_err(map_ureq_error)?;
        check_status(&mut response)?;

        let body = response
            .body_mut()
            .read_to_string()
            .map_err(map_ureq_error)?;
        let models: ModelsResponse = serde_json::from_str(&body)
            .map_err(|error| LlmError::Decode(format!("invalid models response: {error}")))?;
        Ok(models.data)
    }

    /// Like [`Client::list_models`], but returns the given model id when the
    /// endpoint is missing or returns an empty list.
    pub fn list_models_or(&self, fallback_model: &str) -> Result<Vec<ModelInfo>, LlmError> {
        match self.list_models() {
            Ok(models) if !models.is_empty() => Ok(models),
            Ok(_) => Ok(vec![ModelInfo::new(fallback_model)]),
            Err(LlmError::NotFound { .. }) => Ok(vec![ModelInfo::new(fallback_model)]),
            Err(error) => Err(error),
        }
    }

    /// Sends a non-streaming chat completion.
    ///
    /// The provider's [`RequestOptions`](crate::options::RequestOptions) are added to the
    /// request; fields the request sets itself win.
    pub fn chat(&self, mut request: ChatRequest) -> Result<ChatOutcome, LlmError> {
        self.prepare(&mut request);
        request.stream = Some(false);
        let mut response = self.send_chat(&request)?;
        check_status(&mut response)?;

        let body = response
            .body_mut()
            .read_to_string()
            .map_err(map_ureq_error)?;
        let response: ChatResponse = serde_json::from_str(&body)
            .map_err(|error| LlmError::Decode(format!("invalid chat response: {error}")))?;
        let choice = response
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| LlmError::Decode("chat response contains no choices".to_owned()))?;

        Ok(ChatOutcome {
            message: choice.message,
            finish_reason: choice.finish_reason,
            usage: response.usage,
            id: response.id,
            model: response.model,
        })
    }

    /// Streams a chat completion over SSE.
    ///
    /// `on_event` is called for every text delta, tool-call delta, usage report
    /// and finish reason. When `cancel` becomes `true`, reading stops and
    /// [`LlmError::Cancelled`] is returned. The returned outcome contains the
    /// fully assembled assistant message, including complete tool calls.
    pub fn chat_stream(
        &self,
        mut request: ChatRequest,
        cancel: Arc<AtomicBool>,
        mut on_event: impl FnMut(StreamEvent),
    ) -> Result<ChatOutcome, LlmError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(LlmError::Cancelled);
        }
        self.prepare(&mut request);
        request.stream = Some(true);

        let response = self.send_chat(&request)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let retry_after = retry_after(response.headers());
            let mut response = response;
            let message = read_error_message(&mut response);
            return Err(status_error(status, message, retry_after));
        }

        let reader = BufReader::new(response.into_body().into_reader());
        self.read_stream(reader, &cancel, &mut on_event)
    }

    /// Adds the provider's request options in the shape its API expects.
    fn prepare(&self, request: &mut ChatRequest) {
        let dialect = Dialect::of(&self.provider.base_url);
        self.provider.options.apply(request, dialect);
    }

    fn send_chat(
        &self,
        request: &ChatRequest,
    ) -> Result<ureq::http::Response<ureq::Body>, LlmError> {
        let url = endpoint(&self.provider.base_url, "chat/completions");
        let body = serde_json::to_string(request)
            .map_err(|error| LlmError::Decode(format!("failed to encode request: {error}")))?;
        let accept = if request.stream == Some(true) {
            "text/event-stream"
        } else {
            "application/json"
        };
        let builder = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", accept);
        let builder = self.authorize(builder)?;
        builder.send(body.as_str()).map_err(map_ureq_error)
    }

    fn read_stream<R: BufRead>(
        &self,
        mut reader: R,
        cancel: &AtomicBool,
        on_event: &mut impl FnMut(StreamEvent),
    ) -> Result<ChatOutcome, LlmError> {
        let mut state = StreamState::default();
        let mut buffer = Vec::new();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(LlmError::Cancelled);
            }
            buffer.clear();
            let read = reader
                .read_until(b'\n', &mut buffer)
                .map_err(map_io_error)?;
            if read == 0 {
                break;
            }
            let line = String::from_utf8_lossy(&buffer);
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            if data == DONE_MARKER {
                break;
            }
            let chunk: StreamChunk = serde_json::from_str(data)
                .map_err(|error| LlmError::Decode(format!("invalid SSE chunk: {error}")))?;
            state.apply(chunk, on_event);
            if cancel.load(Ordering::Relaxed) {
                return Err(LlmError::Cancelled);
            }
        }
        Ok(state.finish())
    }

    fn authorize<B>(
        &self,
        mut builder: ureq::RequestBuilder<B>,
    ) -> Result<ureq::RequestBuilder<B>, LlmError> {
        if let Some(reference) = self.provider.api_key_ref.as_deref() {
            if !reference.is_empty() {
                if let Some(key) = self.secrets.get(reference)? {
                    if !key.is_empty() {
                        builder = builder.header("Authorization", format!("Bearer {key}"));
                    }
                }
            }
        }
        for (name, value) in &self.provider.extra_headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        Ok(builder)
    }
}

#[derive(Default)]
struct StreamState {
    content: String,
    tool_calls: BTreeMap<u32, ToolCall>,
    /// OpenRouter `reasoning_details`, merged by their `index`.
    reasoning_details: BTreeMap<u64, serde_json::Value>,
    usage: Option<Usage>,
    finish_reason: Option<String>,
    id: Option<String>,
    model: Option<String>,
}

impl StreamState {
    fn apply(&mut self, chunk: StreamChunk, on_event: &mut impl FnMut(StreamEvent)) {
        if self.id.is_none() {
            self.id = chunk.id;
        }
        if self.model.is_none() {
            self.model = chunk.model;
        }
        if let Some(usage) = chunk.usage {
            self.usage = Some(usage.clone());
            on_event(StreamEvent::Usage(usage));
        }
        for choice in chunk.choices {
            if let Some(text) = choice.delta.content {
                if !text.is_empty() {
                    self.content.push_str(&text);
                    on_event(StreamEvent::TextDelta(text));
                }
            }
            let reasoning = choice.delta.reasoning.or(choice.delta.reasoning_content);
            if let Some(text) = reasoning.filter(|text| !text.is_empty()) {
                on_event(StreamEvent::ReasoningDelta(text));
            }
            for detail in choice.delta.reasoning_details.into_iter().flatten() {
                self.apply_reasoning_detail(detail);
            }
            if let Some(tool_calls) = choice.delta.tool_calls {
                for tool_call in tool_calls {
                    self.apply_tool_call(tool_call, on_event);
                }
            }
            if let Some(reason) = choice.finish_reason {
                self.finish_reason = Some(reason.clone());
                on_event(StreamEvent::Finished {
                    reason: Some(reason),
                });
            }
        }
    }

    /// Streamed reasoning details arrive in pieces with the same `index`: text fields are
    /// joined, the others (type, id, format) taken as they come.
    fn apply_reasoning_detail(&mut self, detail: serde_json::Value) {
        let serde_json::Value::Object(fields) = detail else {
            return;
        };
        let next = self.reasoning_details.len() as u64;
        let index = fields
            .get("index")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(next);
        let entry = self
            .reasoning_details
            .entry(index)
            .or_insert_with(|| serde_json::Value::Object(Default::default()));
        let serde_json::Value::Object(entry) = entry else {
            return;
        };
        for (name, value) in fields {
            let joined = matches!(name.as_str(), "text" | "summary" | "data" | "signature");
            match (entry.get_mut(&name), value) {
                (Some(serde_json::Value::String(old)), serde_json::Value::String(more))
                    if joined =>
                {
                    old.push_str(&more)
                }
                // A later piece without the value does not erase it.
                (Some(_), serde_json::Value::Null) => {}
                (_, value) => {
                    entry.insert(name, value);
                }
            }
        }
    }

    fn apply_tool_call(&mut self, delta: StreamToolCall, on_event: &mut impl FnMut(StreamEvent)) {
        let index = delta.index;
        let entry = self
            .tool_calls
            .entry(index)
            .or_insert_with(|| ToolCall::function(String::new(), String::new(), String::new()));
        if let Some(id) = delta.id.clone() {
            if !id.is_empty() {
                entry.id = id;
            }
        }
        if let Some(kind) = delta.kind.clone() {
            if !kind.is_empty() {
                entry.kind = kind;
            }
        }
        let mut name_fragment = None;
        let mut arguments_fragment = String::new();
        if let Some(function) = delta.function {
            if let Some(name) = function.name {
                entry.function.name.push_str(&name);
                name_fragment = Some(name);
            }
            if let Some(arguments) = function.arguments {
                entry.function.arguments.push_str(&arguments);
                arguments_fragment = arguments;
            }
        }
        on_event(StreamEvent::ToolCallDelta {
            index,
            id: delta.id,
            name: name_fragment,
            arguments_fragment,
        });
    }

    fn finish(self) -> ChatOutcome {
        let tool_calls = if self.tool_calls.is_empty() {
            None
        } else {
            Some(self.tool_calls.into_values().collect())
        };
        ChatOutcome {
            message: Message {
                role: Role::Assistant,
                content: if self.content.is_empty() {
                    None
                } else {
                    Some(self.content)
                },
                tool_calls,
                tool_call_id: None,
                reasoning_details: if self.reasoning_details.is_empty() {
                    None
                } else {
                    Some(serde_json::Value::Array(
                        self.reasoning_details.into_values().collect(),
                    ))
                },
            },
            finish_reason: self.finish_reason,
            usage: self.usage,
            id: self.id,
            model: self.model,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ModelsResponse {
    #[serde(default)]
    data: Vec<ModelInfo>,
}

#[derive(Debug, Deserialize)]
struct StreamChunk {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: StreamDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<StreamToolCall>>,
    /// OpenRouter and Ollama.
    #[serde(default)]
    reasoning: Option<String>,
    /// llama.cpp, vLLM, DeepSeek.
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning_details: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
struct StreamToolCall {
    #[serde(default)]
    index: u32,
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    function: Option<StreamFunction>,
}

#[derive(Debug, Deserialize)]
struct StreamFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

fn endpoint(base_url: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

fn check_status(response: &mut ureq::http::Response<ureq::Body>) -> Result<(), LlmError> {
    let status = response.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(());
    }
    let retry_after = retry_after(response.headers());
    let message = read_error_message(response);
    Err(status_error(status, message, retry_after))
}

fn retry_after(headers: &ureq::http::HeaderMap) -> Option<u64> {
    headers
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
}

fn read_error_message(response: &mut ureq::http::Response<ureq::Body>) -> String {
    response
        .body_mut()
        .read_to_string()
        .ok()
        .and_then(|body| extract_error_message(&body))
        .unwrap_or_default()
}

fn status_error(status: u16, message: String, retry_after: Option<u64>) -> LlmError {
    let message = if message.is_empty() {
        default_message(status)
    } else {
        message
    };
    match status {
        401 => LlmError::Unauthorized { message },
        404 => LlmError::NotFound { message },
        429 => LlmError::RateLimited {
            message,
            retry_after,
        },
        status if (500..600).contains(&status) => LlmError::Server { status, message },
        status => LlmError::Http { status, message },
    }
}

fn default_message(status: u16) -> String {
    match status {
        401 => "unauthorized",
        404 => "not found",
        429 => "rate limited",
        status if status >= 500 => "server error",
        _ => "HTTP error",
    }
    .to_owned()
}

fn extract_error_message(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let message = value
        .pointer("/error/message")
        .and_then(serde_json::Value::as_str)
        .or_else(|| value.get("message").and_then(serde_json::Value::as_str))
        .or_else(|| value.get("error").and_then(serde_json::Value::as_str))?;
    Some(truncate(message, 2000))
}

fn truncate(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

fn map_ureq_error(error: ureq::Error) -> LlmError {
    match error {
        ureq::Error::Timeout(_) => LlmError::Timeout,
        ureq::Error::StatusCode(status) => LlmError::Http {
            status,
            message: default_message(status),
        },
        ureq::Error::Io(error) if error.kind() == ErrorKind::TimedOut => LlmError::Timeout,
        ureq::Error::HostNotFound => LlmError::Network("host not found".to_owned()),
        other => LlmError::Network(other.to_string()),
    }
}

fn map_io_error(error: std::io::Error) -> LlmError {
    if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) {
        LlmError::Timeout
    } else {
        map_ureq_error(ureq::Error::from(error))
    }
}
