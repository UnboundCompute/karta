//! Runs instructions until the work pauses, ends or fails.
//!
//! One run is one turn. Everything it does goes into the caller's transaction, so an error
//! undoes the whole turn. Code that runs for long is moved aside, see `slice`.

mod act;
mod again;
mod ask;
mod branch;
mod calls;
mod catch;
mod change;
mod choices;
mod clock;
mod data;
mod each;
mod family;
mod fits;
mod frame;
mod journal;
mod kept;
mod log;
mod methods;
mod more;
mod parts;
mod person;
mod random;
mod run;
mod sight;
mod slice;
mod tell;
mod time;
mod undo;
mod values;
mod within;

pub(crate) use fits::fits;
pub use frame::{Frame, WorkRef};
pub use log::Log;
pub use undo::{Taken, Undo};

use std::collections::HashMap;

use crate::outside::{Hands, json as json_value};
use crate::program::{Code, KEY_SLOT, Program, START_SLOT};
use crate::records::table::Row;
use crate::store::Fault;
use crate::value::{RowId, Value};
use crate::work::{Desk, Spare};

/// Keeps saved values below the 128 levels of nesting that the reader of saved values accepts.
/// The frame around them needs some too.
const MAX_DEPTH: usize = 90;
/// How much one value may hold: items, or 16 letters of a text.
const MAX_PARTS: usize = 4_000_000;
const TOO_MUCH: &str = "This value is too large";
const TOO_DEEP: &str = "This value has too many levels";

/// Who runs the code, for data, rules and what it asks for.
#[derive(Clone, Copy, Debug)]
pub struct Who<'a> {
    pub agent: i64,
    pub kind: &'a str,
    pub work: Option<i64>,
    pub event: Option<i64>,
    pub turn: i64,
}

impl Who<'_> {
    /// Whose changes are noted: a piece of work, or the cases of an event.
    pub fn owner(&self) -> i64 {
        self.work.unwrap_or_else(|| -self.event.unwrap_or(0))
    }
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
    /// The work waits for the answer to this question.
    Ask(i64),
    /// The result is known at once, because the action was blocked.
    Again,
    /// Until this much time is over, or until something comes.
    Wait(Option<i64>),
    /// The code cancelled the work it is in.
    Cancelled,
    /// It has run long enough for now, and its turn goes on later.
    Moved,
    /// It waits for its branches, which are work of their own.
    Branches,
    /// A function that the engine called has ended, as `Done` or `Failed`. The code that
    /// waits below it has not gone on.
    Given(Value),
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
    /// Changes that are not in the file yet, with their numbers.
    notes: Vec<(i64, Undo)>,
    clock: slice::Clock,
    /// Records this turn has read or written, so that following one again costs nothing.
    rows: HashMap<(String, RowId), Row>,
    /// The person this runs for, once it was looked up.
    viewer: Option<Option<String>>,
    /// Set for the code of an action, which runs outside a turn. Nothing else may reach out.
    pub outside: Option<Box<Hands>>,
}

type Res<T> = Result<T, Fault>;

pub fn error<T>(message: impl Into<String>) -> Res<T> {
    Err(Fault::Error(message.into()))
}

/// Number of parts, and the levels of nesting in the saved form.
fn weigh(v: &Value) -> (usize, usize) {
    let many = |levels: usize, items: &mut dyn Iterator<Item = &Value>| {
        items.fold((1, levels), |(n, d), v| {
            let (vn, vd) = weigh(v);
            (n + vn, d.max(vd + levels))
        })
    };
    match v {
        Value::Text(s) | Value::Person(s) | Value::Id(s) | Value::Role(s) => (1 + s.len() / 16, 1),
        Value::Stream(q) => (4 + q.weight(), 8),
        Value::Json(j) => (json_value::parts(j), 1 + json_value::depth(j)),
        Value::List(items) | Value::Context(items) => many(2, &mut items.iter()),
        Value::Record(fields) => many(3, &mut fields.iter().map(|(_, v)| v)),
        Value::Map(items) => many(3, &mut items.iter().flat_map(|(k, v)| [k, v])),
        Value::Variant(_, Some(v)) => many(2, &mut std::iter::once(&**v)),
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
        desk.spot.take();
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
            notes: Vec::new(),
            clock: slice::Clock::new(
                match who {
                    Some(w) => desk.settings.limits(w.kind),
                    None => &desk.settings.common.limits,
                },
                desk.outside.spent(),
            ),
            rows: HashMap::new(),
            viewer: None,
            outside: None,
        }
    }

    /// Runs a condition, a key or a role to its end and gives its value.
    pub fn eval(&mut self, code: &Code, frame: &mut Frame) -> Res<Value> {
        // This may be called in the middle of work, which then cannot be moved aside.
        let outer = std::mem::replace(&mut self.clock.inside, true);
        let end = self.run(code, frame);
        self.clock.inside = outer;
        match end? {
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
            running: who.work,
        })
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
        let mut frame = Frame::new(code.slots, f.now.local(KEY_SLOT), f.now.local(START_SLOT));
        self.eval(code, &mut frame)
    }
}
