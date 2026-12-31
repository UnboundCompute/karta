//! The edges of the engine: a chat service, an AI model and a clock, each behind a trait, with
//! a console chat for `karta run` and fakes for tests.

use crate::diag::clean;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// An event as an adapter hands it over. The adapter has checked who sent it, and gives the
/// same `id` if the service delivers the same message twice.
#[derive(Clone, Debug)]
pub struct Incoming {
    pub id: String,
    pub from: String,
    pub text: String,
}

/// The exact bytes and key of one action. Both stay the same however often it is sent.
#[derive(Clone, Debug)]
pub struct SendRequest {
    pub key: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Letter {
    pub to: String,
    pub text: String,
}

impl SendRequest {
    pub fn letter(&self) -> Option<Letter> {
        serde_json::from_slice(&self.bytes).ok()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SendResult {
    Done,
    /// It certainly did not happen. `every_attempt` says that no earlier attempt with this
    /// key happened either. Without it, a failure after a lost result proves nothing.
    Failed {
        why: String,
        every_attempt: bool,
    },
    /// It may or may not have happened.
    Lost,
}

/// A chat service. `send` is keyed: for 24 hours, a second send with the same key must not
/// reach the person again. That is what makes sending again after a lost result safe.
pub trait Chat: Send + Sync {
    /// Turns raw input into an event with a checked sender, or `None` to ignore it.
    fn receive(&self, raw: &str) -> Option<Incoming>;
    fn send(&self, request: &SendRequest) -> SendResult;
}

#[derive(Clone, Debug)]
pub struct ModelRequest {
    /// The same for every try of one AI call.
    pub id: i64,
    /// The name after `uses model`.
    pub model: String,
    /// The values given to `Context`, in order.
    pub parts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ModelResult {
    Answer(String),
    Refused,
    Cut,
    Invalid,
    Failed(String),
}

/// An AI model. It is called on its own thread and may take as long as it likes: the engine
/// stops waiting after its time limit.
pub trait Model: Send + Sync {
    fn think(&self, request: &ModelRequest) -> ModelResult;
}

/// Milliseconds since 1970, UTC.
pub trait Clock: Send + Sync {
    fn now(&self) -> i64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
    }
}

/// Chat over standard input and output. Every line typed is a message from one person.
///
/// A terminal cannot recognise a repeated key across runs. If the program is killed between
/// printing a line and saving that it was printed, the next run prints it once more.
pub struct ConsoleChat {
    person: String,
    run: String,
    count: AtomicU64,
    shown: Mutex<HashSet<String>>,
}

impl ConsoleChat {
    /// `run` must differ between runs, so that a new line never looks like an old one.
    pub fn new(person: &str, run: &str) -> Self {
        Self {
            person: person.into(),
            run: run.into(),
            count: AtomicU64::new(0),
            shown: Mutex::new(HashSet::new()),
        }
    }
}

impl Chat for ConsoleChat {
    fn receive(&self, raw: &str) -> Option<Incoming> {
        let text = raw.trim_end_matches(['\n', '\r']);
        if text.trim().is_empty() {
            return None;
        }
        let n = self.count.fetch_add(1, Ordering::SeqCst);
        Some(Incoming {
            id: format!("console-{}-{n}", self.run),
            from: self.person.clone(),
            text: text.into(),
        })
    }

    fn send(&self, request: &SendRequest) -> SendResult {
        let Some(letter) = request.letter() else {
            return SendResult::Failed {
                why: "The request cannot be read".into(),
                every_attempt: true,
            };
        };
        let mut shown = lock(&self.shown);
        if shown.contains(&request.key) {
            return SendResult::Done;
        }
        let line = format!("[to {}] {}\n", clean(&letter.to), clean(&letter.text));
        let mut out = std::io::stdout().lock();
        match out.write_all(line.as_bytes()).and_then(|()| out.flush()) {
            Ok(()) => {
                shown.insert(request.key.clone());
                SendResult::Done
            }
            Err(_) => SendResult::Lost,
        }
    }
}

/// Always gives the same answer. Used by `karta run` until a real model is connected.
pub struct CannedModel;

pub const CANNED: &str = "I hear you. (This is a fixed reply: no real AI is connected.)";

impl Model for CannedModel {
    fn think(&self, _: &ModelRequest) -> ModelResult {
        ModelResult::Answer(CANNED.into())
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A poisoned lock means another thread panicked. The data here is still whole.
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

/// The answer a fake gives when nobody scripted one.
pub fn echo(request: &ModelRequest) -> ModelResult {
    let last = request
        .parts
        .last()
        .and_then(|p| p.lines().last())
        .unwrap_or("");
    ModelResult::Answer(format!("answer to: {last}"))
}

impl Model for FakeModel {
    fn think(&self, request: &ModelRequest) -> ModelResult {
        let mut state = lock(&self.state);
        state.asked.push(request.clone());
        match state.script.pop_front() {
            None => echo(request),
            Some(Script::Say(r)) => r,
            Some(Script::Hang(r)) => {
                while !state.open {
                    state = self.released.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                r
            }
        }
    }
}
