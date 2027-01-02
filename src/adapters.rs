//! The edges of the engine: a chat service, an AI model and a clock, each behind a trait, with
//! the console chat and the clock that `karta run` uses. The AI models are in `model`.

use crate::ai::Shape;
use crate::diag::clean;
use crate::value::Value;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::HashSet;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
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
    /// The bytes of the files that the payload points at. They are saved with it.
    pub files: Vec<Attached>,
}

impl Happened {
    /// A message with files: `m.files`, and the first picture of them as `m.image`.
    #[must_use]
    pub fn with(mut self, files: Vec<Attached>) -> Happened {
        if let (Value::Record(fields), false) = (&mut self.payload, files.is_empty()) {
            let all = files.iter().map(|f| Value::File(f.point())).collect();
            fields.push((FILES.into(), Value::List(all)));
        }
        self.files = files;
        self
    }
}

/// The field of a message for its files. A message without any is saved without it.
pub const FILES: &str = "files";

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
            files: Vec::new(),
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
    /// Shows a person an answer while it is being written. `None` means that it starts again.
    /// This is only a preview: the whole answer comes through `send`.
    fn live(&self, _to: &str, _answer: i64, _text: Option<&str>) {}
    /// The answer is complete or will not come. What was shown goes, once the message is there.
    fn live_end(&self, _answer: i64) {}
    /// Deletes what this service itself keeps about a person. Can be called again for the same
    /// person after a crash.
    fn forget(&self, _person: &str) -> Result<(), String> {
        Ok(())
    }
}

/// A picture or a document that goes to the AI.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    pub name: String,
    /// Such as `image/png`.
    pub media: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
    File(Arc<Attached>),
}

impl From<&str> for Part {
    fn from(text: &str) -> Part {
        Part::Text(text.into())
    }
}

/// A tool as the AI sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub what: String,
    /// The schema of an object with the inputs.
    pub inputs: Json,
    /// The schema is from somebody else, so it may use what services allow only when they
    /// do not promise to keep to it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loose: bool,
}

/// The AI asks for a tool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    /// From the service, which wants it back with the result.
    pub id: String,
    pub name: String,
    pub input: Json,
}

/// One message of the AI that asks for tools.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Calls {
    /// Which service wrote `raw`. Another one gets the message in its own form.
    pub service: String,
    /// The message as it came. Some services want every part of it back unchanged.
    pub raw: Json,
    pub text: String,
    pub calls: Vec<Call>,
}

/// What happened in an AI call since the question.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Round {
    Calls(Calls),
    /// For each call: its ID, the text, and whether the tool failed.
    Results(Vec<(String, String, bool)>),
    /// An answer of the wrong form, and what is wrong with it.
    Wrong {
        answer: String,
        why: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct ModelRequest {
    /// The same for every try of one AI call.
    pub id: i64,
    /// The name of the model in the program or in config.yaml.
    pub model: String,
    /// The kind of the agent that asks. It decides which model answers.
    pub agent: String,
    /// The agent's `role`, if it was given to `Context`. Kept apart from the rest, so that
    /// what a person wrote never stands where instructions stand.
    pub role: String,
    /// The other values given to `Context`, in order.
    pub parts: Vec<Part>,
    /// What the answer must be. Anything but a text comes back as JSON of that form.
    pub answer: Shape,
    pub tools: Vec<ToolInfo>,
    pub rounds: Vec<Round>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ModelResult {
    Answer(String),
    /// The AI wants tools to be run first.
    Calls(Calls),
    Refused,
    Cut,
    Invalid,
    Failed(String),
}

/// Takes an answer while it is being written. `None` means that it starts again from nothing.
pub type Live<'a> = &'a mut dyn FnMut(Option<&str>);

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

    /// The same, and shows the text while it is being written. What is shown is only a
    /// preview: the result is what counts.
    fn think_live(&self, request: &ModelRequest, _live: Live) -> Thought {
        self.think(request)
    }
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
