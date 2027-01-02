//! What a case that can wait keeps in its frame between two runs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::frame::Frame;
use crate::program::{FIRST_SLOT, KEY_SLOT, START_SLOT};
use crate::value::Value;
use crate::work::{Before, Entry};

/// What a case keeps from one run to the next, next to its answers in the database.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Log {
    pub flow: i64,
    /// The key and the start of the agent, and the message.
    pub(super) first: Vec<Value>,
    /// The step that runs now. Empty outside of steps.
    pub(super) step: String,
    /// How many times each thing was reached in this run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) counts: BTreeMap<String, u32>,
    /// What the code has read from records since the step began. Without it, a step would
    /// take another way when it runs again after its own changes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) reads: BTreeMap<String, Value>,
    /// What is being done, until its result is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pending: Option<Pending>,
    /// It ended with `continue`, so the message goes on to others.
    #[serde(default)]
    pub passed: bool,
    /// Steps that are finished stay, because of `transaction off`.
    #[serde(default)]
    pub finals: bool,
    /// The place of a question that must be asked again, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) again: Option<(String, u32, String)>,
    /// What had been read in this step before each of its questions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) marks: BTreeMap<i64, Vec<String>>,
    /// To whom it must still say that nothing came of it, with the last message to them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub telling: Vec<(String, i64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Pending {
    pub(super) step: String,
    pub(super) kind: String,
    pub(super) n: u32,
    /// It leaves a value.
    pub(super) gives: bool,
    /// Only kept for this step, and not shown to anyone.
    pub(super) read: bool,
}

/// The flow, what its step gets, and the same for what was only read.
pub type Arrived = (i64, Entry, Option<(String, Value)>);

impl Pending {
    pub(super) fn key(&self) -> String {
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

    /// The flow that it belongs to, or other work, as a number below zero, for a block that is
    /// a transaction. Messages wait for its end.
    pub fn flow_id(&self) -> Option<i64> {
        if self.tools_stay && self.is_called() {
            return None;
        }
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

    /// When the code first came to the wait where it is now.
    pub(super) fn waits_since(&mut self, now: i64) -> i64 {
        if self.is_called() {
            return now;
        }
        let Some(log) = &mut self.flow else {
            return now;
        };
        let Some(p) = &log.pending else { return now };
        let since = log.reads.entry(format!("{} since", p.key()));
        match since.or_insert(Value::Int(now)) {
            Value::Int(t) => *t,
            _ => now,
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
    pub fn arrived(&mut self) -> Option<Arrived> {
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

/// Counts one more of this kind in this step.
pub(super) fn count(log: &mut Log, kind: &str) -> u32 {
    let n = log
        .counts
        .entry(format!("{}/{kind}", log.step))
        .or_default();
    *n += 1;
    *n - 1
}

pub(super) fn end_log(f: &mut Frame) {
    if let Some(log) = &mut f.flow {
        let begin = format!("{}/", log.step);
        log.reads.retain(|k, _| !k.starts_with(&begin));
        log.marks.clear();
        log.step.clear();
    }
}
