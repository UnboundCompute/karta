//! The compiled form of actions, webhooks and MCP servers.

use super::Code;
use crate::value::Type;
use serde::{Deserialize, Serialize};

/// For an action that does not say `within`.
pub const WITHIN: i64 = 30_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Outside {
    #[serde(default)]
    pub actions: Vec<ActionDef>,
    #[serde(default)]
    pub hooks: Vec<HookDef>,
    #[serde(default)]
    pub servers: Vec<ServerDef>,
    /// The names of all secrets. What they hold is read from the environment when needed.
    #[serde(default)]
    pub secrets: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionDef {
    pub name: String,
    pub inputs: Vec<(String, Type)>,
    pub gives: Type,
    /// In milliseconds, for one attempt.
    pub within: i64,
    pub retry: Retry,
    pub code: Code,
    pub undo: Option<Code>,
}

/// What may be done after a result was lost.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub enum Retry {
    #[default]
    Never,
    /// Send again: twice is as good as once.
    Repeatable,
    /// Send again with the same key, which the service recognises.
    Keyed,
    /// Ask first if it happened, and send again only if not.
    Check(Code),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HookDef {
    pub event: String,
    pub fields: Vec<(String, Type)>,
    pub path: String,
    pub signed: Option<Signed>,
    pub code: Code,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Signed {
    pub header: String,
    /// The name of the secret.
    pub key: String,
    /// How the header is written. Empty if it holds the signature alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub form: Vec<SignPart>,
    /// What is signed.
    #[serde(default = "body")]
    pub over: Vec<Bit>,
    /// The header that holds the time, if it is not in the one of the signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// How far the time may be from now, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<i64>,
}

fn body() -> Vec<Bit> {
    vec![Bit::Body]
}

/// One of the parts that commas separate, such as `t={time}`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignPart {
    pub before: String,
    pub after: String,
    /// It holds the time, and else a signature.
    pub time: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Bit {
    Text(String),
    Time,
    Sign,
    Body,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerDef {
    pub name: String,
    /// A command to start, or an address.
    pub place: String,
    /// Extra headers for an address.
    pub headers: Option<Code>,
    /// Extra environment for a command.
    pub env: Option<Code>,
}

impl ServerDef {
    pub fn is_url(&self) -> bool {
        self.place.starts_with("http://") || self.place.starts_with("https://")
    }
}

impl Outside {
    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
            && self.hooks.is_empty()
            && self.servers.is_empty()
            && self.secrets.is_empty()
    }
    pub fn action(&self, name: &str) -> Option<&ActionDef> {
        self.actions.iter().find(|a| a.name == name)
    }
}
