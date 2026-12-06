use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use rx_llm::client::{Client, LlmError};
use rx_llm::provider::Provider;
use rx_llm::secrets::{MemoryStore, SecretStore};
use rx_llm::types::{ChatRequest, Message, StreamEvent, Tool, ToolChoice};
use serde_json::{json, Value};
use tiny_http::{Header, Response, Server};

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: String,
}

struct Reply {
    status: u16,
    content_type: &'static str,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "application/json",
            headers: Vec::new(),
            body: body.into(),
        }
    }

    fn sse(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            content_type: "text/event-stream",
            headers: Vec::new(),
            body: body.into(),
        }
    }

    fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

fn spawn_mock(reply: Reply, recorded: Arc<Mutex<Option<Recorded>>>) -> (String, JoinHandle<()>) {
    let server = Server::http("127.0.0.1:0").expect("start mock server");
    let port = server
        .server_addr()
        .to_ip()
        .expect("mock server has a TCP address")
        .port();
    let handle = thread::spawn(move || {
        if let Ok(mut request) = server.recv() {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            let record = Recorded {
                method: request.method().as_str().to_owned(),
                url: request.url().to_owned(),
                headers: request
                    .headers()
                    .iter()
                    .map(|header| {
                        (
                            header.field.as_str().to_string(),
                            header.value.as_str().to_string(),
                        )
                    })
                    .collect(),
                body,
            };
            *recorded.lock().unwrap() = Some(record);

            let mut response = Response::from_string(reply.body)
                .with_status_code(reply.status)
                .with_header(
                    Header::from_bytes(&b"Content-Type"[..], reply.content_type.as_bytes())
                        .expect("valid content type"),
                );
            for (name, value) in reply.headers {
                response = response.with_header(
                    Header::from_bytes(name.as_bytes(), value.as_bytes())
                        .expect("valid response header"),
                );
            }
            let _ = request.respond(response);
        }
    });
    (format!("http://127.0.0.1:{port}"), handle)
}

fn provider(base_url: &str) -> Provider {
    Provider::new("mock", format!("{base_url}/v1"))
}

fn client(base_url: &str, store: MemoryStore) -> Client {
    Client::new(provider(base_url), Box::new(store))
}

fn header<'a>(record: &'a Recorded, name: &str) -> Option<&'a str> {
    record
        .headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn sse_body(chunks: &[Value]) -> String {
    let mut body = String::new();
    for chunk in chunks {
        body.push_str("data: ");
        body.push_str(&chunk.to_string());
        body.push_str("\n\n");
    }
    body.push_str("data: ");
    body.push_str(concat!("[", "DONE", "]"));
    body.push_str("\n\n");
    body
}

#[test]
fn lists_models_with_optional_openrouter_fields() {
    let recorded = Arc::new(Mutex::new(None));
    let (base, handle) = spawn_mock(
        Reply::json(
            200,
            r#"{"data":[{"id":"openai/gpt-4o","name":"GPT-4o","context_length":128000},{"id":"mistral"}]}"#,
        ),
        Arc::clone(&recorded),
    );

    let models = client(&base, MemoryStore::new()).list_models().unwrap();
    handle.join().unwrap();

    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "openai/gpt-4o");
    assert_eq!(models[0].name.as_deref(), Some("GPT-4o"));
    assert_eq!(models[0].context_length, Some(128_000));
    assert_eq!(models[1].id, "mistral");
    assert_eq!(models[1].name, None);

    let record = recorded.lock().unwrap().clone().unwrap();
    assert_eq!(record.method, "GET");
    assert_eq!(record.url, "/v1/models");
}

#[test]
fn missing_models_endpoint_falls_back_to_manual_model() {
    let recorded = Arc::new(Mutex::new(None));
    let (base, handle) = spawn_mock(
        Reply::json(404, r#"{"error":{"message":"not found"}}"#),
        Arc::clone(&recorded),
    );

    let models = client(&base, MemoryStore::new())
        .list_models_or("manual-model")
        .unwrap();
    handle.join().unwrap();

    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "manual-model");
}

#[test]
fn streams_text_deltas_and_finish_reason() {
    let recorded = Arc::new(Mutex::new(None));
    let body = sse_body(&[
        json!({"id":"chat-1","model":"mock-model","choices":[{"index":0,"delta":{"role":"assistant","content":"Hel"}}]}),
        json!({"choices":[{"index":0,"delta":{"content":"lo"}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}),
    ]);
    let (base, handle) = spawn_mock(Reply::sse(body), Arc::clone(&recorded));

    let mut events = Vec::new();
    let outcome = client(&base, MemoryStore::new())
        .chat_stream(
            ChatRequest::new("mock-model", vec![Message::user("hi")]),
            Arc::new(AtomicBool::new(false)),
            |event| events.push(event),
        )
        .unwrap();
    handle.join().unwrap();

    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, StreamEvent::TextDelta(_)))
            .count(),
        2
    );
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::Finished { reason: Some(reason) } if reason == "stop"
    )));
    assert!(events
        .iter()
        .any(|event| matches!(event, StreamEvent::Usage(_))));
    assert_eq!(outcome.message.content.as_deref(), Some("Hello"));
    assert_eq!(outcome.finish_reason.as_deref(), Some("stop"));
    assert_eq!(outcome.usage.unwrap().total_tokens, Some(5));
    assert_eq!(outcome.id.as_deref(), Some("chat-1"));
    assert_eq!(outcome.model.as_deref(), Some("mock-model"));

    let record = recorded.lock().unwrap().clone().unwrap();
    let request: Value = serde_json::from_str(&record.body).unwrap();
    assert_eq!(request["model"], "mock-model");
    assert_eq!(request["stream"], true);
    assert_eq!(header(&record, "Authorization"), None);
}

#[test]
fn assembles_tool_calls_from_streamed_argument_fragments() {
    let recorded = Arc::new(Mutex::new(None));
    let body = sse_body(&[
        json!({"choices":[{"index":0,"delta":{"tool_calls":[
            {"index":0,"id":"call_a","type":"function","function":{"name":"get_weather","arguments":"{\"loc"}},
            {"index":1,"id":"call_b","type":"function","function":{"name":"get_time","arguments":"{\"tz"}}
        ]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[
            {"index":0,"function":{"arguments":"ation\":"}},
            {"index":1,"function":{"arguments":"\":\"UTC"}}
        ]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[
            {"index":0,"function":{"arguments":"\"Paris\"}"}},
            {"index":1,"function":{"arguments":"\"}"}}
        ]}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
    ]);
    let (base, handle) = spawn_mock(Reply::sse(body), Arc::clone(&recorded));

    let mut deltas = 0;
    let outcome = client(&base, MemoryStore::new())
        .chat_stream(
            ChatRequest::new("mock-model", vec![Message::user("weather?")]),
            Arc::new(AtomicBool::new(false)),
            |event| {
                if let StreamEvent::ToolCallDelta {
                    arguments_fragment, ..
                } = event
                {
                    if !arguments_fragment.is_empty() {
                        deltas += 1;
                    }
                }
            },
        )
        .unwrap();
    handle.join().unwrap();

    assert_eq!(deltas, 6);
    let tool_calls = outcome.message.tool_calls.unwrap();
    assert_eq!(tool_calls.len(), 2);
    assert_eq!(tool_calls[0].id, "call_a");
    assert_eq!(tool_calls[0].function.name, "get_weather");
    assert_eq!(tool_calls[0].function.arguments, r#"{"location":"Paris"}"#);
    assert_eq!(tool_calls[1].id, "call_b");
    assert_eq!(tool_calls[1].function.name, "get_time");
    assert_eq!(tool_calls[1].function.arguments, r#"{"tz":"UTC"}"#);
    assert_eq!(outcome.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(outcome.message.content, None);
}

#[test]
fn non_streaming_chat_returns_assistant_message() {
    let recorded = Arc::new(Mutex::new(None));
    let response = json!({
        "id": "chat-2",
        "model": "mock-model",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "Hi there"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 4, "completion_tokens": 2, "total_tokens": 6}
    });
    let (base, handle) = spawn_mock(
        Reply::json(200, response.to_string()),
        Arc::clone(&recorded),
    );

    let outcome = client(&base, MemoryStore::new())
        .chat(ChatRequest::new(
            "mock-model",
            vec![Message::system("be brief"), Message::user("hello")],
        ))
        .unwrap();
    handle.join().unwrap();

    assert_eq!(outcome.message.content.as_deref(), Some("Hi there"));
    assert_eq!(outcome.message.role, rx_llm::types::Role::Assistant);
    assert_eq!(outcome.finish_reason.as_deref(), Some("stop"));
    assert_eq!(outcome.usage.unwrap().total_tokens, Some(6));

    let record = recorded.lock().unwrap().clone().unwrap();
    let request: Value = serde_json::from_str(&record.body).unwrap();
    assert_eq!(request["stream"], false);
    assert_eq!(request["messages"][0]["role"], "system");
}

#[test]
fn maps_http_errors_from_json_error_messages() {
    for status in [401_u16, 404, 429, 500] {
        let recorded = Arc::new(Mutex::new(None));
        let mut reply = Reply::json(status, r#"{"error":{"message":"bad things happened"}}"#);
        if status == 429 {
            reply = reply.with_header("Retry-After", "7");
        }
        let (base, handle) = spawn_mock(reply, Arc::clone(&recorded));

        let error = client(&base, MemoryStore::new())
            .chat(ChatRequest::new("mock-model", vec![Message::user("hi")]))
            .unwrap_err();
        handle.join().unwrap();

        match status {
            401 => assert!(matches!(
                error,
                LlmError::Unauthorized { message } if message == "bad things happened"
            )),
            404 => assert!(matches!(
                error,
                LlmError::NotFound { message } if message == "bad things happened"
            )),
            429 => assert!(matches!(
                error,
                LlmError::RateLimited {
                    message,
                    retry_after: Some(7)
                } if message == "bad things happened"
            )),
            500 => assert!(matches!(
                error,
                LlmError::Server {
                    status: 500,
                    message
                } if message == "bad things happened"
            )),
            _ => unreachable!(),
        }
    }
}

#[test]
fn cancellation_stops_a_stream() {
    let recorded = Arc::new(Mutex::new(None));
    let body = sse_body(&[
        json!({"choices":[{"index":0,"delta":{"content":"first"}}]}),
        json!({"choices":[{"index":0,"delta":{"content":"second"}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
    ]);
    let (base, handle) = spawn_mock(Reply::sse(body), Arc::clone(&recorded));

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_from_callback = Arc::clone(&cancel);
    let text_events = Arc::new(AtomicUsize::new(0));
    let text_events_from_callback = Arc::clone(&text_events);
    let error = client(&base, MemoryStore::new())
        .chat_stream(
            ChatRequest::new("mock-model", vec![Message::user("hi")]),
            cancel,
            move |event| {
                if matches!(event, StreamEvent::TextDelta(_)) {
                    text_events_from_callback.fetch_add(1, Ordering::Relaxed);
                    cancel_from_callback.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap_err();
    handle.join().unwrap();

    assert!(matches!(error, LlmError::Cancelled));
    assert_eq!(text_events.load(Ordering::Relaxed), 1);
}

#[test]
fn request_contains_model_tools_auth_and_extra_headers() {
    let recorded = Arc::new(Mutex::new(None));
    let response = json!({
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok"},
            "finish_reason": "stop"
        }]
    });
    let (base, handle) = spawn_mock(
        Reply::json(200, response.to_string()),
        Arc::clone(&recorded),
    );

    let store = MemoryStore::new();
    store.set("openrouter-key", "secret-value").unwrap();
    let provider = provider(&base)
        .with_api_key_ref("openrouter-key")
        .with_header("X-Custom", "yes");
    let request = ChatRequest::new("test-model", vec![Message::user("hi")])
        .with_tools(vec![Tool::function(
            "lookup",
            "Look something up",
            json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        )])
        .with_tool_choice(ToolChoice::Mode(rx_llm::types::ToolChoiceMode::Auto));

    Client::new(provider, Box::new(store))
        .chat(request)
        .unwrap();
    handle.join().unwrap();

    let record = recorded.lock().unwrap().clone().unwrap();
    let body: Value = serde_json::from_str(&record.body).unwrap();
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["tools"][0]["function"]["name"], "lookup");
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(
        header(&record, "Authorization"),
        Some("Bearer secret-value")
    );
    assert_eq!(header(&record, "X-Custom"), Some("yes"));
}

#[test]
fn authorization_header_is_omitted_without_a_key() {
    let recorded = Arc::new(Mutex::new(None));
    let response = json!({
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok"},
            "finish_reason": "stop"
        }]
    });
    let (base, handle) = spawn_mock(
        Reply::json(200, response.to_string()),
        Arc::clone(&recorded),
    );

    let provider = provider(&base).with_api_key_ref("missing-key");
    Client::new(provider, Box::new(MemoryStore::new()))
        .chat(ChatRequest::new("mock-model", vec![Message::user("hi")]))
        .unwrap();
    handle.join().unwrap();

    let record = recorded.lock().unwrap().clone().unwrap();
    assert_eq!(header(&record, "Authorization"), None);
}

#[test]
fn provider_options_are_sent_with_the_request() {
    use rx_llm::{ReasoningEffort, RequestOptions};

    let recorded = Arc::new(Mutex::new(None));
    let body = sse_body(&[json!({"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]})]);
    let (base, handle) = spawn_mock(Reply::sse(body), Arc::clone(&recorded));
    let options = RequestOptions {
        reasoning_effort: Some(ReasoningEffort::High),
        temperature: Some(0.25),
        max_output_tokens: Some(300),
    };
    let client = Client::new(
        provider(&base).with_options(options),
        Box::new(MemoryStore::new()),
    );
    client
        .chat_stream(
            ChatRequest::new("m", vec![Message::user("hi")]),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
    handle.join().unwrap();

    let record = recorded.lock().unwrap().clone().unwrap();
    let request: Value = serde_json::from_str(&record.body).unwrap();
    // A local server speaks the OpenAI-compatible dialect.
    assert_eq!(request["reasoning_effort"], "high");
    assert_eq!(request["temperature"], 0.25);
    assert_eq!(request["max_tokens"], 300);
    assert!(request.get("reasoning").is_none());
}

#[test]
fn default_options_add_no_fields() {
    let recorded = Arc::new(Mutex::new(None));
    let body = sse_body(&[json!({"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]})]);
    let (base, handle) = spawn_mock(Reply::sse(body), Arc::clone(&recorded));
    client(&base, MemoryStore::new())
        .chat_stream(
            ChatRequest::new("m", vec![Message::user("hi")]),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
    handle.join().unwrap();

    let record = recorded.lock().unwrap().clone().unwrap();
    let request: Value = serde_json::from_str(&record.body).unwrap();
    for field in [
        "reasoning_effort",
        "reasoning",
        "temperature",
        "max_tokens",
        "max_completion_tokens",
    ] {
        assert!(request.get(field).is_none(), "{field} was sent");
    }
}

#[test]
fn streams_reasoning_and_keeps_reasoning_details() {
    let recorded = Arc::new(Mutex::new(None));
    let body = sse_body(&[
        json!({"choices":[{"delta":{"reasoning":"Let me ","reasoning_details":[{"type":"reasoning.text","text":"Let me ","index":0,"format":"anthropic-claude-v1"}]}}]}),
        json!({"choices":[{"delta":{"reasoning":"think.","reasoning_details":[{"type":"reasoning.text","text":"think.","index":0,"signature":null}]}}]}),
        json!({"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"","index":0,"signature":"sig"}]}}]}),
        json!({"choices":[{"delta":{"reasoning_content":"local"}}]}),
        json!({"choices":[{"delta":{"content":"Done"},"finish_reason":"stop"}]}),
    ]);
    let (base, handle) = spawn_mock(Reply::sse(body), Arc::clone(&recorded));

    let mut reasoning = String::new();
    let outcome = client(&base, MemoryStore::new())
        .chat_stream(
            ChatRequest::new("m", vec![Message::user("hi")]),
            Arc::new(AtomicBool::new(false)),
            |event| {
                if let StreamEvent::ReasoningDelta(text) = event {
                    reasoning.push_str(&text);
                }
            },
        )
        .unwrap();
    handle.join().unwrap();

    assert_eq!(reasoning, "Let me think.local");
    assert_eq!(outcome.message.content.as_deref(), Some("Done"));
    assert_eq!(
        outcome.message.reasoning_details,
        Some(json!([{
            "type": "reasoning.text",
            "text": "Let me think.",
            "index": 0,
            "format": "anthropic-claude-v1",
            "signature": "sig"
        }]))
    );
}
