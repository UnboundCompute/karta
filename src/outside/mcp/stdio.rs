//! An MCP server that karta starts itself. Each message is one line.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use super::super::http::Gone;
use super::super::process::{kill, shell};
use super::lock;
use super::rpc::{self, Era, Said};

/// An older server may not answer a question that it does not know.
const PROBE: Duration = Duration::from_secs(5);
const MAX_LINE: u64 = 16 << 20;
const KEPT_ERRORS: usize = 400;

/// The requests that wait for an answer. `None` once the server has ended.
type Waiting = Arc<Mutex<Option<BTreeMap<i64, Sender<Said>>>>>;

pub(super) struct Process {
    child: Mutex<Child>,
    /// Lines to write. A thread writes them, so a server that does not read holds up nobody.
    lines: Sender<String>,
    waiting: Waiting,
    /// The end of what it wrote to its error output.
    errors: Arc<Mutex<String>>,
    next: AtomicI64,
    era: Era,
}

impl Drop for Process {
    fn drop(&mut self) {
        kill(&mut lock(&self.child));
    }
}

impl Process {
    pub(super) fn open(
        command: &str,
        hide: &[String],
        env: &[(String, String)],
        end: Instant,
    ) -> Result<Process, String> {
        let left = || end.saturating_duration_since(Instant::now());
        let why = |g: Gone| match g {
            Gone::Never(why) | Gone::Lost(why) => why,
        };
        let mut p = Process::start(command, hide, env)?;
        let modern = match p.ask("server/discover", json!({}), PROBE) {
            Ok(said) => said.is_modern()?,
            Err(_) => false,
        };
        if modern {
            return Ok(p);
        }
        if !p.is_open() {
            // Some older servers end when the first message is not `initialize`.
            p = Process::start(command, hide, env)?;
        }
        p.era = Era::Legacy(String::new());
        let said = p
            .ask("initialize", rpc::initialize(), left())
            .map_err(why)?;
        p.era = rpc::settled(said)?;
        p.write(&rpc::notification("notifications/initialized", json!({})));
        Ok(p)
    }

    fn start(command: &str, hide: &[String], env: &[(String, String)]) -> Result<Process, String> {
        let mut child = shell(command, hide)
            .envs(env.iter().map(|(n, v)| (n, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("The command could not be started: {e}"))?;
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("The command has no input or output".into());
        };
        let (lines, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in rx {
                if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
        });
        let waiting: Waiting = Arc::new(Mutex::new(Some(BTreeMap::new())));
        let errors = Arc::new(Mutex::new(String::new()));
        let (w, back, keep) = (waiting.clone(), lines.clone(), errors.clone());
        std::thread::spawn(move || {
            let mut from = BufReader::new(stderr);
            let mut line = Vec::new();
            while matches!(from.by_ref().take(4096).read_until(b'\n', &mut line), Ok(n) if n > 0) {
                let mut all = lock(&keep);
                all.push_str(&String::from_utf8_lossy(&line));
                let cut = all.len().saturating_sub(KEPT_ERRORS);
                let cut = (cut..=all.len()).find(|i| all.is_char_boundary(*i));
                all.drain(..cut.unwrap_or(0));
                line.clear();
            }
        });
        std::thread::spawn(move || {
            listen(stdout, &w, &back);
            // Dropping the senders tells everybody who waits that there is no answer.
            *lock(&w) = None;
        });
        Ok(Process {
            child: Mutex::new(child),
            lines,
            waiting,
            errors,
            next: AtomicI64::new(1),
            era: Era::Modern,
        })
    }

    pub(super) fn is_open(&self) -> bool {
        lock(&self.waiting).is_some()
    }

    fn write(&self, message: &Json) -> bool {
        self.lines.send(format!("{message}\n")).is_ok()
    }

    fn ended(&self) -> String {
        // Its last words may still be on their way.
        std::thread::sleep(Duration::from_millis(50));
        let errors = lock(&self.errors);
        match errors.trim() {
            "" => "the server has ended".into(),
            text => format!("the server has ended: {text}"),
        }
    }

    pub(super) fn ask(&self, method: &str, params: Json, left: Duration) -> Result<Said, Gone> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        let known = match lock(&self.waiting).as_mut() {
            Some(all) => all.insert(id, tx).is_none(),
            None => false,
        };
        if !known || !self.write(&rpc::request(&self.era, id, method, params)) {
            return Err(Gone::Never(self.ended()));
        }
        match rx.recv_timeout(left) {
            Ok(said) => Ok(said),
            Err(RecvTimeoutError::Timeout) => {
                if let Some(all) = lock(&self.waiting).as_mut() {
                    all.remove(&id);
                }
                self.write(&rpc::notification(
                    "notifications/cancelled",
                    json!({ "requestId": id, "reason": "It took too long" }),
                ));
                Err(Gone::Lost("the server took too long".into()))
            }
            Err(RecvTimeoutError::Disconnected) => Err(Gone::Lost(self.ended())),
        }
    }
}

/// Reads lines until the server ends, and gives each answer to the one who waits for it.
fn listen(stdout: impl Read, waiting: &Waiting, back: &Sender<String>) {
    let mut from = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        match from.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(n) if n > 0 && line.ends_with(b"\n") => {}
            _ => return,
        }
        // Some servers print other things too.
        let Ok(mut message) = serde_json::from_slice::<Json>(&line) else {
            continue;
        };
        if let Some(answer) = rpc::answer(&message) {
            let _ = back.send(format!("{answer}\n"));
            continue;
        }
        let id = message.get("id").and_then(Json::as_i64);
        let to = id.and_then(|id| lock(waiting).as_mut()?.remove(&id));
        if let (Some(to), Some(said)) = (to, Said::read(&mut message)) {
            let _ = to.send(said);
        }
    }
}
