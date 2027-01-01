//! A compiled program: a flat list of instructions for each piece of code.
//!
//! Work can stop in the middle of a handler for days, and must go on after a crash. So code
//! is not run by walking a tree, whose position lives on the machine's stack. It is run from
//! a flat list, where the whole position is one number, a stack of values and the local
//! values. All of that is plain data (`turn::Frame`) and is saved with the turn that paused.
//! There are no function calls in this version, so one frame is enough.
//!
//! The compiled program is saved too, named by its hash. Work that started on an older
//! version finds the same instructions at the same places when it goes on.

use crate::ast::{BinOp, Policy, RouteKind};
pub use crate::records::def::*;
use crate::value::{Type, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Changes when the meaning of the instructions changes.
pub const FORMAT: u32 = 1;

/// Local value 0 is always the agent's key, and 1 the event that started the agent.
pub const KEY_SLOT: usize = 0;
pub const START_SLOT: usize = 1;
pub const FIRST_SLOT: usize = 2;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Code {
    pub ops: Vec<Op>,
    pub slots: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Op {
    Const(Value),
    Load(usize),
    Store(usize),
    Pop,
    Bin(BinOp),
    Not,
    Neg,
    Jump(usize),
    JumpIfFalse(usize),
    /// For `and` and `or`: jumps and keeps the value if it equals `when`, else drops it.
    JumpKeep {
        when: bool,
        to: usize,
    },
    List(usize),
    Record(Vec<String>),
    Join(usize),
    /// Keeps the parts of a text apart until it is known who will read it.
    Parts(usize),
    Context(usize),
    Some,
    Field(String),
    Method(String, usize),
    /// Runs the code up to `end` for each item of the list on the stack.
    Each {
        how: Each,
        param: usize,
        end: usize,
    },
    EndEach,
    /// Tests a value against a pattern and binds its names, or jumps.
    Match {
        slot: usize,
        pattern: Pat,
        fail: usize,
    },
    NoMatch,
    /// Takes the next item of a list, or jumps when there is none.
    Next {
        list: usize,
        index: usize,
        item: usize,
        end: usize,
    },
    Try,
    Role,
    /// Marks the text on the stack as the role, for a `Context`.
    AsRole,
    Now,
    Data {
        table: usize,
        op: DataOp,
    },
    /// Works with the records of `data`.
    Rows {
        table: usize,
        op: RowOp,
    },
    /// Takes a record with the new values, and the record to change.
    Change,
    Remove,
    Changes,
    /// Takes a person, and deletes what is saved about them.
    Forget,
    /// Takes the time window, if there is one, then the values of `inputs`.
    Count {
        action: String,
        inputs: Vec<String>,
        window: bool,
    },
    /// Asks for an action. With `read`, the work pauses until it has ended.
    Act {
        action: String,
        read: bool,
    },
    Think,
    Wait,
    CancelAll,
    CancelName(String),
    CancelSelf,
    Handled,
    Report,
    Do {
        work: usize,
        inputs: usize,
    },
    Return,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Each {
    Any,
    All,
    Filter,
    Map,
    Sort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataOp {
    Add,
    Set,
    All,
    Latest,
    Size,
    Has,
    Get,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Pat {
    Any,
    Bind(usize),
    Equals(Value),
    Variant(String, Option<Box<Pat>>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Program {
    pub format: u32,
    pub name: String,
    /// Programs saved by older versions have none.
    #[serde(default)]
    pub models: Vec<ModelDef>,
    pub data: Vec<DataDef>,
    pub forbids: Vec<Rule>,
    pub agents: Vec<AgentDef>,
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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct On {
    pub event: String,
    pub cond: Code,
    pub name: String,
    pub key: Option<Code>,
    pub policy: Policy,
    pub code: Code,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Work {
    pub name: String,
    pub params: Vec<(String, Type)>,
    pub code: Code,
}

impl Program {
    pub fn agent(&self, name: &str) -> Option<&AgentDef> {
        self.agents.iter().find(|a| a.name == name)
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
