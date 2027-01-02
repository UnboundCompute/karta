//! Runs the code of an action, on a thread of its own and away from the database.
//!
//! `run` is the one way in. The code may reach other services, and nothing else: it has no
//! agent, and the database it sees is an empty one in memory.

mod hidden;
mod http;
pub mod json;
pub mod mcp;
mod process;
mod run;

pub use hidden::{Cleaner, Hidden, read as read_secret};
pub use run::{Given, Job, Part, Ran, evaluate, run};

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::adapters::Attached;
use crate::ai::{self, FileRef};
use crate::program::Program;
use crate::value::{RowId, Value};
use mcp::Servers;

/// The inputs of a call, each with its name.
pub(super) struct Args(Vec<(String, Value)>);

impl Args {
    fn take(&mut self, name: &str) -> Option<Value> {
        let at = self.0.iter().position(|(n, _)| n == name)?;
        Some(self.0.swap_remove(at).1)
    }
    fn text(&mut self, name: &str) -> String {
        self.take(name).map_or(String::new(), |v| v.show())
    }
}

/// How one call to another service ended.
enum Reply {
    Done(Value),
    /// It certainly did nothing.
    Failed(String),
    Lost(String),
}

/// The text of a value with its secrets, for something that is sent at this moment.
fn plain(v: &Value) -> String {
    match v {
        Value::Hidden(h) => h.reveal().into(),
        other => other.show(),
    }
}

/// The person with this id in a service. An id and a person are still the same thing here.
fn person(id: &str) -> Value {
    Value::Person(id.trim().into())
}

/// Names of environment variables that no command may see.
fn private(program: &Program) -> Vec<String> {
    let models = program.models.iter().filter_map(|m| m.key.clone());
    models
        .chain(program.outside.secrets.iter().cloned())
        .collect()
}

/// What the running code may reach, and what is known about what it did.
pub struct Hands {
    program: Arc<Program>,
    servers: Arc<Servers>,
    pub(crate) deadline: Instant,
    /// A result was lost, and nobody knows if it happened.
    lost: Option<String>,
    /// Something outside may have changed.
    changed: bool,
    /// The last failure was a service that could not be reached.
    unreached: bool,
    /// The code itself said that it failed.
    pub(crate) said: bool,
    /// Where in the program its code failed, in words.
    place: String,
    /// The files that the code has in its hands, until its result is saved.
    files: Vec<Attached>,
}

/// All files that one piece of code may hold.
const MOST_HELD: usize = 30_000_000;

const LATE: &str = "The action took longer than its `within`";

impl Hands {
    /// The code is over its time. What it did before then may or may not be complete.
    pub(crate) fn late(&mut self) -> String {
        if self.changed {
            self.lose(LATE);
        }
        LATE.into()
    }

    fn new(program: Arc<Program>, servers: Arc<Servers>, within: Duration) -> Hands {
        Hands {
            program,
            servers,
            deadline: Instant::now() + within,
            lost: None,
            changed: false,
            unreached: false,
            said: false,
            place: String::new(),
            files: Vec::new(),
        }
    }

    pub(crate) fn hold(&mut self, mut file: Attached) -> Result<FileRef, String> {
        // A service may have sent a secret back, and a file leaves this code as it is.
        let clean = Cleaner::new(&self.program.outside.secrets);
        file.name = clean.text(file.name);
        if file.media == "text/plain" {
            let text = String::from_utf8_lossy(&file.bytes).into_owned();
            file.bytes = clean.text(text).into_bytes();
        }
        let held: usize = self.files.iter().map(|f| f.bytes.len()).sum();
        if held + file.bytes.len() > MOST_HELD {
            return Err("This code holds more than 30 MB of files".into());
        }
        let at = file.point();
        self.files.push(file);
        Ok(at)
    }

    fn lose(&mut self, why: &str) {
        self.lost.get_or_insert_with(|| why.into());
    }

    pub(crate) fn call(&mut self, what: &str, args: Vec<(String, Value)>) -> Result<Value, String> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() && self.changed {
            self.lose(LATE);
        }
        let mut args = Args(args);
        if what == "secret" {
            return read_secret(&args.text("name")).map(|s| Value::Hidden(Hidden::new(s)));
        }
        if what == "person" {
            return Ok(person(&args.text("id")));
        }
        if what == "record" {
            let (id, data) = (args.text("id"), args.text("data"));
            let whole = args.take("text") != Some(Value::Bool(true));
            let id = RowId::from_outside(&id, whole);
            return match id {
                Some(id) => Ok(Value::Ref(data, id)),
                None => Err("The id of a record must be a whole number here".into()),
            };
        }
        let (reply, changes) = match what.split_once('.') {
            _ if left.is_zero() => (Reply::Failed(LATE.into()), false),
            Some(("http", method)) => {
                let url = args
                    .0
                    .iter()
                    .find(|(n, _)| n == "url")
                    .map(|(_, v)| v.clone());
                let mut file = None;
                let trust = &self.servers.settings.trust;
                let mut reply = http::call(method, args, left, trust, &mut file);
                if let (Some(bytes), Reply::Done(Value::Record(fields))) = (file, &mut reply)
                    && let Ok(file) = ai::arrived(&http::file_name(url.as_ref()), bytes, false)
                    && let Ok(at) = self.hold(file)
                {
                    fields.push(("file".into(), Value::File(at)));
                }
                let refused = matches!(&reply, Reply::Done(v)
                    if matches!(v.field("status"), Some(Value::Int(400..=499))));
                // The service may have done a part before it broke.
                if let Reply::Done(v) = &reply
                    && matches!(v.field("status"), Some(Value::Int(500..)))
                    && method != "get"
                {
                    self.lose("The service broke while it worked");
                }
                (reply, method != "get" && !refused)
            }
            Some(("File", _)) => (process::file(what, args), what == "File.write"),
            Some((server, tool)) => (
                self.servers.call(&self.program, server, tool, args.0, left),
                true,
            ),
            None => (process::run(args, &private(&self.program), left), true),
        };
        Ok(match reply {
            Reply::Done(v) => {
                self.changed |= changes;
                Value::variant("Done", Some(v))
            }
            Reply::Failed(why) => {
                self.unreached = true;
                Value::variant("Failed", Some(Value::Text(why)))
            }
            Reply::Lost(why) => {
                self.lose(&why);
                Value::variant("Unknown", None)
            }
        })
    }
}
