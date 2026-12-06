//! `rx.http` and `rx.json` against local `tiny_http` servers and small permission gates.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use rx_script::api::{HttpApi, JsonApi};
use rx_script::{
    AllowAll, Capability, Denied, Origin, PermissionGate, ScriptConfig, ScriptInfo, ScriptRuntime,
    ScriptState,
};
use tiny_http::{Header, Request, Response, Server};

struct Gate {
    allowed: Vec<String>,
    seen: Mutex<Vec<String>>,
}

impl Gate {
    fn new(allowed: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            allowed: allowed.iter().map(|host| (*host).to_owned()).collect(),
            seen: Mutex::new(Vec::new()),
        })
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl PermissionGate for Gate {
    fn check(&self, _: &ScriptInfo, capability: &Capability) -> Result<(), Denied> {
        let Capability::NetHttp { hosts } = capability else {
            return Err(Denied {
                capability: capability.clone(),
                reason: "only HTTP is allowed here".into(),
            });
        };
        self.seen.lock().unwrap().extend(hosts.iter().cloned());
        if hosts
            .iter()
            .all(|host| self.allowed.iter().any(|allowed| allowed == host))
        {
            Ok(())
        } else {
            Err(Denied {
                capability: capability.clone(),
                reason: "host not allowed".into(),
            })
        }
    }
}

#[derive(Default, Debug)]
struct Seen {
    method: String,
    url: String,
    header: Option<String>,
    body: String,
}

fn serve<F>(handler: F) -> SocketAddr
where
    F: Fn(Request) + Send + 'static,
{
    let server = Server::http("127.0.0.1:0").unwrap();
    let address = server.server_addr().to_ip().unwrap();
    thread::spawn(move || {
        for request in server.incoming_requests() {
            handler(request);
        }
    });
    address
}

fn seen_request(request: &mut Request) -> Seen {
    let mut body = String::new();
    request.as_reader().read_to_string(&mut body).unwrap();
    Seen {
        method: request.method().as_str().to_owned(),
        url: request.url().to_owned(),
        header: request
            .headers()
            .iter()
            .find(|header| header.field.equiv("x-test"))
            .map(|header| header.value.as_str().to_owned()),
        body,
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).unwrap()
}

fn run(source: &str, gate: Arc<dyn PermissionGate>) -> (ScriptState, Vec<String>) {
    let (runtime, host) = ScriptRuntime::new(ScriptConfig {
        modules: vec![Arc::new(HttpApi), Arc::new(JsonApi)],
        ..Default::default()
    });
    let state = runtime.spawn(source, Origin::Console, gate).join();
    let output = host.output.try_iter().map(|output| output.text).collect();
    (state, output)
}

fn failure(state: &ScriptState) -> String {
    match state {
        ScriptState::Failed(error) => error.clone(),
        state => panic!("expected a failed script, got {state:?}"),
    }
}

#[test]
fn get_sends_headers_and_returns_status_headers_and_body() {
    let seen = Arc::new(Mutex::new(None));
    let handler_seen = seen.clone();
    let server = serve(move |mut request| {
        *handler_seen.lock().unwrap() = Some(seen_request(&mut request));
        let response = Response::from_string("hi")
            .with_status_code(201)
            .with_header(header("X-Reply", "ok"));
        request.respond(response).unwrap();
    });
    let url = format!("http://{server}/hello?x=1");
    let gate = Gate::new(&["127.0.0.1"]);

    let (state, output) = run(
        &format!(
            r#"local r = rx.http.get("{url}", {{ headers = {{ ["x-test"] = "yes" }} }})
               print(r.status, r.body, r.headers["x-reply"])"#
        ),
        gate,
    );
    assert_eq!(state, ScriptState::Finished);
    assert_eq!(output, ["201\thi\tok"]);

    let seen = seen.lock().unwrap().take().unwrap();
    assert_eq!(seen.method, "GET");
    assert_eq!(seen.url, "/hello?x=1");
    assert_eq!(seen.header.as_deref(), Some("yes"));
}

#[test]
fn post_and_request_send_bodies() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let handler_seen = seen.clone();
    let server = serve(move |mut request| {
        let request_seen = seen_request(&mut request);
        let body = format!("{} {}", request_seen.method, request_seen.body);
        handler_seen.lock().unwrap().push(request_seen);
        request.respond(Response::from_string(body)).unwrap();
    });
    let url = format!("http://{server}/post");

    let (state, output) = run(
        &format!(
            r#"local a = rx.http.post("{url}", "one", {{ headers = {{ ["X-Test"] = "post" }} }})
               print(a.status, a.body)
               local b = rx.http.request{{
                 method = "POST", url = "{url}", body = "two",
                 headers = {{ ["X-Test"] = "request" }},
               }}
               print(b.status, b.body, b.headers["content-type"])"#
        ),
        Arc::new(AllowAll),
    );
    assert_eq!(state, ScriptState::Finished);
    assert_eq!(output[0], "200\tPOST one");
    assert!(output[1].starts_with("200\tPOST two"));

    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].header.as_deref(), Some("post"));
    assert_eq!(seen[1].header.as_deref(), Some("request"));
}

#[test]
fn json_round_trip_keeps_null_and_empty_array() {
    let (state, output) = run(
        r#"local text = rx.json.encode({a = 1, b = {true, rx.json.null}, c = "x"}, {pretty = false})
           print(text)
           local value = rx.json.decode(text)
           print(value.a, value.b[1], value.b[2] == rx.json.null, value.c)
           print(rx.json.encode({}, {pretty = false}))
           print(rx.json.decode("null") == rx.json.null)
           print(rx.json.encode({a = 1}):find("\n") ~= nil)"#,
        Arc::new(AllowAll),
    );
    assert_eq!(state, ScriptState::Finished);
    assert_eq!(output[0], r#"{"a":1,"b":[true,null],"c":"x"}"#);
    assert_eq!(output[1], "1\ttrue\ttrue\tx");
    assert_eq!(output[2], "[]");
    assert_eq!(output[3], "true");
    assert_eq!(output[4], "true");
}

#[test]
fn host_denied_by_the_gate() {
    let gate = Gate::new(&["allowed.example"]);
    let (state, _) = run(r#"rx.http.get("https://denied.example/")"#, gate.clone());
    assert!(
        failure(&state).contains("permission denied: net-http"),
        "{state:?}"
    );
    assert_eq!(gate.seen(), ["denied.example"]);
}

#[test]
fn plain_http_to_a_remote_host_is_refused() {
    let gate = Gate::new(&["example.com"]);
    let (state, _) = run(r#"rx.http.get("http://example.com/")"#, gate.clone());
    let error = failure(&state);
    assert!(error.contains("refusing plain http"), "{error}");
    assert!(gate.seen().is_empty(), "{:?}", gate.seen());
}

#[test]
fn redirect_to_another_host_is_checked_again() {
    let target_hit = Arc::new(Mutex::new(false));
    let target_hit_handler = target_hit.clone();
    let target = serve(move |request| {
        *target_hit_handler.lock().unwrap() = true;
        request.respond(Response::from_string("target")).unwrap();
    });
    let source = serve(move |request| {
        let response = Response::empty(302).with_header(header(
            "Location",
            &format!("http://localhost:{}/target", target.port()),
        ));
        request.respond(response).unwrap();
    });
    let gate = Gate::new(&["127.0.0.1"]);

    let (state, _) = run(
        &format!(r#"rx.http.get("http://{source}/start")"#),
        gate.clone(),
    );
    assert!(
        failure(&state).contains("permission denied: net-http"),
        "{state:?}"
    );
    assert_eq!(gate.seen(), ["127.0.0.1", "localhost"]);
    assert!(!*target_hit.lock().unwrap());
}

#[test]
fn redirect_within_the_same_host_is_followed() {
    let server = serve(|request| {
        let response = if request.url() == "/start" {
            Response::empty(302)
                .with_header(header("Location", "/final"))
                .boxed()
        } else {
            Response::from_string("done").boxed()
        };
        request.respond(response).unwrap();
    });

    let (state, output) = run(
        &format!(
            r#"local r = rx.http.get("http://{server}/start")
               print(r.status, r.body)"#
        ),
        Gate::new(&["127.0.0.1"]),
    );
    assert_eq!(state, ScriptState::Finished);
    assert_eq!(output, ["200\tdone"]);
}

#[test]
fn timeout_is_reported() {
    let server = serve(|request| {
        thread::sleep(Duration::from_millis(300));
        request.respond(Response::from_string("late")).unwrap();
    });

    let (state, _) = run(
        &format!(r#"rx.http.request{{url = "http://{server}/slow", timeout_ms = 50}}"#),
        Gate::new(&["127.0.0.1"]),
    );
    let error = failure(&state);
    assert!(error.contains("timeout"), "{error}");
}

#[test]
fn oversized_response_is_refused() {
    let server = serve(|request| {
        let body = vec![b'x'; 16 * 1024 * 1024 + 1];
        request.respond(Response::from_data(body)).unwrap();
    });

    let (state, _) = run(
        &format!(r#"rx.http.get("http://{server}/large")"#),
        Gate::new(&["127.0.0.1"]),
    );
    let error = failure(&state);
    assert!(error.contains("16 MiB"), "{error}");
}
