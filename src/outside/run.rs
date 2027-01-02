//! One attempt of an action: from its saved inputs to what is known about its end.

use std::sync::Arc;
use std::time::Duration;

use rusqlite::Connection;

use super::mcp::Servers;
use super::{Cleaner, Hands};
use crate::adapters::Attached;
use crate::ai;
use crate::program::{ActionDef, Code, FIRST_SLOT, Program, Retry};
use crate::store::{EngineError, Fault};
use crate::turn::{Frame, Turn};
use crate::value::{Type, Value};
use crate::work::{Desk, Programs};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Code,
    /// An earlier result was lost. Asks first if it happened, when the action has a `check`.
    Again,
    Undo,
}

/// Everything one attempt needs. It holds no secret, only saved values.
#[derive(Clone)]
pub struct Job {
    pub program: Arc<Program>,
    pub servers: Arc<Servers>,
    pub part: Part,
    pub action: String,
    pub inputs: Vec<(String, Value)>,
    /// The same on every attempt.
    pub key: String,
    /// What the action gave, for its `undo`.
    pub result: Option<Value>,
    pub within: Duration,
}

/// How an attempt ended.
#[derive(Clone, Debug)]
pub enum Ran {
    Done(Value),
    /// Certainly not done. `every` is true if that also holds for the attempts before.
    Failed {
        why: String,
        every: bool,
    },
    /// The result was lost. It may have happened.
    Lost(String),
    /// It did something and then went wrong, so trying again would not help.
    Unsure(String),
}

/// What a piece of code is given.
#[derive(Default)]
pub struct Given {
    pub key: Value,
    pub start: Value,
    pub inputs: Vec<Value>,
}

/// An action's code has no stored programs. Its work never outlives the attempt.
struct NoPrograms;
impl Programs for NoPrograms {
    fn get(&self, _: &Connection, _: &str) -> Result<Arc<Program>, EngineError> {
        Err(EngineError::Other("there are no programs here".into()))
    }
}

/// Runs code outside a turn to its end. The error says what went wrong.
pub fn evaluate(
    program: &Arc<Program>,
    servers: &Arc<Servers>,
    code: &Code,
    given: Given,
    within: Duration,
) -> Result<(Value, Vec<Attached>), String> {
    attempt(program, servers, code, given, within).map_err(|(hands, why)| why + &hands.place)
}

fn attempt(
    program: &Arc<Program>,
    servers: &Arc<Servers>,
    code: &Code,
    given: Given,
    within: Duration,
) -> Result<(Value, Vec<Attached>), (Box<Hands>, String)> {
    let hands = Hands::new(program.clone(), servers.clone(), within);
    let db = match Connection::open_in_memory() {
        Ok(db) => db,
        Err(e) => return Err((Box::new(hands), format!("Out of memory: {e}"))),
    };
    let spot = crate::work::Spot::default();
    let desk = Desk {
        tx: &db,
        programs: &NoPrograms,
        newest: program,
        outside: &crate::records::outside::Outsides::default(),
        now: crate::adapters::Clock::now(&crate::adapters::SystemClock),
        stop: &std::sync::atomic::AtomicBool::new(false),
        settings: &servers.settings,
        spot: &spot,
    };
    let mut turn = Turn::new(&desk, program, program, None);
    turn.outside = Some(Box::new(hands));
    let mut frame = Frame::new(code.slots, given.key, given.start);
    for (i, v) in given.inputs.into_iter().enumerate() {
        frame.set(FIRST_SLOT + i, v);
    }
    let result = turn.eval(code, &mut frame);
    let clean = Cleaner::new(&program.outside.secrets);
    match (result, turn.outside.take()) {
        (Ok(v), hands) => {
            let files = hands.map_or(Vec::new(), |h| h.files);
            Ok((clean.value(v.clone()), ai::used(&v, files)))
        }
        (Err(e), Some(mut hands)) => {
            hands.place = desk.place();
            let why = clean.text(match e {
                Fault::Error(e) => e,
                Fault::Engine(e) => e.to_string(),
            });
            Err((hands, why))
        }
        (Err(_), None) => unreachable!("only this function takes it"),
    }
}

/// Runs one attempt. This may take as long as `within` says, so it is called on a thread of
/// its own, never on the thread that owns the database.
/// The files are those that the result points at.
pub fn run(job: Job) -> (Ran, Vec<Attached>) {
    let mut files = Vec::new();
    (run_job(job, &mut files), files)
}

fn run_job(job: Job, files: &mut Vec<Attached>) -> Ran {
    let program = job.program.clone();
    let Some(def) = program.outside.action(&job.action) else {
        return built_in(job);
    };
    match (job.part, &def.retry) {
        (Part::Undo, _) => match &def.undo {
            Some(code) => once(&job, code, files),
            None => Ran::Failed {
                why: format!("`{}` has no `undo`", def.name),
                every: true,
            },
        },
        (Part::Again, Retry::Check(check)) => match once(&job, check, files) {
            Ran::Done(v) => match was_done(def, v) {
                Some(result) => Ran::Done(result),
                None => match once(&job, &def.code, files) {
                    Ran::Failed { why, .. } => Ran::Failed { why, every: true },
                    other => other,
                },
            },
            // Nothing is known yet. It is asked again later.
            Ran::Failed { why, .. } | Ran::Lost(why) | Ran::Unsure(why) => Ran::Lost(why),
        },
        _ => once(&job, &def.code, files),
    }
}

/// A `check` gives the result of the action if it happened, and nothing if it did not. For
/// an action without a result it says true or false.
fn was_done(def: &ActionDef, v: Value) -> Option<Value> {
    match (v, &def.gives) {
        (v, Type::Unit) => (v == Value::Bool(true)).then_some(Value::Unit),
        (Value::Unit, _) => None,
        (v, _) => Some(v),
    }
}

fn once(job: &Job, code: &Code, files: &mut Vec<Attached>) -> Ran {
    let given = Given {
        key: Value::Text(job.key.clone()),
        start: job.result.clone().unwrap_or_default(),
        inputs: job.inputs.iter().map(|(_, v)| v.clone()).collect(),
    };
    match attempt(&job.program, &job.servers, code, given, job.within) {
        Ok((v, held)) => {
            files.extend(held);
            Ran::Done(v)
        }
        // The code itself says that it failed, and only the writer can know that.
        Err((hands, why)) if hands.said => Ran::Failed { why, every: false },
        Err((hands, why)) => match hands.lost {
            Some(lost) => Ran::Lost(Cleaner::new(&job.program.outside.secrets).text(lost)),
            // Taking something back is tried until the service can be reached.
            None if job.part == Part::Undo && hands.unreached => Ran::Lost(why),
            None if hands.changed => Ran::Unsure(why),
            None => Ran::Failed { why, every: false },
        },
    }
}

/// `run`, `File` and the tools of MCP servers have no code of their own.
fn built_in(job: Job) -> Ran {
    let mut hands = Hands::new(job.program.clone(), job.servers, job.within);
    let clean = Cleaner::new(&job.program.outside.secrets);
    match hands.call(&job.action, job.inputs) {
        Ok(Value::Variant(how, v)) => match (&*how, v) {
            ("Done", Some(v)) => Ran::Done(clean.value(*v)),
            ("Failed", Some(why)) => Ran::Failed {
                why: clean.text(why.show()),
                every: false,
            },
            _ => Ran::Lost(clean.text(hands.lost.unwrap_or_default())),
        },
        Ok(_) => unreachable!("a call gives how it ended"),
        Err(why) => Ran::Failed { why, every: false },
    }
}
