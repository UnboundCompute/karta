//! An MCP server at an address. Each message is a request of its own.

use std::io::{BufRead, BufReader};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use ureq::Body;
use ureq::http::{HeaderMap, HeaderName, HeaderValue, Method, Response};

use super::super::http::{self, Gone, Request};
use super::rpc::{self, Era, MODERN, Said};
use super::{Link, Tool, lock};
use crate::trust::Trust;

const MAX_ANSWER: u64 = 16 << 20;
/// For the first questions, which do nothing.
const ASK_WITHIN: Duration = Duration::from_secs(30);

pub(super) struct Site {
    url: String,
    headers: HeaderMap,
    trust: Trust,
    era: Era,
    session: Option<HeaderValue>,
    next: AtomicI64,
    /// False once the server no longer knows us. Then it is opened again.
    open: AtomicBool,
    /// The server refused a request because it no longer knows the session.
    forgot: AtomicBool,
    /// Which inputs of which tool go into headers too.
    tools: Mutex<Vec<Tool>>,
}

/// What came back: the status, the session it named, and its answer if it gave one.
struct Back {
    status: u16,
    session: Option<HeaderValue>,
    said: Option<Said>,
}

fn lost(why: &str) -> Gone {
    Gone::Lost(why.into())
}

impl Site {
    pub(super) fn open(
        url: &str,
        headers: HeaderMap,
        trust: &Trust,
        end: Instant,
    ) -> Result<Site, String> {
        let why = |g: Gone| match g {
            Gone::Never(why) | Gone::Lost(why) => why,
        };
        let mut s = Site {
            url: url.into(),
            headers,
            trust: trust.clone(),
            era: Era::Modern,
            session: None,
            next: AtomicI64::new(1),
            open: AtomicBool::new(true),
            forgot: AtomicBool::new(false),
            tools: Mutex::new(Vec::new()),
        };
        let left = || {
            end.saturating_duration_since(Instant::now())
                .min(ASK_WITHIN)
        };
        let first = s.post("server/discover", json!({}), left()).map_err(why)?;
        let modern = match &first.said {
            Some(said) => said.is_modern()?,
            None => false,
        };
        if !modern {
            if matches!(first.status, 401 | 403) {
                return Err(format!("the server refused us with {}", first.status));
            }
            s.era = Era::Legacy(String::new());
            let hello = s.post("initialize", rpc::initialize(), left());
            let hello = hello.map_err(why)?;
            let Some(said) = hello.said else {
                return Err(format!("the server answered with {}", hello.status));
            };
            s.era = rpc::settled(said)?;
            s.session = hello.session;
            let note = rpc::notification("notifications/initialized", json!({}));
            s.send(&note, None, left()).map_err(why)?;
        }
        // Tools that ask for headers in a wrong way are left out, as the standard demands.
        let link = Link::Site(std::sync::Arc::new(s));
        let tools = link.tools(left())?;
        let Link::Site(s) = link else {
            unreachable!("it was made above")
        };
        *lock(&s.tools) = tools.into_iter().filter(|t| mirrored(t).is_ok()).collect();
        std::sync::Arc::into_inner(s).ok_or_else(|| "it is in use".into())
    }

    pub(super) fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    /// A request that failed for this did nothing, so it can be sent again in a new session.
    pub(super) fn forgot_us(&self) -> bool {
        self.forgot.load(Ordering::Relaxed)
    }

    pub(super) fn ask(&self, method: &str, params: Json, left: Duration) -> Result<Said, Gone> {
        let back = self.post(method, params, left)?;
        if back.status == 404 && self.session.is_some() {
            self.open.store(false, Ordering::Relaxed);
            self.forgot.store(true, Ordering::Relaxed);
            return Err(Gone::Never("the session has ended. Try again".into()));
        }
        match (back.said, back.status) {
            (Some(said), _) => Ok(said),
            (None, 400..=499) => Err(Gone::Never(format!(
                "the server refused the request with {}",
                back.status
            ))),
            (None, status) => Err(Gone::Lost(format!(
                "the server answered with {status} and no result"
            ))),
        }
    }

    fn post(&self, method: &str, params: Json, left: Duration) -> Result<Back, Gone> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let message = rpc::request(&self.era, id, method, params);
        let back = self.send(&message, Some(id), left)?;
        if matches!(back.said, Some(Said::Error { code: -32020, .. })) {
            // Our headers did not fit its tools, so they have changed. Look at them again.
            self.open.store(false, Ordering::Relaxed);
        }
        Ok(back)
    }

    fn send(&self, message: &Json, id: Option<i64>, left: Duration) -> Result<Back, Gone> {
        let mut headers = self.headers.clone();
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        headers.insert(
            "accept",
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        let never = |e: String| Gone::Never(e);
        match &self.era {
            Era::Modern => {
                let version = HeaderValue::from_static(MODERN);
                headers.insert("mcp-protocol-version", version);
                let text = |v: &Json| encoded(v).map_err(never);
                headers.insert("mcp-method", text(&message["method"])?);
                if let Some(name) = message["params"].get("name") {
                    headers.insert("mcp-name", text(name)?);
                    let tools = lock(&self.tools);
                    let tool = tools.iter().find(|t| *name == t.name.as_str());
                    for (header, path) in tool.and_then(|t| mirrored(t).ok()).unwrap_or_default() {
                        let args = &message["params"]["arguments"];
                        let v = path.iter().try_fold(args, |v, p| v.get(p));
                        if let Some(v) = v.filter(|v| !v.is_null()) {
                            headers.insert(header, text(v)?);
                        }
                    }
                }
            }
            Era::Legacy(version) => {
                if let Ok(v) = HeaderValue::from_str(version)
                    && !version.is_empty()
                {
                    headers.insert("mcp-protocol-version", v);
                }
                if let Some(s) = &self.session {
                    headers.insert("mcp-session-id", s.clone());
                }
            }
        }
        let request = Request {
            method: Method::POST,
            url: self.url.clone(),
            headers,
            body: Some(message.to_string().into_bytes()),
            secret: true,
        };
        let answer = http::open(request, left, &self.trust)?;
        Ok(Back {
            status: answer.status().as_u16(),
            session: answer.headers().get("mcp-session-id").cloned(),
            said: match id {
                Some(id) => said(answer, id)?,
                None => None,
            },
        })
    }
}

/// The answer is one JSON value, or a stream of events in which it comes last.
fn said(answer: Response<Body>, id: i64) -> Result<Option<Said>, Gone> {
    let kind = answer.headers().get("content-type");
    let kind = kind.and_then(|v| v.to_str().ok()).unwrap_or_default();
    let stream = kind.to_ascii_lowercase().starts_with("text/event-stream");
    let mut body = answer.into_body();
    if !stream {
        let bytes = http::read(&mut body)?;
        let message = serde_json::from_slice::<Json>(&bytes);
        return Ok(message.ok().and_then(|mut m| Said::read(&mut m)));
    }
    let from = body.into_with_config().limit(MAX_ANSWER).reader();
    let mut data = String::new();
    for line in BufReader::new(from).lines() {
        let line = line.map_err(|_| lost("the connection was lost before the result"))?;
        if let Some(part) = line.strip_prefix("data:") {
            data.push_str(part.strip_prefix(' ').unwrap_or(part));
            data.push('\n');
        } else if line.is_empty() && !data.is_empty() {
            let message = serde_json::from_str::<Json>(&data);
            data.clear();
            if let Ok(mut m) = message
                && m.get("id").and_then(Json::as_i64) == Some(id)
                && let Some(said) = Said::read(&mut m)
            {
                return Ok(Some(said));
            }
        }
    }
    Err(lost("the connection was lost before the result"))
}

/// A value as a header. What a header cannot hold as it is goes in base64.
fn encoded(v: &Json) -> Result<HeaderValue, String> {
    let text = crate::outside::json::show(v);
    let plain = text.bytes().all(|b| (0x20..0x7f).contains(&b))
        && text.trim() == text
        && !text.starts_with("=?base64?");
    let text = if plain {
        text
    } else {
        format!("=?base64?{}?=", base64(text.as_bytes()))
    };
    HeaderValue::from_str(&text).map_err(|_| "a header cannot hold this".into())
}

fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = c.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - c.len()));
        for i in 0..4 {
            if i <= c.len() {
                out.push(char::from(SIGNS[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

type Mirrored = Vec<(HeaderName, Vec<String>)>;

/// The inputs that a tool wants to see in headers as well. An error if it asks for them in
/// a way that the standard does not allow.
fn mirrored(t: &Tool) -> Result<Mirrored, ()> {
    fn walk(schema: &Json, path: &mut Vec<String>, out: &mut Mirrored) -> Result<(), ()> {
        if path.len() > 20 {
            return Err(());
        }
        for (name, of) in schema
            .get("properties")
            .and_then(Json::as_object)
            .into_iter()
            .flatten()
        {
            path.push(name.clone());
            if let Some(h) = of.get("x-mcp-header") {
                let simple = matches!(
                    of.get("type").and_then(Json::as_str),
                    Some("string" | "integer" | "boolean")
                );
                let h = h.as_str().filter(|h| simple && !h.is_empty()).ok_or(())?;
                let h = HeaderName::from_bytes(format!("mcp-param-{h}").as_bytes());
                let h = h.map_err(|_| ())?;
                if out.iter().any(|(o, _)| *o == h) {
                    return Err(());
                }
                out.push((h, path.clone()));
            }
            walk(of, path, out)?;
            path.pop();
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(&t.input, &mut Vec::new(), &mut out)?;
    Ok(out)
}
