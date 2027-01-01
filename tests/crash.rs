//! Kills a real process at every point where something is saved, sent or asked, starts it
//! again until it has finished, and checks that nothing was lost and nothing done twice.
//!
//! The process is this test program itself, running only the test `child`. The chat service,
//! the AI and the clock keep their records in files of their own, because the world does not
//! forget when the process dies. Points are found by counting, so new ones are covered
//! without a change here.

mod common;

use common::{START, compile, folder};
use karta::adapters::{
    Chat, Clock, Incoming, Model, ModelRequest, ModelResult, SendRequest, SendResult, Thought,
    Usage,
};
use karta::engine::{self, Hook, Options};
use karta::store;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const FOLDER: &str = "KARTA_CRASH_FOLDER";
const POINT: &str = "KARTA_CRASH_POINT";
const FAST: &str = "KARTA_CRASH_FAST";

const PROGRAM: &str = r#"
use chat { Message, send }
keep history 30.days
model Main = claude("test-model")

agent Helper(person: Person) uses model Main {
  starts and receives Message(m) if m.from == person
  role "Be kind."
  data Seen(text: Text key, times: Int) writer Helper keep forever
  data Log(line: Text) writer Helper keep 7.days
  allow send(to, _) if to == person
  forbid send if count(send, in: 1.hour) >= 50

  case Message(m) {
    let before = match Seen.get(m.text) { Some(s) => s.times  None => 0 }
    Seen.set(m.text, before + 1)
    do aside(m.text)
  }
  on Message(m) as reply {
    let answer = think<Text>(Context(role, Log.all, m.text))?
    Log.add("answer {m.text}")
    send(person, answer)?
    Log.add("sent {m.text}")
    wait for 3.seconds
    send(person, "after {m.text}")?
    Log.add("end {m.text}")
  }
  work aside(text: Text) { send(person, "aside {text}") }
}
"#;

const SCRIPT: [(&str, &str); 4] = [
    ("ann", "one"),
    ("ann", "two"),
    ("bob", "three"),
    ("ann", "four"),
];

fn add_line(path: &Path, line: &str) {
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    f.write_all(format!("{line}\n").as_bytes()).unwrap();
}

fn lines(path: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines().map(String::from).collect()
}

/// The chat service. Every attempt is one line, `key<tab>bytes`. A key it has seen before
/// does not reach the person again. It loses its answer to the first attempt of some keys.
struct FileChat(PathBuf, Mutex<()>);

impl Chat for FileChat {
    fn receive(&self, _: &str) -> Option<Incoming> {
        None
    }
    fn send(&self, r: &SendRequest) -> SendResult {
        let _one = self.1.lock().unwrap();
        let bytes = String::from_utf8(r.bytes.clone()).unwrap();
        add_line(&self.0, &format!("{}\t{bytes}", r.key));
        let all = lines(&self.0);
        let mine = |l: &&String| l.split('\t').next() == Some(&r.key);
        let first = all.iter().filter(mine).count() == 1;
        if first && (bytes.contains("aside two") || bytes.contains("after three")) {
            SendResult::Lost
        } else {
            SendResult::Done
        }
    }
}

struct FileModel(PathBuf);

impl Model for FileModel {
    fn think(&self, r: &ModelRequest) -> Thought {
        add_line(&self.0, &r.id.to_string());
        Thought {
            result: ModelResult::Answer(format!("answer {}", r.parts.last().unwrap())),
            usage: Some(Usage {
                input: 10,
                output: 3,
            }),
        }
    }
}

struct FileClock(PathBuf);

impl Clock for FileClock {
    fn now(&self) -> i64 {
        let last = lines(&self.0).pop();
        last.map_or(START, |l| l.parse().unwrap())
    }
}

/// Not a test of its own: the process that gets killed. Does nothing in a normal run.
#[test]
fn child() {
    let Ok(dir) = std::env::var(FOLDER) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let die_at: usize = std::env::var(POINT).unwrap().parse().unwrap();
    // The lock is kept while dying, so no other thread gets past its own next point.
    let count = Mutex::new(0);
    let points = dir.join("points");
    let hook: Hook = Arc::new(move |what| {
        let mut n = count.lock().unwrap();
        *n += 1;
        add_line(&points, what);
        if *n == die_at {
            println!("\nDIE {what}");
            loop {
                std::thread::park();
            }
        }
    });
    let options = Options {
        chat: Arc::new(FileChat(dir.join("attempts"), Mutex::new(()))),
        model: Arc::new(FileModel(dir.join("asked"))),
        clock: Arc::new(FileClock(dir.join("clock"))),
        // Only a loss of power needs this, not a kill, and it is most of the time taken.
        full_sync: std::env::var_os(FAST).is_none(),
        hook: Some(hook),
    };
    let handle = engine::start(&dir.join("state.db"), compile(PROGRAM), options).unwrap();
    // A chat service delivers again what was not confirmed, and may repeat the rest.
    for (i, (from, text)) in SCRIPT.iter().enumerate() {
        let e = Incoming {
            id: format!("e{i}"),
            from: (*from).into(),
            text: (*text).into(),
        };
        handle.event(e).unwrap();
        if i == 0 {
            handle.idle().unwrap();
        }
    }
    while let Some(next) = handle.idle().unwrap().next {
        add_line(&dir.join("clock"), &next.to_string());
        handle.wake();
    }
    handle.stop().unwrap();
    println!("\nFINISHED");
}

/// Runs the child. Gives the point it was killed at, or `None` if it finished.
fn run(dir: &Path, die_at: usize) -> Option<String> {
    let mut command = Command::new(std::env::current_exe().unwrap());
    if dir.to_string_lossy().contains("twice") {
        command.env(FAST, "1");
    }
    let mut child = command
        .args(["--exact", "child", "--nocapture", "--test-threads=1"])
        .env(FOLDER, dir)
        .env(POINT, die_at.to_string())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut end = None;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        if let Some(what) = line.strip_prefix("DIE ") {
            // The process gets no chance to do anything more.
            child.kill().unwrap();
            end = Some(Some(what.to_string()));
            break;
        }
        if line == "FINISHED" {
            end = Some(None);
        }
    }
    child.wait().unwrap();
    end.expect("the child neither finished nor reached its point")
}

/// AI calls whose answer is saved.
fn answered(dir: &Path) -> BTreeSet<String> {
    let db = dir.join("state.db");
    if !db.exists() {
        return BTreeSet::new();
    }
    let conn = store::read_only(&db).unwrap();
    let mut stmt = match conn.prepare("SELECT id FROM thinks WHERE state = 'answered'") {
        Ok(s) => s,
        // It died before the first tables were made.
        Err(e) if e.to_string().contains("no such table") => return BTreeSet::new(),
        Err(e) => panic!("{e}"),
    };
    let ids = stmt.query_map([], |r| r.get::<_, i64>(0)).unwrap();
    ids.map(|i| i.unwrap().to_string()).collect()
}

fn check_the_world(dir: &Path, about: &str) {
    // The service: one key for each reply, the same bytes each time, and every reply there.
    let mut sent: HashMap<String, String> = HashMap::new();
    for line in lines(&dir.join("attempts")) {
        let (key, bytes) = line.split_once('\t').unwrap();
        let before = sent.insert(key.into(), bytes.into());
        assert!(before.is_none_or(|b| b == bytes), "{about}: other bytes");
    }
    let mut got: Vec<String> = sent.into_values().collect();
    got.sort();
    let mut want = Vec::new();
    for (to, text) in SCRIPT {
        for what in ["answer", "after", "aside"] {
            want.push(format!(r#"{{"to":"{to}","text":"{what} {text}"}}"#));
        }
    }
    want.sort();
    assert_eq!(got, want, "{about}");

    let conn = store::read_only(&dir.join("state.db")).unwrap();
    let rows = |sql: &str| -> Vec<String> {
        let mut stmt = conn.prepare(sql).unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let same = |sql: &str, want: &[&str]| assert_eq!(rows(sql), want, "{about}: {sql}");
    same("PRAGMA integrity_check", &["ok"]);
    same(
        "SELECT stage || ' ' || outcome FROM events",
        &["done delivered"; 4],
    );
    same("SELECT state FROM work", &["done"; 8]);
    same("SELECT state FROM actions", &["done"; 12]);
    same("SELECT state FROM thinks", &["answered"; 4]);
    // Saved together with the answer, so there is one for each.
    same("SELECT input || ' ' || output FROM usage", &["10 3"; 4]);
    same("SELECT text FROM reports WHERE NOT log", &[]);
    same("SELECT 'x' FROM places", &["x"; 12]);

    let mut data: BTreeMap<String, usize> = BTreeMap::new();
    for row in rows("SELECT name || ' ' || row FROM data") {
        *data.entry(row).or_default() += 1;
    }
    let mut want = BTreeMap::new();
    for (_, text) in SCRIPT {
        for what in ["answer", "sent", "end"] {
            want.insert(format!(r#"Helper.Log [{{"Text":"{what} {text}"}}]"#), 1);
        }
        want.insert(
            format!(r#"Helper.Seen [{{"Text":"{text}"}},{{"Int":1}}]"#),
            1,
        );
    }
    assert_eq!(data, want, "{about}");
}

/// Kills the process at the given points, one run after another, then lets it finish.
/// Gives the points it really died at.
fn trial(name: &str, deaths: &[usize]) -> Vec<String> {
    let dir = folder(name);
    let mut died = Vec::new();
    let mut saved = BTreeSet::new();
    let mut asked = 0;
    for die_at in deaths.iter().copied().chain([usize::MAX]) {
        let end = run(&dir, die_at);
        let about = format!("{name} {deaths:?}, died at {died:?}, then {end:?}");
        let asks = lines(&dir.join("asked"));
        for id in &asks[asked..] {
            assert!(
                !saved.contains(id),
                "{about}: asked again for a saved answer"
            );
        }
        asked = asks.len();
        saved = answered(&dir);
        match end {
            Some(what) => died.push(what),
            None => break,
        }
    }
    check_the_world(&dir, &format!("{name} {deaths:?} {died:?}"));
    std::fs::remove_dir_all(&dir).unwrap();
    died
}

/// Tries one first point after another until a run finishes before it gets there.
fn every_point(name: &str, then: impl Fn(usize) -> Vec<usize> + Sync) -> (usize, BTreeSet<String>) {
    let next = AtomicUsize::new(1);
    let seen = Mutex::new((0, BTreeSet::new()));
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::SeqCst);
                    let mut deaths = vec![n];
                    deaths.extend(then(n));
                    let died = trial(name, &deaths);
                    if died.is_empty() {
                        return;
                    }
                    let mut seen = seen.lock().unwrap();
                    seen.0 += 1;
                    seen.1.extend(died);
                }
            });
        }
    });
    seen.into_inner().unwrap()
}

#[test]
fn killed_at_every_point() {
    // First once without dying, to know which kinds of points there are.
    let dir = folder("crash-none");
    assert_eq!(run(&dir, usize::MAX), None);
    check_the_world(&dir, "no crash");
    let points = lines(&dir.join("points"));
    let all: BTreeSet<String> = points.iter().cloned().collect();

    let (n, died) = every_point("crash", |_| vec![]);
    println!("killed at {n} points of {} kinds", died.len());
    assert!(n >= points.len() - 8, "only {n} of {}", points.len());
    let missed: Vec<_> = all.difference(&died).collect();
    assert!(missed.is_empty(), "never died at {missed:?}");
    for kind in [
        "before sending",
        "after sending",
        "before asking the AI",
        "after asking the AI",
        "after saving an AI answer",
        "before saving a turn",
        "after saving a resend",
    ] {
        assert!(died.contains(kind), "no point {kind}");
    }
}

#[test]
fn killed_again_while_recovering() {
    let (n, _) = every_point("crash-twice", |n| vec![1 + n * 7 % 23, 1 + n % 5]);
    println!("killed at {n} first points, and twice more after each");
    assert!(n > 100);
}
