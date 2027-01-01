//! What a case has already done. A case has no saved place: it always runs from its top, and
//! what has happened before is given to it again instead of being done twice.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::fits::{fits, fits_shape};
use super::frame::Frame;
use super::{End, Res, Turn, error};
use crate::ai::Shape;
use crate::program::{DataOp, FIRST_SLOT, KEY_SLOT, Op, RowOp, START_SLOT, StepOp};
use crate::store::json;
use crate::value::Value;
use crate::work::Entry;

/// The mark around the reason of a failure. No program can write this name.
const FAILED: &str = "!";

/// What a case keeps from one run to the next, next to its answers in the database.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Log {
    pub flow: i64,
    /// The key and the start of the agent, and the message.
    first: Vec<Value>,
    /// The step that runs now. Empty outside of steps.
    step: String,
    /// How many times each thing was reached in this run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    counts: BTreeMap<String, u32>,
    /// What the code has read from records since the step began. Without it, a step would
    /// take another way when it runs again after its own changes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    reads: BTreeMap<String, Value>,
    /// What is being done, until its result is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<Pending>,
    /// It ended with `continue`, so the message goes on to others.
    #[serde(default)]
    pub passed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Pending {
    step: String,
    kind: String,
    n: u32,
    /// It leaves a value.
    gives: bool,
    /// Only kept for this step, and not shown to anyone.
    read: bool,
}

impl Pending {
    fn key(&self) -> String {
        format!("{}/{}/{}", self.step, self.kind, self.n)
    }
}

/// How one instruction is remembered.
struct Kept<'o> {
    kind: String,
    /// How many values it takes.
    takes: usize,
    gives: bool,
    read: bool,
    /// What a saved answer must still be.
    shape: Option<&'o Shape>,
}

impl Frame {
    /// The start of a case that can wait.
    pub fn of_flow(flow: i64, key: Value, start: Value, event: Value) -> Frame {
        let log = Log {
            flow,
            first: vec![key, start, event],
            ..Log::default()
        };
        let mut f = Frame {
            keep: true,
            flow: Some(Box::new(log)),
            ..Frame::default()
        };
        f.to_top();
        f
    }

    /// Forgets its place. What it waits for stays known.
    pub fn to_top(&mut self) {
        let Some(log) = &mut self.flow else { return };
        log.step.clear();
        log.counts.clear();
        let mut locals = vec![Value::Unit; FIRST_SLOT + 1];
        for (slot, v) in [KEY_SLOT, START_SLOT, FIRST_SLOT].iter().zip(&log.first) {
            locals[*slot] = v.clone();
        }
        self.callers.clear();
        self.now = super::frame::Call {
            locals,
            ..Default::default()
        };
    }

    /// Nothing counts as read or waited for any more.
    pub fn start_over(&mut self) {
        if let Some(log) = &mut self.flow {
            log.reads.clear();
            log.pending = None;
        }
        self.reads.clear();
        self.turn = None;
        self.to_top();
    }

    pub fn log(&self) -> Option<&Log> {
        self.flow.as_deref()
    }

    /// The step that it is in, or waits in.
    pub fn step(&self) -> &str {
        let Some(log) = &self.flow else { return "" };
        match &log.pending {
            Some(p) => &p.step,
            None => &log.step,
        }
    }

    /// Code that the engine called runs on top of it, such as a tool.
    pub fn is_called(&self) -> bool {
        let mut calls = self.callers.iter().chain([&self.now]);
        calls.any(|c| c.guard.is_some())
    }

    /// It waits at its top, and the newest program can go on with it.
    pub fn is_at_top(&self) -> bool {
        self.flow.is_some() && self.turn.is_none() && !self.is_called()
    }

    /// Stops waiting, so that the case runs again and finds out by itself what is missing.
    pub fn look_again(&mut self) {
        if let Some(log) = &mut self.flow {
            log.pending = None;
        }
    }

    /// The result it waited for, with what it belongs to.
    pub fn arrived(&mut self) -> Option<(i64, Entry, Option<(String, Value)>)> {
        let v = self.now.stack.pop();
        self.to_top();
        let log = self.flow.as_mut()?;
        let p = log.pending.take()?;
        let v = v.unwrap_or(Value::Unit);
        let read = p.read.then(|| (p.key(), v.clone()));
        let entry = Entry {
            step: p.step,
            kind: p.kind,
            n: p.n,
            value: v,
        };
        Some((log.flow, entry, read))
    }

    pub fn keep_read(&mut self, key: String, v: Value) {
        if let Some(log) = &mut self.flow {
            log.reads.insert(key, v);
        }
    }
}

impl<'a> Turn<'a> {
    /// The result of the last instruction is there.
    pub(super) fn keep_result(&mut self, f: &mut Frame) -> Res<()> {
        let Some(p) = f.flow.as_mut().and_then(|l| l.pending.take()) else {
            return Ok(());
        };
        let v = match p.gives {
            true => f.now.stack.last().cloned().unwrap_or(Value::Unit),
            false => Value::Unit,
        };
        self.keep(f, p, v)
    }

    /// The last instruction failed. It fails again in the next run, or the code would take
    /// another way there.
    pub(super) fn keep_failure(&mut self, f: &mut Frame, why: &str) -> Res<()> {
        if f.is_called() {
            return Ok(());
        }
        let Some(p) = f.flow.as_mut().and_then(|l| l.pending.take()) else {
            return Ok(());
        };
        self.keep(f, p, Value::variant(FAILED, Some(Value::text(why))))
    }

    fn keep(&mut self, f: &mut Frame, p: Pending, v: Value) -> Res<()> {
        let Some(log) = &mut f.flow else {
            return Ok(());
        };
        if p.read {
            log.reads.insert(p.key(), v);
            return Ok(());
        }
        let entry = Entry {
            step: p.step,
            kind: p.kind,
            n: p.n,
            value: v,
        };
        Ok(self.desk.keep(log.flow, &entry)?)
    }

    /// Does this instruction from what is saved, if it was done before. If not, its result
    /// will be saved.
    pub(super) fn replayed(&mut self, f: &mut Frame, op: &Op) -> Res<bool> {
        if f.is_called() {
            return Ok(false);
        }
        match op {
            Op::Step(s) => {
                self.begin_step(f, s)?;
                return Ok(true);
            }
            Op::TryBegin { to, inner } => {
                // A failure takes back what was changed since the `try` first began.
                let now = Value::Int(f.changes);
                let first = match self.once(f, "try", now.clone()) {
                    Some(Value::Int(n)) => n,
                    _ => f.changes,
                };
                self.open_try_at(f, *to, *inner, first);
                return Ok(true);
            }
            Op::Act { inputs: None, .. }
                if matches!(f.now.stack.last(), Some(Value::Stream(_))) =>
            {
                let words = Kept {
                    kind: "words".into(),
                    takes: 1,
                    gives: true,
                    read: false,
                    shape: None,
                };
                if !self.replay(f, words)? {
                    return Ok(false);
                }
            }
            _ => {}
        }
        match self.kept(f, op) {
            Some(kept) => self.replay(f, kept),
            None => Ok(false),
        }
    }

    fn replay(&mut self, f: &mut Frame, kept: Kept) -> Res<bool> {
        let Some(log) = &mut f.flow else {
            return Ok(false);
        };
        let p = Pending {
            step: log.step.clone(),
            n: count(log, &kept.kind),
            kind: kept.kind,
            gives: kept.gives,
            read: kept.read,
        };
        let saved = match p.read {
            true => log.reads.get(&p.key()).cloned(),
            false => self.desk.kept(log.flow, &p.step, &p.kind, p.n)?,
        };
        let usable = |v: &Value| kept.shape.is_none_or(|s| fits_answer(v, s));
        let Some(v) = saved.filter(usable) else {
            log.pending = Some(p);
            return Ok(false);
        };
        f.pop_many(kept.takes)?;
        match v {
            Value::Variant(name, Some(why)) if name == FAILED => error(why.show()),
            v => {
                if p.gives {
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Ok(true)
            }
        }
    }

    /// The value that was there when the code first came here.
    fn once(&mut self, f: &mut Frame, kind: &str, now: Value) -> Option<Value> {
        let log = f.flow.as_mut()?;
        let n = count(log, kind);
        let key = format!("{}/{kind}/{n}", log.step);
        let old = log.reads.get(&key).cloned();
        log.reads.entry(key).or_insert(now);
        old
    }

    /// Was this failure already handled in an earlier run. Then all is taken back already.
    pub(super) fn was_caught(&mut self, f: &mut Frame) -> bool {
        !f.is_called() && self.once(f, "caught", Value::Unit).is_some()
    }

    fn begin_step(&mut self, f: &mut Frame, s: &StepOp) -> Res<()> {
        let flow = match &mut f.flow {
            Some(log) => {
                log.step.clone_from(&s.name);
                log.flow
            }
            None => return error("The program is damaged: a step outside of a case"),
        };
        let Some(v) = self.desk.kept(flow, &s.name, "value", 0)? else {
            return Ok(());
        };
        let data = &self.program.data;
        let mut all = vec![(s.slot, v)];
        let mut fit = fits(&all[0].1, &s.ty, data);
        for (name, slot, ty) in &s.sets {
            match self.desk.kept(flow, &s.name, &format!("set {name}"), 0)? {
                Some(v) if fits(&v, ty, data) => all.push((*slot, v)),
                _ => fit = false,
            }
        }
        if !fit {
            // The step runs again. What it has done stays done.
            return Ok(());
        }
        for (slot, v) in all {
            let v = self.checked(v)?;
            f.set(slot, v);
        }
        f.now.pc = s.to;
        end_log(f);
        Ok(())
    }

    /// Saves what the step gave, and what it has set.
    pub(super) fn end_step(
        &mut self,
        f: &mut Frame,
        slot: usize,
        sets: &[(String, usize)],
    ) -> Res<()> {
        let value = f.pop()?;
        f.set(slot, value.clone());
        let Some(log) = &f.flow else { return Ok(()) };
        let entry = |kind: String, value| Entry {
            step: log.step.clone(),
            kind,
            n: 0,
            value,
        };
        for (name, slot) in sets {
            let set = entry(format!("set {name}"), f.now.local(*slot));
            self.desk.keep(log.flow, &set)?;
        }
        self.desk.keep(log.flow, &entry("value".into(), value))?;
        end_log(f);
        Ok(())
    }

    /// The run is over for now. A result that is known already is saved with it.
    pub fn rest(&mut self, f: &mut Frame, end: &End) -> Res<()> {
        if f.is_called() || *end == End::Moved {
            return Ok(());
        }
        if *end == End::Again {
            self.keep_result(f)?;
        }
        f.to_top();
        Ok(())
    }

    fn kept<'o>(&self, f: &Frame, op: &'o Op) -> Option<Kept<'o>> {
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
            Op::Wait => kept("wait", 1),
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

/// Counts one more of this kind in this step.
fn count(log: &mut Log, kind: &str) -> u32 {
    let n = log
        .counts
        .entry(format!("{}/{kind}", log.step))
        .or_default();
    *n += 1;
    *n - 1
}

fn end_log(f: &mut Frame) {
    if let Some(log) = &mut f.flow {
        let begin = format!("{}/", log.step);
        log.reads.retain(|k, _| !k.starts_with(&begin));
        log.step.clear();
    }
}

fn fits_answer(v: &Value, shape: &Shape) -> bool {
    match v {
        Value::Variant(name, Some(v)) if matches!(&**name, "Answer" | "Done") => {
            fits_shape(v, shape)
        }
        _ => true,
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
