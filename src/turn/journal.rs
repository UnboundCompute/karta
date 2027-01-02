//! What a case has already done. A case has no saved place: it always runs from its top, and
//! what has happened before is given to it again instead of being done twice.

use super::fits::{fits, fits_shape};
use super::frame::Frame;
use super::kept::{Kept, wording};
use super::log::{Pending, count, end_log};
use super::{End, Res, Turn, error};
use crate::ai::Shape;
use crate::program::{Asking, Op, StepOp};
use crate::store::Fault;
use crate::value::Value;
use crate::work::Entry;

/// The mark around the reason of a failure. No program can write this name.
const FAILED: &str = "!";

impl<'a> Turn<'a> {
    /// The result of the last instruction is there.
    pub(super) fn keep_result(&mut self, f: &mut Frame) -> Res<()> {
        // A tool runs on top of the code that waits for the AI, whose answer is not there yet.
        if f.is_called() {
            return Ok(());
        }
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
        let program = self.program;
        let mut all = vec![(s.slot, v)];
        let mut fit = fits(&all[0].1, &s.ty, program);
        for (name, slot, ty) in &s.sets {
            match self.desk.kept(flow, &s.name, &format!("set {name}"), 0)? {
                Some(v) if fits(&v, ty, program) => all.push((*slot, v)),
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

fn fits_answer(v: &Value, shape: &Shape) -> bool {
    match v {
        Value::Variant(name, Some(v)) if matches!(&**name, "Answer" | "Done") => {
            fits_shape(v, shape)
        }
        _ => true,
    }
}
