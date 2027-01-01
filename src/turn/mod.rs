//! Runs instructions until the work pauses, ends or fails.
//!
//! One run is one turn. Everything it does goes into the caller's transaction, so an error
//! undoes the whole turn. The limits on steps and time are here too, so that a loop in one
//! handler cannot keep a "stop" from being seen.

mod act;
mod change;
mod data;
mod frame;
mod run;
mod sight;
mod values;

pub use frame::{Frame, Question, WorkRef};

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::program::{Code, KEY_SLOT, Program, START_SLOT};
use crate::records::table::Row;
use crate::store::{Fault, json};
use crate::value::{RowId, Value};
use crate::work::{Desk, Spare};

const STEPS: u64 = 2_000_000;
const TIME: Duration = Duration::from_secs(1);
/// Keeps saved values far below the nesting that the reader of saved values accepts.
const MAX_DEPTH: usize = 24;
const MAX_FRAME: usize = 8_000_000;

/// Who runs the code, for data, rules and what it asks for.
#[derive(Clone, Copy, Debug)]
pub struct Who<'a> {
    pub agent: i64,
    pub kind: &'a str,
    pub work: Option<i64>,
    pub event: Option<i64>,
    pub turn: i64,
}

/// How `count` counts.
#[derive(Clone, Copy, Debug)]
pub struct Counting {
    /// An action never counts itself.
    pub except: Option<i64>,
    /// `None` counts for the whole program.
    pub agent: Option<i64>,
    /// The moment for which it counts.
    pub at: i64,
    /// Every count is zero. Used to find out if only a count is in the way.
    pub zero: bool,
}

#[derive(Debug, PartialEq)]
pub enum End {
    Done,
    /// The work asked the AI. The request is saved.
    Think(i64),
    /// The work waits for this action.
    Act(i64),
    /// The result is known at once, because the action was blocked.
    Again,
    Wait(i64),
    /// The code cancelled the work it is in.
    Cancelled,
}

pub struct Turn<'a> {
    pub desk: &'a Desk<'a>,
    /// Whose code runs.
    pub program: &'a Program,
    /// Whose rules apply.
    pub newest: &'a Program,
    pub who: Option<Who<'a>>,
    pub counting: Counting,
    /// When places taken by a `count` with a time window end, if asked for.
    pub ends: Option<Vec<i64>>,
    pub handled: bool,
    /// Names that may have become free or have new work.
    pub touched: Vec<String>,
    /// Records this turn has read or written, so that following one again costs nothing.
    rows: HashMap<(String, RowId), Row>,
    /// The person this runs for, once it was looked up.
    viewer: Option<Option<String>>,
    /// Inside a test or an order, where reading a field does not mean that the work knows it.
    quiet: usize,
    steps: u64,
    since: Instant,
    /// What was spent on other databases before this turn.
    outside: Duration,
}

type Res<T> = Result<T, Fault>;

pub fn error<T>(message: impl Into<String>) -> Res<T> {
    Err(Fault::Error(message.into()))
}

/// Number of parts and depth.
fn weigh(v: &Value) -> (usize, usize) {
    let many = |items: &mut dyn Iterator<Item = &Value>| {
        items.fold((1, 1), |(n, d), v| {
            let (vn, vd) = weigh(v);
            (n + vn, d.max(vd + 1))
        })
    };
    match v {
        Value::Text(s) | Value::Person(s) | Value::Id(s) | Value::Role(s) => (1 + s.len() / 16, 1),
        Value::List(items) | Value::Context(items) => many(&mut items.iter()),
        Value::Record(fields) => many(&mut fields.iter().map(|(_, v)| v)),
        Value::Variant(_, Some(v)) => many(&mut std::iter::once(&**v)),
        _ => (1, 1),
    }
}

impl<'a> Turn<'a> {
    pub fn new(
        desk: &'a Desk<'a>,
        program: &'a Program,
        newest: &'a Program,
        who: Option<Who<'a>>,
    ) -> Turn<'a> {
        Turn {
            desk,
            program,
            newest,
            who,
            counting: Counting {
                except: None,
                agent: who.map(|w| w.agent),
                at: desk.now,
                zero: false,
            },
            ends: None,
            handled: false,
            touched: Vec::new(),
            rows: HashMap::new(),
            viewer: None,
            quiet: 0,
            steps: 0,
            since: Instant::now(),
            outside: desk.outside.spent(),
        }
    }

    /// Runs a condition, a key or a role to its end and gives its value.
    pub fn eval(&mut self, code: &Code, frame: &mut Frame) -> Res<Value> {
        match self.run(code, frame)? {
            End::Done => Ok(frame.result()),
            _ => error("A condition tried to pause"),
        }
    }

    pub fn test(&mut self, code: &Code, frame: &mut Frame) -> Res<bool> {
        match self.eval(code, frame)? {
            Value::Bool(b) => Ok(b),
            other => error(format!(
                "A condition gave `{}`, not true or false",
                other.show()
            )),
        }
    }

    fn spend(&mut self, n: usize) -> Res<()> {
        let before = self.steps;
        self.steps += n as u64;
        if self.steps > STEPS {
            return error("This turn did too much. A turn must be short");
        }
        if before / 256 != self.steps / 256 && self.took() > TIME {
            return error("This turn took longer than one second");
        }
        Ok(())
    }

    /// Without the time that other databases took, because the program can do nothing about it.
    fn took(&self) -> Duration {
        let outside = self.desk.outside.spent().saturating_sub(self.outside);
        self.since.elapsed().saturating_sub(outside)
    }

    fn who(&self) -> Res<Who<'a>> {
        match self.who {
            Some(w) => Ok(w),
            None => error("This code belongs to no agent"),
        }
    }

    fn spare(&self) -> Res<Spare> {
        let who = self.who()?;
        Ok(Spare {
            turn: Some(who.turn),
            event: who.event,
        })
    }

    fn checked(&mut self, v: Value) -> Res<Value> {
        let (parts, depth) = weigh(&v);
        self.spend(parts)?;
        if depth > MAX_DEPTH {
            return error("This value has too many levels");
        }
        Ok(v)
    }

    /// The saved form of a paused frame, if it is not too large.
    pub fn save(&self, frame: &Frame) -> Res<String> {
        let text = json(frame);
        if text.len() > MAX_FRAME {
            return error("This work holds too much to be saved");
        }
        Ok(text)
    }

    fn is_cancelled(&self, work: i64) -> Res<bool> {
        Ok(self
            .desk
            .tx
            .prepare_cached("SELECT state = 'cancelled' FROM karta_work WHERE id = ?1")?
            .query_row([work], |r| r.get(0))?)
    }

    fn role(&mut self, f: &Frame) -> Res<Value> {
        let who = self.who()?;
        let program = self.program;
        let Some(code) = program.agent(who.kind).and_then(|a| a.role.as_ref()) else {
            return error("This agent has no role");
        };
        let mut frame = Frame::new(
            code.slots,
            f.locals[KEY_SLOT].clone(),
            f.locals[START_SLOT].clone(),
        );
        self.eval(code, &mut frame)
    }
}
