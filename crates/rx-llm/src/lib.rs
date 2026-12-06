#![forbid(unsafe_code)]
//! Blocking client for OpenAI-compatible chat-completion APIs.
//!
//! The crate supports provider presets (OpenRouter, Ollama, LM Studio and
//! llama.cpp), API keys stored in the operating system keyring, model listing,
//! streaming chat completions with tool calls, and SSE cancellation.
//!
//! All HTTP calls are **blocking**. Run the client on a worker thread; never
//! call it from the GUI thread. The request/response model mirrors the OpenAI
//! `/v1/chat/completions` API so local and hosted providers can be used with the
//! same code.

pub mod client;
pub mod options;
pub mod provider;
pub mod secrets;
pub mod types;

pub use client::{Client, LlmError, ModelInfo, DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT};
pub use options::{Dialect, ReasoningEffort, RequestOptions};
pub use provider::{Provider, ProviderPreset};
pub use secrets::{KeyringStore, MemoryStore, SecretError, SecretStore};
pub use types::{
    ChatOutcome, ChatRequest, ChatResponse, Choice, FunctionCall, FunctionDef, Message,
    NamedFunction, NamedToolChoice, Reasoning, Role, StreamEvent, Tool, ToolCall, ToolChoice,
    ToolChoiceMode, Usage,
};
