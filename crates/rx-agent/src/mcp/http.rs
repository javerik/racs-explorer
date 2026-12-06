//! Streamable HTTP on localhost: one endpoint, `/mcp`.

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use tiny_http::{Method, Request, Server, StatusCode};

use super::{Body, Call, Headers, Mcp, PendingCall, Status};

const PATH: &str = "/mcp";
const MAX_BODY: u64 = 4 << 20;
/// Calls that take longer are answered as an event stream, whose comments keep clients from giving up.
const QUICK: Duration = Duration::from_secs(1);
const KEEP_ALIVE: Duration = Duration::from_secs(10);

/// Serves until it is dropped. Calls in progress still get their result.
pub struct McpServer {
    http: Arc<Server>,
    mcp: Arc<Mcp>,
    port: u16,
}

impl McpServer {
    /// Port 0: any free port.
    pub fn start(port: u16, token: String, call: Call) -> Result<Self, String> {
        let http = Server::http(("127.0.0.1", port)).map_err(|e| format!("port {port}: {e}"))?;
        let port = http.server_addr().to_ip().map_or(port, |a| a.port());
        let http = Arc::new(http);
        let mcp = Arc::new(Mcp::new(token, call));
        let (requests, shared) = (http.clone(), mcp.clone());
        std::thread::spawn(move || {
            for request in requests.incoming_requests() {
                let mcp = shared.clone();
                // Tool calls wait for the user.
                std::thread::spawn(move || {
                    if let Err(e) = serve(&mcp, request) {
                        log::debug!("MCP client: {e}");
                    }
                });
            }
        });
        Ok(Self { http, mcp, port })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}{PATH}", self.port)
    }

    /// Every request needs it as `Authorization: Bearer <token>`.
    pub fn token(&self) -> String {
        self.mcp.token()
    }

    pub fn status(&self) -> Status {
        self.mcp.status()
    }

    /// See [`Mcp::disconnect_all`].
    pub fn disconnect_all(&self) {
        self.mcp.disconnect_all();
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.http.unblock();
    }
}

fn serve(mcp: &Mcp, mut request: Request) -> io::Result<()> {
    let header = |name: &'static str| {
        let header = request.headers().iter().find(|h| h.field.equiv(name));
        header.map(|h| h.value.to_string())
    };
    // A website the user visits must not get through, whatever its host name resolves to.
    if header("Origin").is_some_and(|origin| !is_local(&origin)) {
        return respond(request, 403, &[], "");
    }
    if request.url().split('?').next() != Some(PATH) {
        return respond(request, 404, &[], "");
    }
    let token = header("Authorization");
    let token = token.as_deref().and_then(|t| t.strip_prefix("Bearer "));
    if !token.is_some_and(|token| same(token, &mcp.token())) {
        return respond(request, 401, &[("WWW-Authenticate", "Bearer")], "");
    }
    let headers = Headers {
        session: header("Mcp-Session-Id"),
        version: header("MCP-Protocol-Version"),
        method: header("Mcp-Method"),
        name: header("Mcp-Name"),
    };
    let streams = header("Accept").is_some_and(|a| a.contains("text/event-stream"));
    match request.method() {
        Method::Post => {}
        Method::Delete => {
            let ended = headers.session.map(|id| mcp.end_session(&id));
            let status = ended.map_or(400, |ended| if ended { 200 } else { 404 });
            return respond(request, status, &[], "");
        }
        _ => return respond(request, 405, &[("Allow", "POST, DELETE")], ""),
    }

    let mut body = Vec::new();
    let reader = request.as_reader();
    reader.take(MAX_BODY + 1).read_to_end(&mut body)?;
    if body.len() as u64 > MAX_BODY {
        return respond(request, 413, &[], "");
    }
    let response = mcp.handle(&headers, &body);
    let body = match response.body {
        Body::Empty => return respond(request, response.status, &[], ""),
        Body::Json(body) => body,
        Body::Call(call) => return respond_call(request, &call, streams),
    };
    let session = response.session.as_deref();
    let session: Vec<_> = session
        .map(|id| ("Mcp-Session-Id", id))
        .into_iter()
        .collect();
    respond(request, response.status, &session, &body.to_string())
}

fn is_local(origin: &str) -> bool {
    let Some(host) = origin.strip_prefix("http://") else {
        return false;
    };
    let (host, port) = host.split_once(':').unwrap_or((host, "80"));
    matches!(host, "localhost" | "127.0.0.1") && port.parse::<u16>().is_ok()
}

/// Takes the same time wherever the difference is.
fn same(a: &str, b: &str) -> bool {
    let differences = a.bytes().zip(b.bytes()).fold(0, |d, (a, b)| d | (a ^ b));
    a.len() == b.len() && differences == 0
}

/// Writes the beginning of a response. Connections are not used again: those that are open when the
/// server stops would never get an answer.
fn head(out: &mut dyn Write, status: u16, headers: &[(&str, &str)]) -> io::Result<()> {
    let reason = StatusCode(status).default_reason_phrase();
    write!(out, "HTTP/1.1 {status} {reason}\r\nConnection: close\r\n")?;
    for (name, value) in headers {
        write!(out, "{name}: {value}\r\n")?;
    }
    Ok(())
}

fn respond(request: Request, status: u16, headers: &[(&str, &str)], body: &str) -> io::Result<()> {
    let mut out = request.into_writer();
    head(&mut out, status, headers)?;
    if !body.is_empty() {
        write!(out, "Content-Type: application/json\r\n")?;
    }
    write!(out, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    out.flush()
}

fn respond_call(request: Request, call: &PendingCall, streams: bool) -> io::Result<()> {
    let mut result = call.wait(QUICK);
    while result.is_none() && !streams {
        result = call.wait(KEEP_ALIVE);
    }
    if let Some(result) = result {
        return respond(request, 200, &[], &result.to_string());
    }

    let mut out = request.into_writer();
    let headers = [
        ("Content-Type", "text/event-stream"),
        ("Cache-Control", "no-cache"),
        ("X-Accel-Buffering", "no"),
        ("Transfer-Encoding", "chunked"),
    ];
    head(&mut out, 200, &headers)?;
    write!(out, "\r\n")?;
    let event = |result: Json| format!("event: message\ndata: {result}\n\n");
    loop {
        let result = call.wait(KEEP_ALIVE).map(event);
        let text = result.as_deref().unwrap_or(":\n\n");
        write!(out, "{:x}\r\n{text}\r\n", text.len())?;
        if result.is_some() {
            write!(out, "0\r\n\r\n")?;
            return out.flush();
        }
        // Fails when the client is gone.
        out.flush()?;
    }
}
