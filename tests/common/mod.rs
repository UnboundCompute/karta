//! A bench for running programs with a fake chat, AI and clock.
#![allow(dead_code)]

pub mod fakes;
pub mod server;

use fakes::{FakeChat, FakeClock, FakeModel};
use karta::adapters::Incoming;
use karta::check;
use karta::diag::Source;
use karta::engine::{self, Handle, Idle, Options};
use karta::program::Program;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub const START: i64 = 1_800_000_000_000;
pub const SECOND: i64 = 1000;
pub const HOUR: i64 = 3600 * SECOND;

/// A new empty folder below `target/tmp`.
pub fn folder(name: &str) -> PathBuf {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/tmp/tests")
        .join(format!("{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn try_compile(text: &str, folder: &Path) -> Result<Program, String> {
    let source = Source {
        name: "test.kr".into(),
        text: text.into(),
    };
    check::compile(&source, folder).map_err(|e| source.render_all(&e))
}

pub fn compile(text: &str) -> Program {
    try_compile(text, Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"))
}

/// An agent for each person, with the given lines inside.
pub fn agent(lines: &str) -> String {
    format!(
        "use chat {{ Message, send }}  model Main = claude(\"test-model\")
keep history 30.days
agent Helper(person: Person) uses model Main {{
  starts and receives Message(m) if m.from == person
  role \"Be kind.\"
{lines}
}}
"
    )
}

pub struct Bench {
    pub chat: Arc<FakeChat>,
    pub model: Arc<FakeModel>,
    pub clock: Arc<FakeClock>,
    pub db: PathBuf,
    handle: Option<Handle>,
    count: AtomicUsize,
}

impl Bench {
    pub fn new(name: &str, text: &str) -> Bench {
        let mut b = Bench {
            chat: Arc::default(),
            model: Arc::default(),
            clock: Arc::new(FakeClock::new(START)),
            db: folder(name).join("state.db"),
            handle: None,
            count: AtomicUsize::new(0),
        };
        b.handle = Some(b.open(text));
        b
    }
    /// Another engine on the same file, which takes the file over.
    pub fn open(&self, text: &str) -> Handle {
        engine::start(&self.db, compile(text), self.options()).unwrap()
    }
    pub fn options(&self) -> Options {
        Options {
            chat: self.chat.clone(),
            model: self.model.clone(),
            clock: self.clock.clone(),
            full_sync: false,
            hook: None,
        }
    }
    pub fn handle(&self) -> &Handle {
        self.handle.as_ref().unwrap()
    }
    pub fn restart(&mut self, text: &str) {
        self.handle.take().unwrap().stop().unwrap();
        self.handle = Some(self.open(text));
    }
    pub fn take(&mut self) -> Handle {
        self.handle.take().unwrap()
    }
    pub fn say_as(&self, person: &str, text: &str) {
        let n = self.count.fetch_add(1, Ordering::SeqCst);
        let e = Incoming {
            id: format!("e{n}"),
            from: person.into(),
            text: text.into(),
        };
        assert!(self.handle().event(e).unwrap());
    }
    pub fn say(&self, text: &str) {
        self.say_as("ann", text);
    }
    pub fn idle(&self) -> Idle {
        self.handle().idle().unwrap()
    }
    /// Says something and waits until all is quiet.
    pub fn tell(&self, text: &str) {
        self.say(text);
        self.idle();
    }
    pub fn advance(&self, ms: i64) {
        self.clock.advance(ms);
        self.handle().wake();
    }
    pub fn texts(&self) -> Vec<String> {
        self.chat.texts()
    }
    /// One text from each row.
    pub fn rows(&self, sql: &'static str) -> Vec<String> {
        self.handle()
            .look(move |c| {
                let mut stmt = c.prepare(sql).unwrap();
                let rows = stmt.query_map([], |r| {
                    let v: rusqlite::types::Value = r.get(0)?;
                    Ok(match v {
                        rusqlite::types::Value::Text(t) => t,
                        rusqlite::types::Value::Integer(n) => n.to_string(),
                        other => format!("{other:?}"),
                    })
                });
                rows.unwrap().map(Result::unwrap).collect()
            })
            .unwrap()
    }
    pub fn reports(&self) -> Vec<String> {
        self.rows("SELECT text FROM reports WHERE NOT log ORDER BY id")
    }
    pub fn logs(&self) -> Vec<String> {
        self.rows("SELECT text FROM reports WHERE log ORDER BY id")
    }
}

/// Waits for something that happens on another thread.
pub fn until(what: &str, f: impl Fn() -> bool) {
    let since = Instant::now();
    while !f() {
        assert!(
            since.elapsed() < Duration::from_secs(20),
            "never happened: {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}
