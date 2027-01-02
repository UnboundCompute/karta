//! Failures: who handles one, and what is taken back first.

use serde::{Deserialize, Serialize};

use super::frame::Frame;
use super::undo::Undo;
use super::{End, Res, Turn, error};
use crate::value::Value;

/// A `try` that is open.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Mark {
    /// Where its `except` begins.
    to: usize,
    /// The first of the local values that only its lines use.
    inner: usize,
    /// How much was on the stack.
    depth: usize,
    #[serde(default)]
    quiet: usize,
    /// The number that the next change had.
    changes: i64,
}

impl Frame {
    /// Code may still go back to a place before now.
    pub(super) fn may_go_back(&self) -> bool {
        let open = |c: &super::frame::Call| !c.tries.is_empty() || c.guard.is_some();
        self.keep || open(&self.now) || self.callers.iter().any(open)
    }

    /// The first change that its outermost open `try` would take back.
    fn tried_from(&self) -> Option<i64> {
        let calls = self.callers.iter().chain([&self.now]);
        calls
            .flat_map(|c| c.guard.into_iter().chain(c.tries.iter().map(|m| m.changes)))
            .min()
    }

    /// The first change to take back if this work ends here, without going on.
    pub fn undo_from(&self) -> Option<i64> {
        if self.whole {
            return Some(0);
        }
        let turn = self.open().map(|o| o.changes);
        turn.into_iter().chain(self.tried_from()).min()
    }
}

impl<'a> Turn<'a> {
    /// Calls a function on top of work that is paused, for the engine itself. The run ends
    /// with `End::Given`, holding `Done(value)` or `Failed(why)`, and the work is then as it was
    /// before the call. What a failed call has changed is taken back.
    pub fn call_guarded(&mut self, f: &mut Frame, func: usize, inputs: Vec<Value>) -> Res<()> {
        self.call(f, func, inputs)?;
        f.now.guard = Some(f.changes);
        Ok(())
    }

    pub(super) fn open_try(&self, f: &mut Frame, to: usize, inner: usize) {
        self.open_try_at(f, to, inner, f.changes);
    }

    /// A case that runs again was inside this `try` before, with an earlier change.
    pub(super) fn open_try_at(&self, f: &mut Frame, to: usize, inner: usize, changes: i64) {
        let depth = f.now.stack.len();
        f.now.tries.push(Mark {
            to,
            inner,
            depth,
            quiet: f.now.quiet,
            changes,
        });
    }

    /// Finds the innermost place that handles this failure and makes the frame go on there.
    /// Without one, the failure comes back. Gives a reason to stop if the engine handles it.
    pub(super) fn caught(&mut self, f: &mut Frame, why: String) -> Res<Option<End>> {
        loop {
            if let Some(m) = f.now.tries.pop() {
                if let Some(hands) = &mut self.outside {
                    hands.said = false;
                }
                if f.flow.is_none() || !self.was_caught(f) {
                    self.go_back(f, m.changes)?;
                }
                f.now.stack.truncate(m.depth);
                f.now.locals.truncate(m.inner);
                f.now.pc = m.to;
                f.now.quiet = m.quiet;
                f.push(Value::Record(vec![("why".into(), Value::Text(why))]));
                return Ok(None);
            }
            let guard = f.now.guard;
            let Some(caller) = f.callers.pop() else {
                return error(why);
            };
            f.now = caller;
            if let Some(changes) = guard {
                self.go_back(f, changes)?;
                let why = Value::variant("Failed", Some(Value::Text(why)));
                return Ok(Some(End::Given(why)));
            }
        }
    }

    /// Takes back what this work has changed since its change number `from`.
    fn go_back(&mut self, f: &mut Frame, from: i64) -> Res<()> {
        let Ok(who) = self.who() else { return Ok(()) };
        self.write_notes(f)?;
        let names = self.desk.take_back(who.agent, who.owner(), from)?;
        self.touched.extend(names);
        self.rows.clear();
        f.changes = from;
        Ok(())
    }

    /// What this work has changed since its change number `from` is final.
    pub(super) fn settle_notes(&mut self, f: &mut Frame, from: i64) -> Res<()> {
        self.notes.retain(|(n, _)| *n < from);
        if f.noted {
            self.desk.forget_from(self.who()?.owner(), from)?;
        }
        f.changes = from;
        Ok(())
    }

    /// Notes a change, so that it can be taken back. Saved only if the work pauses first.
    pub(super) fn changed(&mut self, f: &mut Frame, what: Undo) {
        self.notes.push((f.changes, what));
        f.changes += 1;
    }

    /// Work that cancelled the case which it belonged to keeps what it does.
    pub(super) fn still_kept(&self, f: &mut Frame, work: Option<i64>) -> Res<()> {
        if let Some(work) = work
            && f.flow.is_none()
            && !f.whole
        {
            f.keep = f.keep && self.desk.belongs(work)?;
        }
        Ok(())
    }

    pub(super) fn write_notes(&mut self, f: &mut Frame) -> Res<()> {
        let owner = self.who()?.owner();
        for (n, what) in std::mem::take(&mut self.notes) {
            self.desk.note(owner, n, &what)?;
            f.noted = true;
        }
        Ok(())
    }
}
