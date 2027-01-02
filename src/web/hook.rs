//! Webhooks: events that another service sends to this server.
//!
//! The checks of the chat page do not fit a service on the internet, which reaches this
//! machine through a tunnel or a proxy and knows no token. So its paths are looked at before
//! them. The signature is what tells a real event from any other request.
//!
//! The service gets 200 only once the event is saved. With any other answer, or none, it
//! sends the event again, and an event with an id is saved only once.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;

use super::answer::{Answer, refuse};
use super::hex;
use super::request::Request;
use super::signature;
use crate::adapters::Happened;
use crate::ai::MOST_BYTES;
use crate::engine::{Door, Handle};
use crate::outside::mcp::Servers;
use crate::outside::{Given, evaluate, json};
use crate::program::{HookDef, Program};
use crate::value::{Type, Value};

/// For the code of a webhook. Services stop waiting after about this long.
const WITHIN: Duration = Duration::from_secs(10);
const MAX_BODY: usize = 1 << 20;
/// For an event with files, which come as base64.
pub(super) const MAX_FILES: usize = MOST_BYTES / 3 * 4 + (1 << 20);

pub struct Hooks {
    program: Arc<Program>,
    servers: Arc<Servers>,
    door: Door,
}

impl Hooks {
    /// `None` if the program has no webhooks.
    pub fn new(program: &Arc<Program>, handle: &Handle) -> Option<Hooks> {
        (!program.outside.hooks.is_empty()).then(|| Hooks {
            program: program.clone(),
            servers: handle.servers(),
            door: handle.door(),
        })
    }

    pub(super) fn find(&self, path: &str) -> Option<&HookDef> {
        self.program.outside.hooks.iter().find(|h| h.path == path)
    }

    pub(super) fn max_body(hook: &HookDef) -> usize {
        fn holds(t: &Type) -> bool {
            match t {
                Type::File | Type::Image => true,
                Type::List(t) | Type::Option(t) => holds(t),
                _ => false,
            }
        }
        match hook.fields.iter().any(|(_, t)| holds(t)) {
            true => MAX_FILES,
            false => MAX_BODY,
        }
    }

    pub(super) fn answer(&self, hook: &HookDef, r: &Request) -> Result<Answer, Answer> {
        if r.method != "POST" {
            return Err(refuse(405, "A webhook is sent with POST"));
        }
        match &hook.signed {
            Some(s) => signature::check(s, r)?,
            // Anybody may send this one, but another website in a browser on this machine
            // is surely not the service. Browsers always add this header.
            None if r.header("origin")?.is_some() => {
                return Err(refuse(403, "A browser cannot send this"));
            }
            None => {}
        }
        let headers = r.headers.iter();
        let headers = headers.map(|(n, v)| (n.clone(), Value::Text(v.clone())));
        let given = Given {
            inputs: vec![Value::Json(read_body(r)?), Value::Record(headers.collect())],
            ..Given::default()
        };
        let result = evaluate(&self.program, &self.servers, &hook.code, given, WITHIN);
        let (payload, files) = match result {
            Ok((Value::Unit, _)) => return Ok(taken("ignored")),
            Ok(found) => found,
            Err(why) => {
                // The reason is for the owner. The sender may be anybody.
                let text = format!("The webhook {} failed: {why}", hook.path);
                let _ = self.door.report(text);
                return Err(refuse(400, "This event could not be read"));
            }
        };
        let event = Happened {
            id: event_id(hook, &payload)?,
            kind: hook.event.clone(),
            sender: sender(hook, &payload),
            payload,
            files,
        };
        match self.door.happened(event) {
            Ok(true) => Ok(taken("saved")),
            Ok(false) => Ok(taken("known already")),
            Err(_) => Err(refuse(503, "karta is stopping")),
        }
    }
}

fn taken(how: &str) -> Answer {
    Answer {
        status: 200,
        kind: "application/json",
        body: serde_json::json!({ "event": how }).to_string(),
    }
}

/// JSON, or a form as an object of texts. Anything else is one text.
fn read_body(r: &Request) -> Result<Json, Answer> {
    let kind = r.header("content-type")?.unwrap_or_default();
    // Some services send JSON and call it a form.
    let json = json::read(&r.body);
    if let Some(j @ (Json::Object(_) | Json::Array(_))) = json {
        return Ok(j);
    }
    if kind.starts_with("application/x-www-form-urlencoded") {
        let text = String::from_utf8_lossy(&r.body);
        let pairs = text.split('&').filter(|p| !p.is_empty());
        return Ok(pairs
            .map(|p| {
                let (name, value) = p.split_once('=').unwrap_or((p, ""));
                (decode(name), Json::String(decode(value)))
            })
            .collect());
    }
    if let Some(j) = json {
        return Ok(j);
    }
    if kind.contains("json") {
        return Err(refuse(400, "This is not JSON, or it has too many levels"));
    }
    Ok(Json::String(String::from_utf8_lossy(&r.body).into_owned()))
}

/// `a%20b+c` to `a b c`.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(b) = bytes.get(i) {
        let code = bytes.get(i + 1..i + 3).filter(|_| *b == b'%');
        let code = code.and_then(|h| std::str::from_utf8(h).ok());
        match code.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                i += 2;
            }
            None => out.push(if *b == b'+' { b' ' } else { *b }),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The field `id` of the event, if the writer gave it one. Two services may use the same
/// ids, so the name of the event belongs to it.
fn event_id(hook: &HookDef, payload: &Value) -> Result<String, Answer> {
    let id = match payload.field("id") {
        Some(Value::Id(id) | Value::Text(id)) => id.clone(),
        Some(Value::Int(n)) => n.to_string(),
        _ => {
            let mut random = [0; 16];
            aws_lc_rs::rand::fill(&mut random)
                .map_err(|_| refuse(500, "There are no random numbers to be had"))?;
            hex(&random)
        }
    };
    Ok(format!("{}/{id}", hook.event))
}

/// The first person in the event, or else where it came from.
fn sender(hook: &HookDef, payload: &Value) -> String {
    let person = hook.fields.iter().find(|(_, t)| *t == Type::Person);
    match person.and_then(|(n, _)| payload.field(n)) {
        Some(Value::Person(p)) => p.clone(),
        _ => format!("the webhook {}", hook.path),
    }
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn reads_forms() {
        assert_eq!(decode("a%20b+c%C3%A4"), "a b c\u{e4}");
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%zz%4"), "%zz%4");
    }
}
