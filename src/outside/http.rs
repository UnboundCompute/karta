//! `http.get`, `http.post` and so on, for the code of actions.

use std::io::ErrorKind;
use std::time::Duration;

use ureq::http::{HeaderMap, HeaderName, HeaderValue, Method, Response};
use ureq::{Agent, Body, Error, RequestBuilder, Timeout};

use super::{Args, Reply, json};
use crate::trust::{self, Trust};
use crate::value::Value;

const CONNECT_WITHIN: Duration = Duration::from_secs(10);
const MAX_BODY: u64 = 8 << 20;
const REDIRECTS: u32 = 5;

/// A request with its secrets filled in. Lives only until it is sent.
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: HeaderMap,
    pub body: Option<Vec<u8>>,
    /// Does it hold a secret? Then it goes to no other address.
    pub secret: bool,
}

pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

/// Why there is no answer.
pub enum Gone {
    /// Nothing was sent.
    Never(String),
    /// It may have arrived.
    Lost(String),
}

fn header(name: &str, value: &Value) -> Result<(HeaderName, HeaderValue), String> {
    let n = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| format!("`{name}` cannot be the name of a header"))?;
    let mut v = HeaderValue::from_str(&super::plain(value))
        .map_err(|_| format!("The header `{name}` holds something that a header cannot have"))?;
    v.set_sensitive(matches!(value, Value::Hidden(_)));
    Ok((n, v))
}

fn fields(v: Value, what: &str) -> Result<Vec<(String, Value)>, String> {
    match v {
        Value::Record(fields) => Ok(fields),
        Value::Json(serde_json::Value::Object(map)) => {
            Ok(map.into_iter().map(|(n, v)| (n, Value::Json(v))).collect())
        }
        _ => Err(format!(
            "`{what}` needs names and values: `{{ \"Name\": value }}`"
        )),
    }
}

pub(super) fn headers(v: Value) -> Result<HeaderMap, String> {
    let mut out = HeaderMap::new();
    for (n, v) in fields(v, "headers")? {
        let (n, v) = header(&n, &v)?;
        out.append(n, v);
    }
    Ok(out)
}

/// Letters, digits and `-._~` stay. Everything else becomes `%XX`, and a space `+`.
fn form(v: Value) -> Result<Vec<u8>, String> {
    let code = |s: &str, out: &mut String| {
        for b in s.bytes() {
            match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    out.push(char::from(b));
                }
                b' ' => out.push('+'),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
    };
    let mut out = String::new();
    for (n, v) in fields(v, "form")? {
        if !out.is_empty() {
            out.push('&');
        }
        code(&n, &mut out);
        out.push('=');
        code(&super::plain(&v), &mut out);
    }
    Ok(out.into_bytes())
}

pub(super) fn call(
    method: &str,
    mut args: Args,
    left: Duration,
    trust: &Trust,
    file: &mut Option<Vec<u8>>,
) -> Reply {
    let mut build = || -> Result<(Request, Duration), String> {
        let method = Method::from_bytes(method.to_uppercase().as_bytes())
            .map_err(|_| "This method does not exist".to_string())?;
        let url = args.take("url").unwrap_or(Value::Unit);
        let mut secret = matches!(url, Value::Hidden(_));
        let mut all = match args.take("headers") {
            Some(v) => headers(v)?,
            None => HeaderMap::new(),
        };
        secret |= all.values().any(HeaderValue::is_sensitive);
        let (body, kind) = match (args.take("json"), args.take("form"), args.take("body")) {
            (None, None, None) => (None, ""),
            (Some(v), None, None) => (
                Some(json::write(&v, true).to_string().into_bytes()),
                "application/json",
            ),
            (None, Some(v), None) => (Some(form(v)?), "application/x-www-form-urlencoded"),
            (None, None, Some(v)) => (
                Some(super::plain(&v).into_bytes()),
                "text/plain; charset=utf-8",
            ),
            _ => return Err("A request has only one of `json`, `form` and `body`".into()),
        };
        if body.is_some() && !all.contains_key("content-type") {
            all.insert("content-type", HeaderValue::from_static(kind));
        }
        let within = match args.take("timeout") {
            Some(Value::Duration(ms)) => Duration::from_millis(ms.max(1).unsigned_abs()),
            _ => left,
        };
        let request = Request {
            method,
            url: super::plain(&url),
            headers: all,
            body,
            secret,
        };
        Ok((request, within.min(left)))
    };
    let (request, within) = match build() {
        Ok(r) => r,
        Err(why) => return Reply::Failed(why),
    };
    match send(request, within, trust) {
        Ok(a) => Reply::Done(response(a, file)),
        Err(Gone::Never(why)) => Reply::Failed(why),
        Err(Gone::Lost(why)) => Reply::Lost(why),
    }
}

/// The last part of an address, without a question. An address that is a secret has no name.
pub(super) fn file_name(url: Option<&Value>) -> String {
    let Some(Value::Text(url)) = url else {
        return String::new();
    };
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let path = url.split_once("://").map_or(url, |(_, rest)| rest);
    path.rsplit_once('/')
        .map_or(String::new(), |(_, n)| n.into())
}

/// Bytes that are not JSON also go to `file`.
fn response(a: Answer, file: &mut Option<Vec<u8>>) -> Value {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut headers: Vec<(String, Value)> = Vec::new();
    for (n, v) in &a.headers {
        let v = text(v.as_bytes());
        match headers.iter_mut().find(|(m, _)| m == n.as_str()) {
            Some((_, Value::Text(old))) => *old = format!("{old}, {v}"),
            _ => headers.push((n.to_string(), Value::Text(v))),
        }
    }
    let mut fields = vec![
        ("status".into(), Value::Int(a.status.into())),
        ("text".into(), Value::Text(text(&a.body))),
        ("headers".into(), Value::Record(headers)),
    ];
    // Without this field, reading `json` is a failure that says so.
    if let Some(j) = json::read(&a.body) {
        fields.push(("json".into(), Value::Json(j)));
    } else if (200..300).contains(&a.status) {
        *file = Some(a.body);
    }
    Value::Record(fields)
}

pub(super) fn send(r: Request, within: Duration, trust: &Trust) -> Result<Answer, Gone> {
    let (parts, mut body) = open(r, within, trust)?.into_parts();
    Ok(Answer {
        status: parts.status.as_u16(),
        headers: parts.headers,
        body: read(&mut body)?,
    })
}

/// Sends, and comes back when the answer begins.
pub(super) fn open(r: Request, within: Duration, trust: &Trust) -> Result<Response<Body>, Gone> {
    // A redirect could carry a secret, or the work itself, to another address.
    let redirects = if r.method == Method::GET && !r.secret {
        REDIRECTS
    } else {
        0
    };
    let agent: Agent = Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(redirects)
        .max_redirects_will_error(false)
        .proxy(None)
        .tls_config(trust.tls())
        .timeout_connect(Some(CONNECT_WITHIN))
        .timeout_global(Some(within.max(Duration::from_millis(1))))
        .user_agent("karta")
        .build()
        .into();
    fn with<T>(mut b: RequestBuilder<T>, headers: HeaderMap) -> RequestBuilder<T> {
        if let Some(all) = b.headers_mut() {
            all.extend(headers);
        }
        b
    }
    let (url, headers) = (r.url.as_str(), r.headers);
    let plain = match r.method {
        Method::GET => Some(agent.get(url)),
        Method::DELETE => Some(agent.delete(url)),
        _ => None,
    };
    let result = match (plain, r.body) {
        (Some(b), None) => with(b, headers).call(),
        (Some(b), Some(body)) => with(b.force_send_body(), headers).send(&body[..]),
        (None, body) => {
            let b = match r.method {
                Method::PUT => agent.put(url),
                Method::PATCH => agent.patch(url),
                _ => agent.post(url),
            };
            with(b, headers).send(&body.unwrap_or_default()[..])
        }
    };
    result.map_err(|e| explain(&e))
}

pub(super) fn read(body: &mut Body) -> Result<Vec<u8>, Gone> {
    let all = body.with_config().limit(MAX_BODY).read_to_vec();
    // The service has answered, so a failure here never means that nothing was sent.
    all.map_err(|e| match explain(&e) {
        Gone::Never(why) | Gone::Lost(why) => Gone::Lost(why),
    })
}

/// Only what happens before the first byte is sent proves that nothing was done. The address
/// is never repeated, because it may hold a secret.
fn explain(e: &Error) -> Gone {
    let never = |why: &str| Gone::Never(why.into());
    let lost = |why: &str| Gone::Lost(why.into());
    if let Some(why) = trust::refused(e) {
        return Gone::Never(format!("The certificate of the service {why}"));
    }
    match e {
        Error::Timeout(Timeout::Connect | Timeout::Resolve) => {
            never("The service could not be reached in time")
        }
        Error::HostNotFound => never("The host of the service was not found"),
        Error::ConnectionFailed => never("The service could not be reached"),
        Error::BadUri(_) | Error::Http(_) => {
            never("The address is wrong. It must look like `https://host/path`")
        }
        Error::Rustls(_) | Error::Tls(_) => never(UNSAFE),
        Error::Io(e) => match e.kind() {
            ErrorKind::InvalidData => never(UNSAFE),
            ErrorKind::ConnectionRefused
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::AddrNotAvailable => never("The service could not be reached"),
            _ => lost("The connection to the service was lost"),
        },
        Error::Timeout(_) => lost("The service took too long"),
        Error::BodyExceedsLimit(_) => lost("The answer of the service is too large"),
        _ => lost("The answer of the service could not be read"),
    }
}

const UNSAFE: &str = "There was no safe connection to the service, or its certificate is wrong";
