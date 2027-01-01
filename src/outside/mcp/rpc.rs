//! The messages of MCP, the same over every connection.

use serde_json::{Value as Json, json};

pub(super) const MODERN: &str = "2026-07-28";
/// Newest first. The first one is offered.
pub(super) const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The server does not speak the version of the request.
const UNSUPPORTED: i64 = -32022;
/// The errors that only a server of the modern kind gives.
const MODERN_ERRORS: std::ops::RangeInclusive<i64> = -32029..=-32020;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Era {
    Modern,
    /// Began with `initialize`, which settled this version.
    Legacy(String),
}

/// What a server answered.
#[derive(Debug)]
pub(super) enum Said {
    Result(Json),
    Error {
        code: i64,
        message: String,
        data: Json,
    },
}

impl Said {
    /// `None` if this is not the answer to a request.
    pub(super) fn read(message: &mut Json) -> Option<Said> {
        if let Some(e) = message.get("error") {
            let text = e.get("message").and_then(Json::as_str);
            return Some(Said::Error {
                code: e.get("code").and_then(Json::as_i64).unwrap_or(0),
                message: text.unwrap_or("The server gave an error").into(),
                data: e.get("data").cloned().unwrap_or(Json::Null),
            });
        }
        message.get_mut("result").map(|r| Said::Result(r.take()))
    }

    /// Does the answer to `server/discover`, or to any request, show a modern server?
    /// An error says which versions it speaks, if it does not speak ours.
    pub(super) fn is_modern(&self) -> Result<bool, String> {
        let speaks = |list: Option<&Json>, v: &str| {
            let list = list.and_then(Json::as_array);
            list.is_some_and(|l| l.iter().any(|x| x == v))
        };
        let list = match self {
            Said::Result(r) => r.get("supportedVersions"),
            Said::Error { code, data, .. } if *code == UNSUPPORTED => data.get("supported"),
            Said::Error { code, .. } => return Ok(MODERN_ERRORS.contains(code)),
        };
        if speaks(list, MODERN) {
            return Ok(true);
        }
        if list.is_none() || LEGACY.iter().any(|v| speaks(list, v)) {
            return Ok(false);
        }
        Err("It speaks no version of MCP that karta knows".into())
    }
}

fn client() -> Json {
    json!({ "name": "karta", "version": env!("CARGO_PKG_VERSION") })
}

pub(super) fn request(era: &Era, id: i64, method: &str, mut params: Json) -> Json {
    if *era == Era::Modern {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": MODERN,
            "io.modelcontextprotocol/clientInfo": client(),
            "io.modelcontextprotocol/clientCapabilities": {},
        });
    }
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub(super) fn notification(method: &str, params: Json) -> Json {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

pub(super) fn initialize() -> Json {
    json!({ "protocolVersion": LEGACY[0], "capabilities": {}, "clientInfo": client() })
}

/// The version that `initialize` settled.
pub(super) fn settled(said: Said) -> Result<Era, String> {
    match said {
        Said::Result(r) => match r.get("protocolVersion").and_then(Json::as_str) {
            Some(v) if LEGACY.contains(&v) => Ok(Era::Legacy(v.into())),
            _ => Err("It speaks no version of MCP that karta knows".into()),
        },
        Said::Error { message, .. } => Err(message),
    }
}

/// What a server may ask from us: only if we are still there.
pub(super) fn answer(asked: &Json) -> Option<Json> {
    let (id, method) = (asked.get("id")?, asked.get("method")?);
    Some(if method == "ping" {
        json!({ "jsonrpc": "2.0", "id": id, "result": {} })
    } else {
        let error = json!({ "code": -32601, "message": "karta does not offer this" });
        json!({ "jsonrpc": "2.0", "id": id, "error": error })
    })
}
