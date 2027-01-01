//! A bench for running programs with a fake chat, AI and clock.
#![allow(dead_code)]

pub mod fakes;
pub mod server;

use fakes::{FakeChat, FakeClock, FakeModel};
use karta::adapters::Incoming;
use karta::check;
use karta::diag::Source;
use karta::engine::{self, Handle, Hook, Idle, Options};
use karta::program::Program;
use karta::settings::Settings;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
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
    let known = settings(STAFF);
    check::compile_with(&source, folder, &known).map_err(|e| source.render_all(&e))
}

pub fn compile(text: &str) -> Program {
    try_compile(text, Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"))
}

/// What the tests have next to their program.
const STAFF: &str = "groups: { Staff: [bo] }\n";

pub fn settings(yaml: &str) -> Arc<Settings> {
    Arc::new(karta::settings::read(yaml).unwrap_or_else(|e| panic!("{e:?}")))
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
    pub hook: Option<Hook>,
    pub settings: Arc<Settings>,
    handle: Option<Handle>,
    count: AtomicUsize,
}

impl Bench {
    pub fn new(name: &str, text: &str) -> Bench {
        Bench::with(name, text, None)
    }
    /// With the text of a config.yaml.
    pub fn config(name: &str, text: &str, yaml: &str) -> Bench {
        Bench::start(name, text, None, settings(yaml))
    }
    pub fn with(name: &str, text: &str, hook: Option<Hook>) -> Bench {
        Bench::start(name, text, hook, settings(STAFF))
    }
    fn start(name: &str, text: &str, hook: Option<Hook>, settings: Arc<Settings>) -> Bench {
        let mut b = Bench {
            chat: Arc::default(),
            model: Arc::default(),
            clock: Arc::new(FakeClock::new(START)),
            db: folder(name).join("state.db"),
            hook,
            settings,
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
            hook: self.hook.clone(),
            settings: self.settings.clone(),
        }
    }
    pub fn handle(&self) -> &Handle {
        self.handle.as_ref().unwrap()
    }
    pub fn restart(&mut self, text: &str) {
        self.handle.take().unwrap().stop().unwrap();
        self.handle = Some(self.open(text));
    }
    /// Starts again after the old engine is gone.
    pub fn restart_after_a_crash(&mut self, text: &str) {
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
        self.rows("SELECT text FROM karta_reports WHERE NOT log ORDER BY id")
    }
    pub fn logs(&self) -> Vec<String> {
        self.rows("SELECT text FROM karta_reports WHERE log ORDER BY id")
    }
}

/// Where a process is told to die: `12` is the twelfth point, and `2 before sending` the
/// second one with that name.
pub fn point(text: &str) -> (usize, Option<String>) {
    let (n, kind) = match text.split_once(' ') {
        Some((n, kind)) => (n, Some(kind.to_string())),
        None => (text, None),
    };
    (n.parse().unwrap(), kind)
}
pub const NEVER: &str = "1000000000";

/// Stops the engine or the chat at a point, and remembers all points.
#[derive(Default)]
pub struct Hold {
    state: Mutex<HoldState>,
    moved: Condvar,
}

#[derive(Default)]
struct HoldState {
    at: Option<&'static str>,
    held: bool,
    points: Vec<String>,
}

impl Hold {
    pub fn hook(self: &Arc<Self>) -> Hook {
        let me = self.clone();
        Arc::new(move |what| {
            let mut s = me.state.lock().unwrap();
            s.points.push(what.into());
            if s.at == Some(what) {
                s.at = None;
                s.held = true;
                me.moved.notify_all();
                while s.held {
                    s = me.moved.wait(s).unwrap();
                }
            }
        })
    }
    /// Stops whoever comes to this point next.
    pub fn at(&self, what: &'static str) {
        self.state.lock().unwrap().at = Some(what);
    }
    pub fn wait(&self) {
        until("held", || self.state.lock().unwrap().held);
    }
    pub fn go(&self) {
        self.state.lock().unwrap().held = false;
        self.moved.notify_all();
    }
    /// The steps of each group that was saved, or is open, in their order.
    pub fn groups(&self) -> Vec<Vec<String>> {
        let mut groups = vec![vec![]];
        for p in &self.state.lock().unwrap().points {
            if p.starts_with("before saving a group") {
                groups.push(vec![]);
            } else if let Some(step) = p.strip_prefix("before saving ") {
                groups.last_mut().unwrap().push(step.into());
            }
        }
        groups
    }
}

/// How often a step is in a group.
pub fn times(group: &[String], step: &str) -> usize {
    group.iter().filter(|s| *s == step).count()
}

/// What is ready at the same time is nearly always saved together, but a busy machine can cut
/// a group short. So this tries again until `f` says that it saw the group it is about. What
/// must always be true is checked each time.
pub fn until_grouped(f: impl Fn() -> bool) {
    assert!((0..20).any(|_| f()), "never in one group");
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
