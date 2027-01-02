//! What is kept of a piece of work while it waits.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::catch::Mark;
use super::log::Log;
use super::slice::Open;
use crate::program::{Code, FIRST_SLOT, KEY_SLOT, Program, START_SLOT};
use crate::store::{EngineError, Fault, unjson};
use crate::value::Value;

/// The place where work stands. This is all there is, and it is saved at each pause.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    /// The call that runs now.
    pub(super) now: Call,
    /// The calls that wait for it, the one that came first at the start.
    pub(super) callers: Vec<Call>,
    /// What this work has read, and how new the data was then. Used to find a `Conflict`.
    pub(super) reads: BTreeMap<String, i64>,
    /// The number of its next change, as noted for `take_back`.
    #[serde(default)]
    pub(super) changes: i64,
    /// Some of its changes are noted in the file.
    #[serde(default)]
    pub(super) noted: bool,
    /// Keeps the notes of all its changes, also of turns that have ended. Whoever sets this
    /// must call `Desk::take_back` or `Desk::forget` in the end.
    #[serde(default)]
    pub keep: bool,
    /// The block of an `on`, `every` or `whenever` that is a transaction: all that it has done
    /// is taken back if it fails or is cancelled. It keeps its notes until then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    /// What a tool has done for the AI is final once the tool has ended.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) tools_stay: bool,
    /// Set while it is moved aside in the middle of a turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) turn: Option<Open>,
    /// Set for a case that can wait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) flow: Option<Box<Log>>,
    /// What its messages wait for the end of, if it is no case itself: the flow of a case, or
    /// the number of other work below zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) branch_of: Option<i64>,
    /// The flow of the case that its case stands in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outer: Option<i64>,
}

/// One call, with its place in its own code.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Call {
    /// Which of the program's functions runs. `None` for the code that the work began with.
    pub(super) func: Option<usize>,
    pub(super) pc: usize,
    pub(super) stack: Vec<Value>,
    pub(super) locals: Vec<Value>,
    /// The `try`s it is in, the innermost last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) tries: Vec<Mark>,
    /// The engine called it and wants a result also if it fails. Holds the number that the
    /// next change had then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) guard: Option<i64>,
    /// How many tests it is inside of. A field that a test looks at is nothing that the work
    /// knows, as when the database itself tests.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) quiet: usize,
    /// The AI writes the text of a message right now, which its reader may be watching.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) live: bool,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The form of frames before there were functions.
#[derive(Deserialize)]
struct SingleCall {
    pc: usize,
    stack: Vec<Value>,
    locals: Vec<Value>,
    reads: BTreeMap<String, i64>,
}

impl Call {
    pub(super) fn set(&mut self, slot: usize, v: Value) {
        if self.locals.len() <= slot {
            self.locals.resize(slot + 1, Value::Unit);
        }
        self.locals[slot] = v;
    }
    pub(super) fn local(&self, slot: usize) -> Value {
        self.locals.get(slot).cloned().unwrap_or(Value::Unit)
    }
}

impl Frame {
    /// For code that is not a function: the code is given to `Turn::run`.
    pub fn new(slots: usize, key: Value, start: Value) -> Frame {
        let mut locals = vec![Value::Unit; slots.max(FIRST_SLOT)];
        locals[KEY_SLOT] = key;
        locals[START_SLOT] = start;
        Frame {
            now: Call {
                locals,
                ..Call::default()
            },
            ..Frame::default()
        }
    }
    /// Makes it a transaction, for work with this number.
    pub fn keep_whole(&mut self, work: i64, tools_stay: bool) {
        self.keep = true;
        self.whole = true;
        self.tools_stay = tools_stay;
        self.branch_of = Some(-work);
    }

    /// For work that was taken back and has people to tell so. `telling`: each one with the
    /// last message to them.
    pub fn of_ending(work: i64, telling: Vec<(String, i64)>) -> Frame {
        let mut f = Frame::of_flow(-work, Value::Unit, Value::Unit, Value::Unit);
        if let Some(log) = f.log_mut() {
            log.telling = telling;
        }
        f
    }

    /// Has it done anything that can be taken back?
    pub fn has_changed(&self) -> bool {
        self.changes > 0
    }

    /// Is it such a one?
    pub fn is_ending(&self) -> bool {
        self.log().is_some_and(|l| l.flow < 0)
    }

    /// Reads a saved frame, also one saved before there were functions.
    pub fn read(saved: &str) -> Result<Frame, EngineError> {
        if let Ok(old) = serde_json::from_str::<SingleCall>(saved) {
            return Ok(Frame {
                now: Call {
                    func: None,
                    pc: old.pc,
                    stack: old.stack,
                    locals: old.locals,
                    ..Call::default()
                },
                reads: old.reads,
                ..Frame::default()
            });
        }
        unjson(saved)
    }
    pub fn set(&mut self, slot: usize, v: Value) {
        self.now.set(slot, v);
    }
    /// Gives a paused frame the value it waits for.
    pub fn push(&mut self, v: Value) {
        self.now.stack.push(v);
    }
    /// The value that came while it waited, for a case that has ended.
    pub fn take_top(&mut self) -> Option<Value> {
        let v = self.now.stack.pop();
        self.to_top();
        v
    }
    pub(super) fn pop(&mut self) -> Result<Value, Fault> {
        let missing = || Fault::Error("The program is damaged: a value is missing".into());
        self.now.stack.pop().ok_or_else(missing)
    }
    pub(super) fn pop_many(&mut self, n: usize) -> Result<Vec<Value>, Fault> {
        let missing = || Fault::Error("The program is damaged: values are missing".into());
        let at = self.now.stack.len().checked_sub(n).ok_or_else(missing)?;
        Ok(self.now.stack.split_off(at))
    }
    /// The value that code has left when it ended.
    pub fn result(&mut self) -> Value {
        self.now.stack.pop().unwrap_or(Value::Unit)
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

    /// Makes the frame of this work a transaction if its block is one.
    pub fn begin(&self, program: &Program, kind: &str, work: i64, frame: &mut Frame) {
        let Some(agent) = program.agent(kind) else {
            return;
        };
        let (whole, reply) = match self.is_on {
            true => agent
                .ons
                .get(self.place)
                .map_or((false, false), |o| (o.whole, o.name == "reply")),
            false => (agent.works.get(self.place).is_some_and(|w| w.whole), false),
        };
        if whole {
            frame.keep_whole(work, reply);
        }
    }

    pub fn cleanup<'p>(&self, program: &'p Program, kind: &str, of_case: bool) -> Option<&'p Code> {
        let agent = program.agent(kind)?;
        if of_case {
            let plan = agent.cases.get(self.place)?.plan.as_ref()?;
            return plan.cleanup.as_ref();
        }
        match self.is_on {
            true => agent.ons.get(self.place)?.cleanup.as_ref(),
            false => agent.works.get(self.place)?.cleanup.as_ref(),
        }
    }
}
