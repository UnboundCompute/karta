//! The edges of the engine: a chat service, an AI model and a clock, each behind a trait, with
//! the console chat and the clock that `karta run` uses. The AI models are in `model`.

use crate::diag::clean;
use crate::value::Value;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// An event as an adapter hands it over. The adapter has checked who sent it, and gives the
/// same `id` if the service delivers the same message twice.
#[derive(Clone, Debug)]
pub struct Incoming {
    pub id: String,
    pub from: String,
    pub text: String,
}

/// An event of any kind, as it is saved.
#[derive(Clone, Debug)]
pub struct Happened {
    pub id: String,
    pub kind: String,
    /// The person it comes from, or else the service.
    pub sender: String,
    pub payload: Value,
}

impl From<Incoming> for Happened {
    fn from(e: Incoming) -> Happened {
        Happened {
            payload: Value::Record(vec![
                ("id".into(), Value::Id(e.id.clone())),
                ("from".into(), Value::Person(e.from.clone())),
                ("text".into(), Value::Text(e.text)),
            ]),
            id: e.id,
            kind: "Message".into(),
            sender: e.from,
        }
    }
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
    /// The agent's `role`, if it was given to `Context`. Kept apart from the rest, so that
    /// what a person wrote never stands where instructions stand.
    pub role: String,
    /// The other values given to `Context`, in order.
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

/// Tokens, as the service counted them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub input: i64,
    pub output: i64,
}

/// How one AI call ended, and what it used if the service said so. A refusal or an answer
/// that was cut off is paid for too.
#[derive(Clone, Debug, PartialEq)]
pub struct Thought {
    pub result: ModelResult,
    pub usage: Option<Usage>,
}

impl From<ModelResult> for Thought {
    fn from(result: ModelResult) -> Thought {
        Thought {
            result,
            usage: None,
        }
    }
}

/// An AI model. It is called on its own thread. The engine stops waiting a little after the
/// time limit of the model, and throws away what comes later.
pub trait Model: Send + Sync {
    fn think(&self, request: &ModelRequest) -> Thought;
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

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A poisoned lock means another thread panicked. The data here is still whole.
    m.lock().unwrap_or_else(|e| e.into_inner())
}
