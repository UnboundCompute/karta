//! Which instructions of a case are done only once, and under what name they are remembered.

use super::Turn;
use super::frame::Frame;
use crate::ai::Shape;
use crate::program::{Asking, DataOp, Op, RowOp};
use crate::store::json;
use crate::value::Value;

/// How one instruction is remembered.
pub(super) struct Kept<'o> {
    pub kind: String,
    /// How many values it takes.
    pub takes: usize,
    pub gives: bool,
    pub read: bool,
    /// What a saved answer must still be.
    pub shape: Option<&'o Shape>,
}

impl Turn<'_> {
    pub(super) fn kept<'o>(&self, f: &Frame, op: &'o Op) -> Option<Kept<'o>> {
        let kept = |kind: &str, takes: usize| Kept {
            kind: kind.into(),
            takes,
            gives: true,
            read: false,
            shape: None,
        };
        let read = |kind: String, takes: usize| Kept {
            read: true,
            ..kept(&kind, takes)
        };
        // Another form of the records must not be given to code that knows the new one.
        let named = |what: &str, table: usize| match self.program.data.get(table) {
            Some(def) => format!("{what} {} {}", def.name, json(&def.fields)),
            None => what.into(),
        };
        Some(match op {
            Op::Now => kept("now", 0),
            Op::Random { range } => kept("random", if *range { 2 } else { 1 }),
            Op::Data { table, op } => match op {
                DataOp::Add | DataOp::Set => {
                    let fields = self.program.data.get(*table).map_or(0, |d| d.fields.len());
                    let name = self.program.data.get(*table).map_or("", |d| &d.name);
                    kept(&format!("save {name}"), fields)
                }
                DataOp::Has | DataOp::Get => read(named(&format!("{op:?}"), *table), 1),
                _ => read(named(&format!("{op:?}"), *table), 0),
            },
            Op::Rows { table, op } => match op {
                RowOp::Add | RowOp::Set => {
                    let name = self.program.data.get(*table).map_or("", |d| &d.name);
                    kept(&format!("save {name}"), 1)
                }
                RowOp::ById => read(named("id", *table), 1),
                RowOp::Find { args, pick, .. } => read(named(&format!("{pick:?}"), *table), *args),
            },
            Op::Change => kept(&format!("change {}", top_data(f, 1)), 2),
            Op::Remove => kept(&format!("remove {}", top_data(f, 0)), 1),
            Op::Changes => read("changes".into(), 1),
            Op::Forget => kept("forget", 1),
            Op::Count { inputs, window, .. } => {
                read("count".into(), inputs.len() + usize::from(*window))
            }
            Op::Field(name) => match f.now.stack.last() {
                Some(v) if is_ref(v) => read(format!("field {} {name}", top_data(f, 0)), 1),
                _ => return None,
            },
            Op::Part(slot, name) => match f.now.locals.get(*slot) {
                Some(v) if is_ref(v) => read(format!("field {} {name}", data_of(v)), 0),
                _ => return None,
            },
            Op::Act { action, inputs, .. } => {
                let takes = inputs.as_ref().map_or(2, Vec::len);
                kept(&format!("act {action}"), takes)
            }
            Op::Think => kept("think", 1),
            Op::Ask(ask) if !ask.stream => Kept {
                shape: Some(&ask.answer),
                ..kept("think", 1 + usize::from(ask.turns))
            },
            Op::Words(a) => kept(&wording(a), 0),
            Op::AskPerson(a) => Kept {
                shape: a.answer.as_ref(),
                ..kept("ask", 1)
            },
            Op::Hear(_) => kept("ask", 0),
            Op::Until => kept("until", 1),
            Op::Wait => kept("wait", 1),
            Op::WaitEvent { event, timed, .. } => {
                kept(&format!("wait {event}"), usize::from(*timed))
            }
            Op::Tell { agent, event } => Kept {
                gives: false,
                ..kept(
                    &format!("tell {agent} {}", event.as_deref().unwrap_or("")),
                    1 + usize::from(event.is_some()),
                )
            },
            Op::AskAgent(agent) => kept(&format!("ask agent {agent}"), 2),
            Op::Report => kept("report", 1),
            Op::Parallel { .. } => kept("parallel", 1),
            Op::Do { inputs, .. } => Kept {
                gives: false,
                ..kept("do", *inputs)
            },
            Op::CancelAll | Op::CancelName(_) => Kept {
                gives: false,
                ..kept("cancel", 0)
            },
            _ => return None,
        })
    }
}

/// Another form of the answer needs other words. `say` has no answer.
pub(super) fn wording(a: &Asking) -> String {
    match &a.answer {
        Some(shape) => format!("words for {}", json(shape)),
        None => "words to say".into(),
    }
}

fn is_ref(v: &Value) -> bool {
    match v {
        Value::Ref(..) => true,
        Value::Variant(n, Some(v)) => n == "Some" && is_ref(v),
        _ => false,
    }
}

fn data_of(v: &Value) -> &str {
    match v {
        Value::Ref(data, _) => data,
        Value::Variant(_, Some(v)) => data_of(v),
        _ => "",
    }
}

/// The `data` of the value that is so many below the top.
fn top_data(f: &Frame, below: usize) -> &str {
    let at = f.now.stack.len().checked_sub(below + 1);
    at.map_or("", |i| data_of(&f.now.stack[i]))
}
