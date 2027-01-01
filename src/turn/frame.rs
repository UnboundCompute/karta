//! What is kept of a piece of work while it waits.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::program::{Code, FIRST_SLOT, KEY_SLOT, Program, START_SLOT};
use crate::store::EngineError;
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
                    a.works
                        .get(self.place)
                        .map(|w| &w.code)
                        .or_else(|| crate::ai::tool_code(a, self.place))
                }
            })
            .ok_or_else(|| EngineError::Other("saved work has lost its code".into()))
    }
}
