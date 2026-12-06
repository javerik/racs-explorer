# rx-llm

Blocking client for OpenAI-compatible chat-completion APIs. It supports:

- provider presets for OpenRouter, Ollama, LM Studio, llama.cpp and custom endpoints,
- model listing via `GET /models` (with a manual-model fallback),
- streaming chat completions over SSE and non-streaming requests,
- assistant tool calls assembled from streamed argument fragments,
- cancellation, configurable timeouts and typed HTTP errors,
- API keys in the OS keyring (Secret Service on Linux, Credential Manager on Windows).

The client uses `ureq` 3 with rustls and is deliberately synchronous. Run it on a
worker thread; never call it from the GUI thread.

## Provider and secrets

```rust
use rx_llm::{Client, KeyringStore, ProviderPreset};

let provider = ProviderPreset::OpenRouter
    .to_provider()
    .with_api_key_ref("openrouter") // keyring entry name, not the key
    .with_default_model("openai/gpt-4o");

let client = Client::new(provider, Box::new(KeyringStore::new()));
let models = client.list_models_or("openai/gpt-4o")?;
# Ok::<(), rx_llm::LlmError>(())
```

`Provider::api_key_ref` is stored in the settings file; the secret itself lives in
the OS credential store under the service name `racs-explorer`. Use
`MemoryStore` in tests. Neither store's `Debug` output exposes secrets.

## Streaming chat

```rust
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use rx_llm::{ChatRequest, Message, StreamEvent};

let request = ChatRequest::new("openai/gpt-4o", vec![Message::user("Hello")]);
let cancel = Arc::new(AtomicBool::new(false));
let outcome = client.chat_stream(request, cancel, |event| match event {
    StreamEvent::TextDelta(text) => print!("{text}"),
    _ => {}
})?;
# Ok::<(), rx_llm::LlmError>(())
```

`chat()` performs the same request without streaming. Requests support `tools`,
`tool_choice`, `temperature`, `max_tokens` and the usual system/user/assistant/tool
messages. The stream returns `StreamEvent::TextDelta`, `ToolCallDelta`, `Usage`
and `Finished`; the final `ChatOutcome` contains the assembled assistant message,
including complete tool calls.

Errors map to `LlmError`: `Unauthorized` (401), `NotFound` (404), `RateLimited`
(429, including `Retry-After`), `Server` (5xx), plus `Http`, `Network`, `Decode`,
`Cancelled` and `Timeout`. Default timeouts are 10 s connect and 120 s per read.

## Tests

Integration tests run against a local `tiny_http` mock server:

```sh
cargo test -p rx-llm
```
