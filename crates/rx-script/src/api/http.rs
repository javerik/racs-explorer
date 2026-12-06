//! `rx.http`: blocking HTTP(S) requests on the script thread.
//!
//! Every request (including every redirect hop) asks the permission gate for
//! [`Capability::NetHttp`] with the target host, lowercased and without its port. Plain `http://` is
//! refused unless the host is `localhost`, `127.0.0.1` or `::1`, or the request passes
//! `insecure = true`. Redirects are followed by hand, at most five hops.
//!
//! Requests use `ureq` with rustls. The default timeout is 30 s and a response body may be at most
//! 16 MiB; both limits are checked while the script thread is blocked, not the GUI thread.

use std::collections::BTreeMap;
use std::time::Duration;

use rust_lua::{Error, Lua, Value};
use ureq::http::{Method, Response, Uri};
use ureq::{Agent, Body};

use crate::registry::{ApiModule, Binding, Registry};
use crate::value::HostValue;
use crate::{Capability, HostError, ScriptCtx};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY: u64 = 16 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

/// The `rx.http` namespace.
pub struct HttpApi;

impl ApiModule for HttpApi {
    fn name(&self) -> &'static str {
        "http"
    }

    fn install(&self, lua: &mut Lua, ctx: &ScriptCtx, reg: &mut Registry) -> Result<(), Error> {
        let request = Binding::new("http", "request")
            .signature("(opts: table): table")
            .doc(
                "Makes an HTTP(S) request. `opts` has `method` (default `GET`), `url`, `headers` \
                 (string to string), `body` (string), `timeout_ms` and `insecure` (allow plain \
                 `http://` to non-local hosts for this request and its redirects). Returns \
                 `{status = number, headers = table, body = string}`. Every host, including \
                 redirect targets, needs the `net-http` permission.",
            )
            .example("local r = rx.http.request{method = \"GET\", url = \"https://example.com/\"}\nprint(r.status)")
            .requires_scoped("net-http");
        reg.function(lua, ctx, request, |lua, ctx, opts: Value| {
            let opts = Options::from_table(lua, &opts)?;
            let url = opts
                .url
                .clone()
                .ok_or_else(|| Error::runtime("`url` is required"))?;
            let method = opts.method.clone().unwrap_or_else(|| "GET".into());
            perform(ctx, method, url, opts)?.into_lua(lua)
        })?;

        let get = Binding::new("http", "get")
            .signature("(url: string [, opts: table]): table")
            .doc("`rx.http.request` with method `GET`.")
            .example("local r = rx.http.get(\"https://example.com/\")\nprint(r.body)")
            .requires_scoped("net-http");
        reg.function(
            lua,
            ctx,
            get,
            |lua, ctx, (url, opts): (String, Option<Value>)| {
                let opts = Options::from_optional_table(lua, opts.as_ref())?;
                perform(ctx, "GET".into(), url, opts)?.into_lua(lua)
            },
        )?;

        let post = Binding::new("http", "post")
            .signature("(url: string, body: string [, opts: table]): table")
            .doc("`rx.http.request` with method `POST` and the given body.")
            .example("rx.http.post(\"https://example.com/api\", \"{\\\"value\\\":1}\", {headers = {[\"content-type\"] = \"application/json\"}})")
            .requires_scoped("net-http");
        reg.function(
            lua,
            ctx,
            post,
            |lua, ctx, (url, body, opts): (String, Value, Option<Value>)| {
                let opts = Options::from_optional_table(lua, opts.as_ref())?;
                let body = Some(bytes(lua, &body, "body")?);
                perform(ctx, "POST".into(), url, Options { body, ..opts })?.into_lua(lua)
            },
        )
    }
}

#[derive(Default)]
struct Options {
    method: Option<String>,
    url: Option<String>,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    timeout: Option<Duration>,
    insecure: bool,
}

impl Options {
    fn from_optional_table(lua: &mut Lua, value: Option<&Value>) -> Result<Self, Error> {
        match value {
            Some(value) if !value.is_nil() => Self::from_table(lua, value),
            _ => Ok(Self::default()),
        }
    }

    fn from_table(lua: &mut Lua, value: &Value) -> Result<Self, Error> {
        let HostValue::Map(map) = HostValue::from_lua(lua, value)? else {
            return Err(Error::runtime("the options must be a table"));
        };
        let method = text(&map, "method")?;
        let url = text(&map, "url")?;
        let headers = match map.get("headers") {
            Some(headers) => parse_headers(headers)?,
            None => Vec::new(),
        };
        let body = match map.get("body") {
            None | Some(HostValue::Nil) => None,
            Some(HostValue::Str(text)) => Some(text.as_bytes().to_vec()),
            Some(HostValue::Bytes(bytes)) => Some(bytes.clone()),
            Some(_) => return Err(Error::runtime("`body` must be a string")),
        };
        let timeout = match map.get("timeout_ms") {
            Some(timeout) => Some(parse_timeout(timeout)?),
            None => None,
        };
        let insecure = match map.get("insecure") {
            None | Some(HostValue::Nil) => false,
            Some(HostValue::Bool(value)) => *value,
            Some(_) => return Err(Error::runtime("`insecure` must be a boolean")),
        };
        Ok(Self {
            method,
            url,
            headers,
            body,
            timeout,
            insecure,
        })
    }
}

fn text(map: &BTreeMap<String, HostValue>, key: &str) -> Result<Option<String>, Error> {
    match map.get(key) {
        None | Some(HostValue::Nil) => Ok(None),
        Some(HostValue::Str(value)) => Ok(Some(value.clone())),
        Some(_) => Err(Error::runtime(format!("`{key}` must be a string"))),
    }
}

fn parse_headers(value: &HostValue) -> Result<Vec<(String, String)>, Error> {
    let HostValue::Map(headers) = value else {
        return Err(Error::runtime("`headers` must be a table of strings"));
    };
    headers
        .iter()
        .map(|(name, value)| {
            let value = match value {
                HostValue::Str(value) => value.clone(),
                HostValue::Int(value) => value.to_string(),
                HostValue::Float(value) => value.to_string(),
                HostValue::Bool(value) => value.to_string(),
                _ => return Err(Error::runtime("header values must be strings")),
            };
            Ok((name.clone(), value))
        })
        .collect()
}

fn parse_timeout(value: &HostValue) -> Result<Duration, Error> {
    let milliseconds = match value {
        HostValue::Int(value) => *value as f64,
        HostValue::Float(value) => *value,
        _ => return Err(Error::runtime("`timeout_ms` must be a number")),
    };
    if !milliseconds.is_finite() || milliseconds <= 0.0 {
        return Err(Error::runtime("`timeout_ms` must be positive"));
    }
    Duration::try_from_secs_f64(milliseconds / 1000.0)
        .map_err(|_| Error::runtime("`timeout_ms` is too large"))
}

fn bytes(lua: &mut Lua, value: &Value, what: &str) -> Result<Vec<u8>, Error> {
    match HostValue::from_lua(lua, value)? {
        HostValue::Str(value) => Ok(value.into_bytes()),
        HostValue::Bytes(value) => Ok(value),
        _ => Err(Error::runtime(format!("`{what}` must be a string"))),
    }
}

struct HttpResponse {
    status: i64,
    headers: BTreeMap<String, String>,
    body: HostValue,
}

impl HttpResponse {
    fn into_lua(self, lua: &mut Lua) -> Result<Value, Error> {
        let table = lua.create_table();
        table.set(lua, "status", self.status)?;
        let headers = lua.create_table();
        for (name, value) in self.headers {
            headers.set(lua, name.as_str(), value)?;
        }
        table.set(lua, "headers", headers)?;
        let body = self.body.into_lua(lua)?;
        table.set(lua, "body", body)?;
        Ok(table.to_value())
    }
}

fn perform(
    ctx: &ScriptCtx,
    method: String,
    url: String,
    options: Options,
) -> Result<HttpResponse, Error> {
    let mut target = parse_target(&url)?;
    let mut method = parse_method(&method)?;
    let mut body = options.body;
    let timeout = options.timeout.unwrap_or(DEFAULT_TIMEOUT);
    let mut redirects = 0;

    loop {
        if ctx.stopped() {
            return Err(Error::from(HostError::Stopped));
        }
        if target.scheme == "http" && !options.insecure && !is_loopback(&target.host) {
            return Err(Error::runtime(format!(
                "refusing plain http to '{}'; use https or pass insecure = true",
                target.host
            )));
        }
        ctx.require(&Capability::NetHttp {
            hosts: vec![target.host.clone()],
        })?;
        if ctx.stopped() {
            return Err(Error::from(HostError::Stopped));
        }

        let agent = agent(timeout);
        let response = execute(
            &agent,
            &method,
            &target.url,
            &options.headers,
            body.as_deref(),
        )?;
        let status = response.status().as_u16();

        if is_redirect(status) {
            if let Some(location) = redirect_location(&response)? {
                redirects += 1;
                if redirects > MAX_REDIRECTS {
                    return Err(Error::runtime(format!(
                        "too many redirects (more than {MAX_REDIRECTS})"
                    )));
                }
                if status == 303
                    || (matches!(status, 301 | 302)
                        && method != Method::GET
                        && method != Method::HEAD)
                {
                    method = Method::GET;
                    body = None;
                }
                target = parse_target(&resolve(&target, &location)?)?;
                continue;
            }
        }

        let headers = response_headers(&response);
        let body = match String::from_utf8(read_body(response)?) {
            Ok(text) => HostValue::Str(text),
            Err(error) => HostValue::Bytes(error.into_bytes()),
        };
        return Ok(HttpResponse {
            status: i64::from(status),
            headers,
            body,
        });
    }
}

fn agent(timeout: Duration) -> Agent {
    Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .build()
        .into()
}

fn parse_method(method: &str) -> Result<Method, Error> {
    let method = method.trim().to_ascii_uppercase();
    Method::from_bytes(method.as_bytes())
        .map_err(|_| Error::runtime(format!("invalid HTTP method '{method}'")))
}

fn execute(
    agent: &Agent,
    method: &Method,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<Response<Body>, Error> {
    let mut builder = ureq::http::Request::builder()
        .method(method.clone())
        .uri(url);
    for (name, value) in headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let result = match body {
        Some(body) => agent.run(
            builder
                .body(body.to_vec())
                .map_err(|error| Error::runtime(format!("invalid HTTP request: {error}")))?,
        ),
        None => agent.run(
            builder
                .body(())
                .map_err(|error| Error::runtime(format!("invalid HTTP request: {error}")))?,
        ),
    };
    result.map_err(|error| Error::runtime(format!("HTTP request failed: {error}")))
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn redirect_location(response: &Response<Body>) -> Result<Option<String>, Error> {
    match response.headers().get(ureq::http::header::LOCATION) {
        Some(value) => value
            .to_str()
            .map(|value| Some(value.to_owned()))
            .map_err(|_| Error::runtime("the redirect location is not valid text")),
        None => Ok(None),
    }
}

fn response_headers(response: &Response<Body>) -> BTreeMap<String, String> {
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in response.headers() {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        headers
            .entry(name.as_str().to_owned())
            .and_modify(|existing| {
                existing.push_str(", ");
                existing.push_str(&value);
            })
            .or_insert(value);
    }
    headers
}

fn read_body(mut response: Response<Body>) -> Result<Vec<u8>, Error> {
    response
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_vec()
        .map_err(|error| match error {
            ureq::Error::BodyExceedsLimit(_) => Error::runtime(format!(
                "the response body is larger than {MAX_BODY} bytes (16 MiB)"
            )),
            error => Error::runtime(format!("cannot read the response body: {error}")),
        })
}

struct Target {
    url: String,
    scheme: String,
    host: String,
    uri: Uri,
}

fn parse_target(url: &str) -> Result<Target, Error> {
    let uri: Uri = url
        .parse()
        .map_err(|error| Error::runtime(format!("invalid URL '{url}': {error}")))?;
    let scheme = uri
        .scheme_str()
        .ok_or_else(|| Error::runtime(format!("the URL '{url}' has no scheme")))?
        .to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return Err(Error::runtime(format!(
            "the URL '{url}' must use http or https"
        )));
    }
    let host = uri
        .host()
        .ok_or_else(|| Error::runtime(format!("the URL '{url}' has no host")))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    Ok(Target {
        url: url.to_owned(),
        scheme,
        host,
        uri,
    })
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

fn resolve(base: &Target, location: &str) -> Result<String, Error> {
    let location = location.trim();
    if location.is_empty() {
        return Err(Error::runtime("the redirect location is empty"));
    }
    if location.starts_with('#') {
        return Ok(strip_fragment(&base.url));
    }
    let lower = location.to_ascii_lowercase();
    let scheme = &base.scheme;
    let authority = base
        .uri
        .authority()
        .map(|authority| authority.as_str())
        .ok_or_else(|| Error::runtime("the request URL has no authority"))?;
    let resolved = if lower.starts_with("http://") || lower.starts_with("https://") {
        location.to_owned()
    } else if location.starts_with("//") {
        format!("{scheme}:{location}")
    } else if location.starts_with('/') {
        format!("{scheme}://{authority}{location}")
    } else if location.starts_with('?') {
        format!("{scheme}://{authority}{}{location}", base.uri.path())
    } else {
        let path = base.uri.path();
        let directory = match path.rfind('/') {
            Some(index) => &path[..=index],
            None => "/",
        };
        format!("{scheme}://{authority}{directory}{location}")
    };
    Ok(strip_fragment(&resolved))
}

fn strip_fragment(url: &str) -> String {
    match url.find('#') {
        Some(index) => url[..index].to_owned(),
        None => url.to_owned(),
    }
}
