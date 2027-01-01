//! What is kept of a piece of work while it waits.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::program::{Code, FIRST_SLOT, KEY_SLOT, Program, START_SLOT};
use crate::store::{EngineError, unjson};
use crate::value::Value;

/// The place where work stands. This is all there is, and it is saved at each pause.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    pub(super) pc: usize,
    pub(super) stack: Vec<Value>,
    pub(super) locals: Vec<Value>,
    /// What this work has read, and how new the data was then. Used to find a `Conflict`.
    pub(super) reads: BTreeMap<String, i64>,
}

impl Frame {
    pub fn new(slots: usize, key: Value, start: Value) -> Frame {
        let mut locals = vec![Value::Unit; slots.max(FIRST_SLOT)];
        locals[KEY_SLOT] = key;
        locals[START_SLOT] = start;
        Frame {
            locals,
            ..Frame::default()
        }
    }
    pub fn set(&mut self, slot: usize, v: Value) {
        if self.locals.len() <= slot {
            self.locals.resize(slot + 1, Value::Unit);
        }
        self.locals[slot] = v;
    }
    pub fn push(&mut self, v: Value) {
        self.stack.push(v);
    }
    /// The value a condition or a role has left.
    pub fn result(&mut self) -> Value {
        self.stack.pop().unwrap_or(Value::Unit)
    }
}

/// What an AI call is given, as it is saved.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Question {
    pub role: String,
    pub parts: Vec<String>,
}

impl Question {
    /// A `Context` may hold another one, whose role is a role too.
    pub(super) fn add(&mut self, values: &[Value]) {
        for v in values {
            match v {
                Value::Context(inner) => self.add(inner),
                Value::Role(text) => {
                    if !self.role.is_empty() {
                        self.role.push_str("\n\n");
                    }
                    self.role.push_str(text);
                }
                other => self.parts.push(other.show()),
            }
        }
    }

    /// Reads a saved call. Older files hold a plain list, with no mark on the role.
    pub fn read(saved: &str) -> Result<Question, EngineError> {
        if saved.starts_with('[') {
            return Ok(Question {
                role: String::new(),
                parts: unjson(saved)?,
            });
        }
        unjson(saved)
    }
}

/// Points at the code of some work inside a program.
#[derive(Clone, Copy, Debug)]
pub struct WorkRef {
    pub is_on: bool,
    pub place: usize,
}

impl WorkRef {
    pub fn code<'p>(&self, program: &'p Program, kind: &str) -> Result<&'p Code, EngineError> {
        program
            .agent(kind)
            .and_then(|a| {
                if self.is_on {
                    a.ons.get(self.place).map(|o| &o.code)
                } else {
                    a.works.get(self.place).map(|w| &w.code)
                }
            })
            .ok_or_else(|| EngineError::Other("saved work has lost its code".into()))
    }
}
