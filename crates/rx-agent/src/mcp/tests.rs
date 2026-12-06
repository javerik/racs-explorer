//! A scripted client, against the protocol and against the real HTTP server.

use rx_script::Registry;

use super::*;
use crate::{call_tool, Reply, ToolCall, ToolHost};

struct Mock(Registry);

impl ToolHost for Mock {
    fn app_state(&mut self) -> Json {
        json!({"live": false})
    }

    fn registry(&mut self) -> Result<&Registry, String> {
        Ok(&self.0)
    }

    fn log(&mut self, _: usize) -> Vec<String> {
        Vec::new()
    }

    fn features(&mut self, _: String, reply: Reply) {
        reply.send(ToolResult::error("no camera open"));
    }

    fn frame_stats(&mut self, _: u32, _: Option<[u16; 4]>, _: Reply) {}

    /// Takes a while, like a user who reads the code.
    fn run_lua(&mut self, code: String, _: Duration, reply: Reply) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            reply.send(ToolResult::text(code));
        });
    }

    fn stop_script(&mut self, script: u64) -> Result<String, String> {
        Ok(format!("Script {script} stopped."))
    }

    fn screenshot(&mut self, reply: Reply) {
        reply.send(ToolResult::png(vec![1, 2, 3]));
    }
}

fn call() -> Call {
    Box::new(|client, tool, args| {
        assert_eq!(client, "test");
        let (reply, result) = Reply::new();
        match ToolCall::parse(tool, args) {
            Ok(call) => call_tool(&mut Mock(Registry::default()), call, reply),
            Err(e) => reply.send(ToolResult::error(e)),
        }
        result
    })
}

fn request(method: &str, params: Json) -> Json {
    json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params})
}

fn send(mcp: &Mcp, headers: &Headers, message: &Json) -> (u16, Json) {
    let response = mcp.handle(headers, message.to_string().as_bytes());
    let body = match response.body {
        Body::Empty => Json::Null,
        Body::Json(body) => body,
        Body::Call(call) => call.wait(Duration::from_secs(10)).unwrap(),
    };
    (response.status, body)
}

fn open_session(mcp: &Mcp) -> Headers {
    let params = json!({"protocolVersion": "2025-06-18", "clientInfo": {"name": "test"}});
    let body = request("initialize", params).to_string();
    let response = mcp.handle(&Headers::default(), body.as_bytes());
    let Body::Json(body) = response.body else {
        panic!("no result");
    };
    let result = &body["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["instructions"], INSTRUCTIONS);
    assert!(result["capabilities"]["tools"].is_object());
    Headers {
        session: response.session,
        version: Some("2025-06-18".into()),
        ..Headers::default()
    }
}

#[test]
fn session() {
    let mcp = Mcp::new(random_token(), call());
    let headers = open_session(&mcp);
    assert_eq!(mcp.status().client.as_deref(), Some("test"));
    let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(send(&mcp, &headers, &initialized), (202, Json::Null));
    let (_, pong) = send(&mcp, &headers, &request("ping", json!({})));
    assert_eq!(pong, json!({"jsonrpc": "2.0", "id": 7, "result": {}}));

    let (_, list) = send(&mcp, &headers, &request("tools/list", json!({})));
    let listed = list["result"]["tools"].as_array().unwrap();
    assert_eq!(listed.len(), tools().len());
    let run_lua = listed.iter().find(|t| t["name"] == "run_lua").unwrap();
    assert_eq!(run_lua["inputSchema"]["required"], json!(["code"]));
    assert_eq!(run_lua["annotations"]["readOnlyHint"], false);

    let tool = |name: &str| {
        let params = json!({"name": name, "arguments": {}});
        send(&mcp, &headers, &request("tools/call", params)).1
    };
    let state = &tool("get_app_state")["result"];
    let text = json!([{"type": "text", "text": "{\n  \"live\": false\n}"}]);
    assert_eq!(*state, json!({"content": text, "isError": false}));
    let image = json!({"type": "image", "data": "AQID", "mimeType": "image/png"});
    assert_eq!(tool("screenshot")["result"]["content"][0], image);
    assert_eq!(tool("get_features")["result"]["isError"], true);
    // Wrong arguments are for the model to correct.
    assert_eq!(tool("run_lua")["result"]["isError"], true);
    assert_eq!(mcp.status().last_call.as_deref(), Some("run_lua"));
    assert_eq!(tool("format_disk")["error"]["code"], INVALID_PARAMS);
}

#[test]
fn resources() {
    let mcp = Mcp::new(random_token(), call());
    let headers = open_session(&mcp);
    let (_, list) = send(&mcp, &headers, &request("resources/list", json!({})));
    let list = list["result"]["resources"].as_array().unwrap();
    assert!(list.iter().any(|r| r["name"] == "examples/ui_demo.lua"));
    for resource in list {
        let params = json!({"uri": resource["uri"]});
        let (_, read) = send(&mcp, &headers, &request("resources/read", params));
        let text = read["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(!text.is_empty());
    }
    let params = json!({"uri": "file:///etc/passwd"});
    let (_, read) = send(&mcp, &headers, &request("resources/read", params));
    assert_eq!(read["error"]["code"], INVALID_PARAMS);
}

#[test]
fn errors() {
    let mcp = Mcp::new(random_token(), call());
    let headers = open_session(&mcp);
    let code = |headers: &Headers, body: &str| match mcp.handle(headers, body.as_bytes()) {
        Response {
            status,
            body: Body::Json(body),
            ..
        } => (status, body["error"]["code"].as_i64().unwrap() as i32),
        _ => panic!("no error"),
    };
    assert_eq!(code(&headers, "{"), (400, PARSE_ERROR));
    assert_eq!(code(&headers, "[]"), (400, INVALID_REQUEST));
    let prompts = request("prompts/list", json!({})).to_string();
    assert_eq!(code(&headers, &prompts), (200, METHOD_NOT_FOUND));

    let ping = request("ping", json!({})).to_string();
    let none = Headers::default();
    assert_eq!(code(&none, &ping), (400, INVALID_REQUEST));
    let version = Some("1900-01-01".into());
    let old = Headers {
        version,
        ..headers.clone()
    };
    assert_eq!(code(&old, &ping), (400, UNSUPPORTED_VERSION));
    mcp.disconnect_all();
    assert_eq!(code(&headers, &ping), (404, INVALID_REQUEST));
    assert_eq!(mcp.status(), Status::default());
}

#[test]
fn without_session() {
    let mcp = Mcp::new(random_token(), call());
    let request = |method: &str, mut params: Json| {
        params["_meta"] = json!({
            META_VERSION: MODERN,
            META_CLIENT: {"name": "test"},
            META_CAPABILITIES: {},
        });
        request(method, params)
    };
    let headers = |method: &str, name: Option<&str>| Headers {
        session: None,
        version: Some(MODERN.into()),
        method: Some(method.into()),
        name: name.map(Into::into),
    };
    let method = "server/discover";
    let (status, body) = send(&mcp, &headers(method, None), &request(method, json!({})));
    let result = &body["result"];
    assert_eq!((status, &result["resultType"]), (200, &"complete".into()));
    assert_eq!(result["supportedVersions"][0], MODERN);
    assert!(result["ttlMs"].is_number() && result["cacheScope"].is_string());

    let call = request("tools/call", json!({"name": "get_app_state"}));
    // "get_app_state"
    let encoded = Some("=?base64?Z2V0X2FwcF9zdGF0ZQ==?=");
    for name in [Some("get_app_state"), encoded] {
        let (_, body) = send(&mcp, &headers("tools/call", name), &call);
        assert_eq!(body["result"]["isError"], false);
        assert_eq!(body["result"]["resultType"], "complete");
    }
    for name in [None, Some("run_lua")] {
        let (status, body) = send(&mcp, &headers("tools/call", name), &call);
        let code = &body["error"]["code"];
        assert_eq!((status, code), (400, &HEADER_MISMATCH.into()));
    }
    let method = "prompts/list";
    let (status, _) = send(&mcp, &headers(method, None), &request(method, json!({})));
    assert_eq!(status, 404);
}

struct Client {
    agent: ureq::Agent,
    server: McpServer,
    headers: Vec<(&'static str, String)>,
}

impl Client {
    fn new() -> Self {
        let config = ureq::Agent::config_builder().http_status_as_error(false);
        let server = McpServer::start(0, random_token(), call()).unwrap();
        Self {
            agent: config.build().into(),
            headers: vec![("Authorization", format!("Bearer {}", server.token()))],
            server,
        }
    }

    fn post_to(&self, url: &str, message: &Json) -> ureq::http::Response<ureq::Body> {
        let mut request = self.agent.post(url);
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        request.send(message.to_string()).unwrap()
    }

    fn post(&self, message: &Json) -> ureq::http::Response<ureq::Body> {
        self.post_to(&self.server.url(), message)
    }

    fn initialize(&mut self) {
        let params = json!({"protocolVersion": LEGACY[0], "clientInfo": {"name": "test"}});
        let response = self.post(&request("initialize", params));
        assert_eq!(response.status(), 200);
        let session = response.headers()["Mcp-Session-Id"].to_str().unwrap();
        self.headers.push(("Mcp-Session-Id", session.into()));
    }
}

#[test]
fn http_session() {
    let mut client = Client::new();
    let ping = request("ping", json!({}));
    assert_eq!(client.post(&ping).status(), 400);
    client.initialize();
    let mut response = client.post(&ping);
    assert_eq!(response.headers()["Content-Type"], "application/json");
    let text = response.body_mut().read_to_string().unwrap();
    assert!(text.contains("result"), "{text}");
    let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(client.post(&initialized).status(), 202);
    // Larger than what tiny_http reads in advance.
    let large = request("ping", json!({"x": "x".repeat(100_000)}));
    assert_eq!(client.post(&large).status(), 200);
    let huge = request("ping", json!({"x": "x".repeat(5 << 20)}));
    assert_eq!(client.post(&huge).status(), 413);

    let get = client.agent.get(client.server.url());
    let get = get.header("Authorization", &client.headers[0].1);
    assert_eq!(get.call().unwrap().status(), 405);
    for status in [200, 404] {
        let mut delete = client.agent.delete(client.server.url());
        for (name, value) in &client.headers {
            delete = delete.header(*name, value);
        }
        assert_eq!(delete.call().unwrap().status(), status);
    }
    assert_eq!(client.post(&ping).status(), 404);
}

#[test]
fn http_slow_calls() {
    let mut client = Client::new();
    client.initialize();
    let params = json!({"name": "run_lua", "arguments": {"code": "x"}});
    let call = request("tools/call", params);
    for (accept, content_type) in [
        ("application/json", "application/json"),
        ("application/json, text/event-stream", "text/event-stream"),
    ] {
        client.headers.push(("Accept", accept.into()));
        let mut response = client.post(&call);
        client.headers.pop();
        assert_eq!(response.headers()["Content-Type"], content_type);
        let text = response.body_mut().read_to_string().unwrap();
        let json = text.trim_start_matches("event: message\ndata: ").trim();
        let json: Json = serde_json::from_str(json).unwrap();
        assert_eq!(json["result"]["content"][0]["text"], "x");
    }
}

#[test]
fn http_security() {
    let mut client = Client::new();
    client.initialize();
    let ping = request("ping", json!({}));
    for (origin, status) in [
        ("http://localhost", 200),
        ("http://localhost:3000", 200),
        ("http://127.0.0.1:8790", 200),
        ("http://localhost.example.com", 403),
        ("http://example.com:8790", 403),
        ("https://example.com", 403),
        ("null", 403),
    ] {
        client.headers.push(("Origin", origin.into()));
        assert_eq!(client.post(&ping).status(), status, "{origin}");
        client.headers.pop();
    }
    let other = client.server.url().replace("/mcp", "/other");
    assert_eq!(client.post_to(&other, &ping).status(), 404);

    let right = client.headers[0].1.clone();
    for wrong in ["Bearer", "Bearer x", &right[..right.len() - 1]] {
        client.headers[0].1 = wrong.into();
        assert_eq!(client.post(&ping).status(), 401);
    }
    client.headers.remove(0);
    assert_eq!(client.post(&ping).status(), 401);
    // The old token does not bring clients back.
    client.headers.insert(0, ("Authorization", right));
    client.server.disconnect_all();
    assert_eq!(client.post(&ping).status(), 401);
}

#[test]
fn http_stops() {
    let Client { agent, server, .. } = Client::new();
    let url = server.url();
    drop(server);
    let stopped = |_| {
        std::thread::sleep(Duration::from_millis(10));
        agent.get(&url).call().is_err()
    };
    assert!((0..500).any(stopped));
}
