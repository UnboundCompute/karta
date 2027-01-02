//! A chat service, an AI model and a clock that do what a test tells them to.

use karta::adapters::{
    Call, Calls, Chat, Clock, Incoming, Letter, Model, ModelRequest, ModelResult, Part,
    SendRequest, SendResult, Thought, Usage,
};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Condvar, Mutex};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A clock that only moves when told to.
pub struct FakeClock(AtomicI64);

impl FakeClock {
    pub fn new(at: i64) -> Self {
        Self(AtomicI64::new(at))
    }
    /// The engine must be told with `Handle::wake`.
    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// What the fake chat does with the next sends.
#[derive(Clone, Debug, PartialEq)]
pub enum Fate {
    Deliver,
    /// Delivered, but the answer never comes back.
    LoseAfter,
    /// Never delivered, and the answer never comes back.
    LoseBefore,
    Fail,
    /// Hangs until `FakeChat::release`, then delivers.
    Hang,
}

#[derive(Default)]
struct ChatState {
    fates: VecDeque<Fate>,
    attempts: Vec<SendRequest>,
    delivered: Vec<(String, Letter)>,
    keys: HashMap<String, Vec<u8>>,
    open: bool,
}

/// A chat service in memory. It records every attempt, and delivers each key once.
#[derive(Default)]
pub struct FakeChat {
    state: Mutex<ChatState>,
    released: Condvar,
}

impl FakeChat {
    pub fn plan(&self, fates: &[Fate]) {
        lock(&self.state).fates.extend(fates.iter().cloned());
    }
    pub fn release(&self) {
        lock(&self.state).open = true;
        self.released.notify_all();
    }
    pub fn attempts(&self) -> Vec<SendRequest> {
        lock(&self.state).attempts.clone()
    }
    pub fn delivered(&self) -> Vec<Letter> {
        let state = lock(&self.state);
        state.delivered.iter().map(|(_, l)| l.clone()).collect()
    }
    pub fn texts(&self) -> Vec<String> {
        self.delivered().into_iter().map(|l| l.text).collect()
    }
}

impl Chat for FakeChat {
    /// `id|from|text`.
    fn receive(&self, raw: &str) -> Option<Incoming> {
        let mut parts = raw.splitn(3, '|');
        Some(Incoming {
            id: parts.next()?.into(),
            from: parts.next()?.into(),
            text: parts.next()?.into(),
        })
    }

    fn send(&self, request: &SendRequest) -> SendResult {
        let mut state = lock(&self.state);
        state.attempts.push(request.clone());
        let fate = state.fates.pop_front().unwrap_or(Fate::Deliver);
        if fate == Fate::Hang {
            while !state.open {
                state = self.released.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        }
        match fate {
            Fate::LoseBefore => return SendResult::Lost,
            Fate::Fail => {
                return SendResult::Failed {
                    why: "refused by the service".into(),
                    every_attempt: false,
                };
            }
            _ => {}
        }
        if !state.keys.contains_key(&request.key) {
            state
                .keys
                .insert(request.key.clone(), request.bytes.clone());
            if let Some(letter) = request.letter() {
                state.delivered.push((request.key.clone(), letter));
            }
        }
        if fate == Fate::LoseAfter {
            SendResult::Lost
        } else {
            SendResult::Done
        }
    }
}

/// What the fake model says next.
#[derive(Clone, Debug)]
pub enum Script {
    Say(ModelResult),
    /// Hangs until `FakeModel::release`, then answers.
    Hang(ModelResult),
}

/// A text and the tools that the model calls with it, in this order.
pub fn moves(text: &str, all: &[(&str, serde_json::Value)]) -> Script {
    let calls = all.iter().enumerate().map(|(i, (name, input))| Call {
        id: format!("t{i}"),
        name: (*name).into(),
        input: input.clone(),
    });
    Script::Say(ModelResult::Calls(Calls {
        service: "test".into(),
        raw: serde_json::Value::Null,
        text: text.into(),
        calls: calls.collect(),
    }))
}

#[derive(Default)]
struct ModelState {
    script: VecDeque<Script>,
    asked: Vec<ModelRequest>,
    open: bool,
}

/// A model with scripted answers. With no script left it answers `answer to:` and the last
/// line it was given.
#[derive(Default)]
pub struct FakeModel {
    state: Mutex<ModelState>,
    released: Condvar,
}

impl FakeModel {
    pub fn plan(&self, script: impl IntoIterator<Item = Script>) {
        lock(&self.state).script.extend(script);
    }
    pub fn say(&self, answers: &[&str]) {
        self.plan(
            answers
                .iter()
                .map(|a| Script::Say(ModelResult::Answer((*a).into()))),
        );
    }
    pub fn release(&self) {
        lock(&self.state).open = true;
        self.released.notify_all();
    }
    pub fn asked(&self) -> Vec<ModelRequest> {
        lock(&self.state).asked.clone()
    }
}

/// The texts of a question, without its files.
pub fn said(request: &ModelRequest) -> Vec<&str> {
    let mut all = Vec::new();
    for part in &request.parts {
        if let Part::Text(text) = part {
            all.push(text.as_str());
        }
    }
    all
}

/// The answer a fake gives when nobody scripted one. A role that stands alone is the
/// question.
fn echo(request: &ModelRequest) -> ModelResult {
    let last = said(request)
        .last()
        .copied()
        .unwrap_or(&request.role)
        .lines()
        .last()
        .unwrap_or("");
    ModelResult::Answer(format!("answer to: {last}"))
}

impl Model for FakeModel {
    /// Every call uses 10 tokens in and 3 out.
    fn think(&self, request: &ModelRequest) -> Thought {
        let mut state = lock(&self.state);
        state.asked.push(request.clone());
        let result = match state.script.pop_front() {
            None => echo(request),
            Some(Script::Say(r)) => r,
            Some(Script::Hang(r)) => {
                while !state.open {
                    state = self.released.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                r
            }
        };
        let usage = Some(Usage {
            input: 10,
            output: 3,
        });
        Thought { result, usage }
    }
}
