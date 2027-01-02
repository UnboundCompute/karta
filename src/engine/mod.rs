//! The engine: one thread that owns the database file and does everything in small steps.
//!
//! Each step is chosen by looking at what is saved. So there is no separate way to recover:
//! after a crash the same steps simply go on. Only sending and asking the AI happen on other
//! threads. They are saved before they begin, and their results come back as messages, so a
//! slow service never holds up a "stop".
//!
//! Waiting for the disk takes far longer than a step, so the steps that are ready are saved
//! together, as one group in one transaction. Nothing leaves this thread before its group is
//! saved: no send, no AI call, and no word to a caller that an event was taken. A crash
//! undoes the whole group, which is as if none of its steps had run yet.

mod aside;
mod by_hand;
mod deliver;
mod due;
mod events;
mod flow;
mod flow_end;
mod gone;
mod group;
mod handle;
mod moves;
mod order;
mod outside;
mod route;
mod send;
mod serve;
mod sort;
mod think;
mod timers;
mod told;
mod work;

pub use by_hand::{Ask, Did, by_hand, to_cancel};
pub use handle::{Door, Handle};

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::sync::{Arc, mpsc};

use rusqlite::{Connection, params};

use crate::adapters::{Attached, Chat, Clock, Happened, Model, Thought};
use crate::outside::Ran;
use crate::outside::mcp::Servers;
use crate::program::{FORMAT, OLDEST_FORMAT, Program};
use crate::records::keep::Sweep;
use crate::records::outside::{Key, Outsides};
use crate::records::shape;
use crate::settings::Settings;
use crate::store;
use crate::store::{EngineError, Fault, unjson};
use crate::work::{Change, Programs};
use gone::Piece;
use group::Group;

type Res<T> = Result<T, EngineError>;

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;

/// Waited after the time limit of a model, which should have given up by itself by then.
pub const THINK_GRACE: i64 = 5 * SECOND;
pub const HOLD_FOR: i64 = HOUR;
/// Threads that may be out at once, for sending and for AI calls separately.
const MAX_OUT: usize = 256;

/// Called before and after everything that must survive a crash, with its name. Several steps
/// can be saved together: "before saving" a step means that it has run, and "after saving" it
/// comes once its whole group is saved.
pub type Hook = Arc<dyn Fn(&str) + Send + Sync>;

pub struct Options {
    pub chat: Arc<dyn Chat>,
    pub model: Arc<dyn Model>,
    pub clock: Arc<dyn Clock>,
    /// Ask the disk itself to finish each write. Slower, and only matters if power is lost.
    pub full_sync: bool,
    pub hook: Option<Hook>,
    pub settings: Arc<Settings>,
}

/// What is left when nothing can be done right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Idle {
    /// When the next thing is due, if anything still waits for a time.
    pub next: Option<i64>,
}

type Look = Box<dyn FnOnce(&Connection) + Send>;

enum Msg {
    Event(Happened, Sender<bool>),
    /// The action, or the action that is undone with a minus, and which attempt it was.
    Sent(i64, i64, Ran, Vec<Attached>),
    Undo(i64, Sender<Result<(), String>>),
    Flow(i64, Change, Sender<Result<(), String>>),
    /// A question, and the words that answer it.
    Answer(i64, String, Sender<Result<(), String>>),
    Thought(i64, Thought),
    Report(String),
    Replace(Box<Program>, Sender<Result<(), String>>),
    Idle(Sender<Idle>),
    Look(Look),
    Wake,
    Stop,
}

const GONE: &str = "the engine has stopped";

/// Programs by hash, read from the file when first needed.
#[derive(Default)]
struct Library(RefCell<HashMap<String, Arc<Program>>>);

impl Programs for Library {
    fn get(&self, tx: &Connection, hash: &str) -> Res<Arc<Program>> {
        if let Some(p) = self.0.borrow().get(hash) {
            return Ok(p.clone());
        }
        let code: String = tx
            .prepare_cached("SELECT code FROM karta_programs WHERE hash = ?1")?
            .query_row([hash], |r| r.get(0))?;
        let program: Program = unjson(&code)?;
        if !(OLDEST_FORMAT..=FORMAT).contains(&program.format) {
            return Err(EngineError::Other(
                "this file has unfinished work from another version of karta".into(),
            ));
        }
        let program = Arc::new(program);
        self.0.borrow_mut().insert(hash.into(), program.clone());
        Ok(program)
    }
}

/// Why a program could not be installed.
enum Refused {
    Program(String),
    Engine(EngineError),
}

impl From<EngineError> for Refused {
    fn from(e: EngineError) -> Self {
        Refused::Engine(e)
    }
}

struct Engine {
    conn: Connection,
    owner: i64,
    options: Options,
    library: Library,
    newest: RefCell<(String, Arc<Program>)>,
    /// Threads that are out, with the time after which nobody waits for them.
    sends: RefCell<BTreeMap<(i64, i64), i64>>,
    thinks: RefCell<BTreeMap<i64, think::Out>>,
    back: Sender<Msg>,
    /// The work that ran last, so that all work gets its turn.
    last_work: Cell<i64>,
    /// What the newest program changes for open cases, in lines to show.
    changed: RefCell<Vec<String>>,
    group: RefCell<Group>,
    /// Messages that wait for a group that can take them.
    later: RefCell<VecDeque<Msg>>,
    servers: Arc<Servers>,
    /// Sends are waiting for events to be looked at, so no new event is saved.
    behind: Cell<bool>,
    /// Set from outside when long code must end.
    stop: Arc<AtomicBool>,
    spot: crate::work::Spot,
    /// The case that ran last of those that were moved aside.
    last_case: Cell<i64>,
    /// Where the deleting of old records has got to.
    sweep: Cell<Sweep>,
    outside: Outsides,
    /// Where the step that runs began, once it has written something.
    before: RefCell<Option<aside::Before>>,
    /// Messages whose steps wait for another database.
    held: RefCell<Vec<(Key, Msg)>>,
}

/// Opens the file, takes it over and starts the engine.
pub fn start(path: &Path, program: Program, options: Options) -> Res<Handle> {
    start_at(path, program, options, None)
}

/// The same, and saves where this program takes commands. See `command.rs`.
pub fn start_at(
    path: &Path,
    program: Program,
    options: Options,
    commands: Option<&str>,
) -> Res<Handle> {
    let (conn, owner) = store::open(path, options.full_sync, commands)?;
    let file = store::file_number(&conn)?;
    let (to, from) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let servers = Arc::new(Servers::new(options.settings.clone()));
    let outside = Outsides::new(path, file).trusting(&options.settings.trust);
    let engine = Engine {
        servers: servers.clone(),
        conn,
        owner,
        options,
        library: Library::default(),
        newest: RefCell::new((String::new(), Arc::new(program.clone()))),
        sends: RefCell::default(),
        thinks: RefCell::default(),
        back: to.clone(),
        last_work: Cell::new(0),
        changed: RefCell::default(),
        group: RefCell::default(),
        later: RefCell::default(),
        behind: Cell::new(false),
        stop: stop.clone(),
        spot: crate::work::Spot::default(),
        last_case: Cell::new(0),
        sweep: Cell::default(),
        outside: outside.waking(Arc::new({
            let back = to.clone();
            move || {
                let _ = back.send(Msg::Wake);
            }
        })),
        before: RefCell::default(),
        held: RefCell::default(),
    };
    engine.install(program)?.map_err(EngineError::Other)?;
    engine.recover()?;
    // Taking back needs the earlier changes to be there.
    engine.step_outside()?;
    engine.cancel_waiting()?;
    engine.save()?;
    let changed = engine.changed.take();
    let thread = std::thread::Builder::new()
        .name("karta engine".into())
        // Conditions inside conditions use the stack, up to a limit set by the parser.
        .stack_size(16 << 20)
        .spawn(move || engine.serve(&from))
        .map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(Handle {
        to,
        stop,
        thread: Some(thread),
        servers,
        changed,
    })
}

impl Engine {
    fn now(&self) -> i64 {
        self.options.clock.now()
    }

    fn hook(&self, what: &str) {
        if let Some(h) = &self.options.hook {
            h(what);
        }
    }

    fn newest(&self) -> Arc<Program> {
        self.newest.borrow().1.clone()
    }

    /// Makes a program the newest one, and gives the saved records its form. Refused if that
    /// would lose something.
    ///
    /// Saved by itself, because it must be saved before any step can use it.
    fn install(&self, program: Program) -> Res<Result<(), String>> {
        self.save()?;
        let hash = program.hash();
        let done = self.write_only("the program", |desk| -> Result<(), Refused> {
            let tx = desk.tx;
            let lost = match shape::prepare(tx, &program, desk.now) {
                Ok(lost) => lost,
                Err(Fault::Error(why)) => return Err(Refused::Program(why)),
                Err(Fault::Engine(e)) => return Err(Refused::Engine(e)),
            };
            if !lost.is_empty() {
                return Err(Refused::Program(shape::refusal(&lost)));
            }
            match self.outside.check(&program) {
                Ok(reports) => {
                    for text in reports {
                        store::write_report(tx, desk.now, "", false, &text)
                            .map_err(EngineError::from)?;
                    }
                }
                Err(Fault::Error(why)) => return Err(Refused::Program(why)),
                Err(Fault::Engine(e)) => return Err(Refused::Engine(e)),
            }
            tx.execute(
                "INSERT OR IGNORE INTO karta_programs VALUES (?1, ?2)",
                params![hash, program.to_json()],
            )
            .map_err(EngineError::from)?;
            desk.make_hidden(&program)?;
            desk.plan(&program)?;
            Ok(())
        });
        match done {
            Ok(()) => {}
            Err(Refused::Program(why)) => {
                self.save()?;
                return Ok(Err(why));
            }
            Err(Refused::Engine(e)) => return Err(e),
        }
        self.save()?;
        self.sweep.set(Sweep::default());
        let program = Arc::new(program);
        self.library
            .0
            .borrow_mut()
            .insert(hash.clone(), program.clone());
        self.servers.open(&program);
        *self.newest.borrow_mut() = (hash.clone(), program.clone());
        *self.changed.borrow_mut() = self.refit_flows()?;
        self.write_only("what holds now", |desk| desk.watch_all(&program, &hash))?;
        Ok(Ok(()))
    }

    /// Anything that was being sent when the last owner stopped has an unknown result.
    fn recover(&self) -> Res<()> {
        let ids: Vec<i64> = self
            .conn
            .prepare("SELECT id FROM karta_actions WHERE state = 'sending' ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in ids {
            let done = self.write("the recovery", |desk| {
                self.lose(desk, id, desk.now, "karta stopped while it was running")
            });
            self.or_end(done, Piece::Action(id))?;
        }
        self.write("the recovery", |desk| {
            store::keep_zone(desk.tx, &desk.settings.time_zone)?;
            desk.tx.execute(
                "UPDATE karta_asks SET look = 1 WHERE to_agent IS NOT NULL",
                [],
            )?;
            desk.tx.execute(
                "UPDATE karta_action_code SET undo = 'recovering', undo_next = ?1
                 WHERE undo IN ('sending','recovering')",
                [desk.now],
            )?;
            // Attempts to send again that were out are lost too, and are due at once.
            desk.tx.execute(
                "UPDATE karta_actions SET next = MIN(next, ?1) WHERE state = 'recovering'",
                [desk.now],
            )?;
            Ok(())
        })
    }

    /// Runs something on its own thread. If there is no thread to be had, `failed` is the
    /// result.
    fn launch(&self, failed: Msg, f: impl FnOnce() + Send + 'static) {
        if std::thread::Builder::new().spawn(f).is_err() {
            let _ = self.back.send(failed);
        }
    }
}
