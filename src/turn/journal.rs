//! What a case has already done. A case has no saved place: it always runs from its top, and
//! what has happened before is given to it again instead of being done twice.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::fits::{fits, fits_shape};
use super::frame::Frame;
use super::kept::{Kept, wording};
use super::{End, Res, Turn, error};
use crate::ai::Shape;
use crate::program::{Asking, FIRST_SLOT, KEY_SLOT, Op, START_SLOT, StepOp};
use crate::store::Fault;
use crate::value::Value;
use crate::work::{Before, Entry};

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
    /// Steps that are finished stay, because of `transaction off`.
    #[serde(default)]
    pub finals: bool,
    /// The place of a question that must be asked again, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    again: Option<(String, u32, String)>,
    /// What had been read in this step before each of its questions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    marks: BTreeMap<i64, Vec<String>>,
    /// To whom it must still say that nothing came of it, with the last message to them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub telling: Vec<(String, i64)>,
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
            log.marks.clear();
            log.again = None;
            log.telling.clear();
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

    /// The flow that it belongs to.
    pub(super) fn flow_id(&self) -> Option<i64> {
        self.flow.as_ref().map(|l| l.flow).or(self.branch_of)
    }

    pub fn log_mut(&mut self) -> Option<&mut Log> {
        self.flow.as_deref_mut()
    }

    /// Why the question that comes next is asked again.
    pub(super) fn reason_to_ask(&self) -> Option<String> {
        let log = self.flow.as_ref()?;
        let (step, n, why) = log.again.as_ref()?;
        let now = log.counts.get(&format!("{step}/ask")).copied();
        (*step == log.step && now.unwrap_or(0) == *n).then(|| why.clone())
    }

    /// The question is out now.
    pub(super) fn asked(&mut self, question: i64) {
        if let Some(log) = &mut self.flow {
            log.again = None;
            let read = log.reads.keys().cloned().collect();
            log.marks.insert(question, read);
        }
    }

    /// Goes back to the moment before a question was asked.
    pub(super) fn ask_again(&mut self, q: &Before, why: String) {
        if let Some(log) = &mut self.flow {
            // Without the marks, its step is over and has to read all anew.
            let known = log.marks.remove(&q.question).unwrap_or_default();
            log.reads.retain(|k, _| known.contains(k));
            log.marks.clear();
            log.again = Some((q.step.clone(), q.n, why));
        }
    }

    /// Where the question that is being asked stands in its case.
    pub(super) fn asks_at(&self) -> Option<(i64, String, u32)> {
        let log = self.flow.as_ref().filter(|_| !self.is_called())?;
        let p = log.pending.as_ref()?;
        Some((log.flow, p.step.clone(), p.n))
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
            Op::Words(a) if self.is_asked(f, a)? => return Ok(true),
            _ => {}
        }
        match self.kept(f, op) {
            Some(kept) => self.replay(f, kept),
            None => Ok(false),
        }
    }

    /// A question that is out, or has its answer, needs no words any more.
    fn is_asked(&mut self, f: &mut Frame, a: &Asking) -> Res<bool> {
        let (Some(shape), Some(log)) = (&a.answer, &mut f.flow) else {
            return Ok(false);
        };
        let n = log.counts.get(&format!("{}/ask", log.step));
        let place = (log.flow, log.step.clone(), n.copied().unwrap_or(0));
        let known = match self.desk.kept(place.0, &place.1, "ask", place.2)? {
            Some(v) => fits_answer(&v, shape),
            None => false,
        };
        let open = || {
            Ok(self
                .desk
                .question_at(&place)?
                .is_some_and(|q| q.shape == *shape))
        };
        if !known && !open().map_err(Fault::Engine)? {
            return Ok(false);
        }
        count(log, &wording(a));
        f.push(Value::variant("Answer", Some(Value::text(""))));
        Ok(true)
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
        log.marks.clear();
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
