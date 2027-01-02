//! A compiled program: a flat list of instructions for each piece of code.
//!
//! Work can stop in the middle of a handler for days, and must go on after a crash. So code
//! is not run by walking a tree, whose position lives on the machine's stack. It is run from
//! a flat list, where the whole position is a stack of calls, each with one number, a stack
//! of values and its local values. All of that is plain data (`turn::Frame`) and is saved
//! with the turn that paused, so a function may pause in its middle like any other code.
//!
//! The compiled program is saved too, named by its hash. Work that started on an older
//! version finds the same instructions at the same places when it goes on.

mod details;
mod ops;
mod outside;
mod plan;

pub use details::*;
pub use ops::*;
pub use outside::*;
pub use plan::*;

use crate::ai::Shape;
use crate::ast::{BinOp, Policy, RouteKind};
pub use crate::records::def::*;
use crate::value::{Type, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Changes when the meaning of the instructions changes. Programs of format 1 had no
/// functions. Everything they use still means the same, so they still run.
pub const FORMAT: u32 = 2;
pub const OLDEST_FORMAT: u32 = 1;

/// Local value 0 is always the agent's key, and 1 the event that started the agent.
pub const KEY_SLOT: usize = 0;
pub const START_SLOT: usize = 1;
pub const FIRST_SLOT: usize = 2;
/// The function that runs a tool of an MCP server for the AI. No writer can use this name.
pub const SERVED: &str = "tool of a server";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Program {
    pub format: u32,
    pub name: String,
    /// Programs saved by older versions have none.
    #[serde(default)]
    pub models: Vec<ModelDef>,
    pub data: Vec<DataDef>,
    /// The types that hold themselves. All others stand where they are used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<(String, Type)>,
    /// The texts for the AI on fields of types.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    pub forbids: Vec<Rule>,
    pub agents: Vec<AgentDef>,
    /// Every function, also those of agents. Code calls them by their place in this list.
    #[serde(default)]
    pub fns: Vec<Fun>,
    /// How long history is kept, as the program says it. Without it there is no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<i64>,
    /// Left out when empty, so that programs saved by older versions keep their hash.
    #[serde(default, skip_serializing_if = "Outside::is_empty")]
    pub outside: Outside,
}

/// A function. Its inputs are the local values from `FIRST_SLOT` on. The key and the start
/// event are there as in all code, so a function inside an agent knows its agent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fun {
    pub name: String,
    pub params: Vec<(String, Type)>,
    pub gives: Type,
    pub code: Code,
}

/// An AI model, and where it runs. Holds the name of the key's variable, never the key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelDef {
    /// The name the program gives it.
    pub name: String,
    pub provider: Provider,
    /// The name the service gives it.
    pub model: String,
    /// The environment variable that holds the key.
    pub key: Option<String>,
    pub max_tokens: i64,
    /// For the whole call with all its tries, in milliseconds.
    pub timeout: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Provider {
    Claude,
    OpenAi,
    /// Anything that understands the chat completions of OpenAI, at this address.
    OpenAiCompatible(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub allow: bool,
    pub action: String,
    /// Where each input goes. `None` for `_`.
    pub inputs: Vec<Option<usize>>,
    /// For a tool of an MCP server, whose inputs have names and no fixed order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    pub cond: Code,
    pub text: String,
    pub line: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentDef {
    pub name: String,
    pub key: (String, Type),
    pub model: Option<String>,
    pub routes: Vec<Route>,
    pub role: Option<Code>,
    pub rules: Vec<Rule>,
    pub cases: Vec<Case>,
    pub ons: Vec<On>,
    pub works: Vec<Work>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub every: Vec<Every>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub whenever: Vec<Whenever>,
}

/// The name of the agent that holds what stands at the top of a program.
pub const HIDDEN: &str = "";

/// `works[work]` runs each time that it is due.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Every {
    pub work: usize,
    pub when: When,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum When {
    /// Every so many milliseconds.
    Each(i64),
    /// At this minute of these days, where Monday is 0. No days means all.
    At { days: Vec<u8>, minute: u16 },
}

/// `works[work]` runs when the condition becomes true.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Whenever {
    pub work: usize,
    /// The condition is about each record of this data. Without it, it stands for itself.
    pub data: Option<String>,
    pub cond: Code,
    /// The data that a condition without a record depends on.
    pub reads: Vec<String>,
}

/// Something the AI may call.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub what: String,
    pub inputs: Vec<(String, Type)>,
    /// The function that runs when the AI calls it.
    pub func: usize,
    /// For a tool of a case: the values of the case that the function gets after the inputs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sees: Vec<Sight>,
}

/// A `think` with more than a text to ask for.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ask {
    pub answer: Shape,
    /// Names of tools, `Files.read` for one of an MCP server, and `Files.` for all of its.
    pub tools: Vec<String>,
    /// Is the limit of turns on the stack.
    pub turns: bool,
    pub stream: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Route {
    pub kind: RouteKind,
    pub event: String,
    /// Works out the agent's key from the event alone.
    pub key: Code,
    pub cond: Code,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Case {
    pub event: String,
    pub code: Code,
    pub text: String,
    pub line: usize,
    /// Set for a case that can wait and go on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct On {
    pub event: String,
    pub cond: Code,
    pub name: String,
    pub key: Option<Code>,
    pub policy: Policy,
    pub code: Code,
    /// Runs once the work has ended, in whatever way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<Code>,
    /// What it has done is taken back if it does not come to its end. Missing in programs of
    /// older versions, whose work goes on by the rule that it began with.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    /// It is the `reply` of the agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reply: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Work {
    pub name: String,
    pub params: Vec<(String, Type)>,
    pub code: Code,
    /// Runs once the work has ended, in whatever way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<Code>,
    /// What it has done is taken back if it does not come to its end. Missing in programs of
    /// older versions, whose work goes on by the rule that it began with.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
}

impl Program {
    pub fn agent(&self, name: &str) -> Option<&AgentDef> {
        self.agents.iter().find(|a| a.name == name)
    }
    /// A file with only types, functions or parts is for other programs.
    pub fn can_run(&self) -> bool {
        !self.agents.is_empty()
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a program is plain data")
    }
    pub fn hash(&self) -> String {
        hash(self.to_json().as_bytes())
    }
}

pub fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
