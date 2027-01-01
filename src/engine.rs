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

use crate::adapters::{
    Chat, Clock, Incoming, Model, ModelRequest, ModelResult, SendRequest, SendResult, Thought,
};
use crate::ast::{Policy, RouteKind};
use crate::gate;
use crate::program::{AgentDef, FIRST_SLOT, Program};
use crate::store::{self, EngineError, Fault, json, next_turn, unjson, write_report};
use crate::turn::{End, Frame, Question, Turn, Who, WorkRef};
use crate::value::Value;
use crate::work::{Desk, Programs};
use rusqlite::{Connection, OptionalExtension, params};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

type Res<T> = Result<T, EngineError>;

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;

/// `send` of the built-in chat is `within 10.seconds, keyed 24.hours`.
pub const SEND_WITHIN: i64 = 10 * SECOND;
/// A little less than the 24 hours of the key, so that a late attempt still arrives in time.
pub const RESEND_FOR: i64 = 24 * HOUR - 10 * MINUTE;
/// Waited after the time limit of a model, which should have given up by itself by then.
pub const THINK_GRACE: i64 = 5 * SECOND;
pub const HOLD_FOR: i64 = HOUR;
/// Threads that may be out at once, for sending and for AI calls separately.
const MAX_OUT: usize = 256;
/// Each part of a group ends after this many steps or this much time, whichever is first. So
/// no part can keep the others waiting, and a caller is not kept waiting for long.
const STEPS: usize = 256;
const PART: Duration = Duration::from_millis(20);
/// Tighter for sends, because the first of them was checked before all the others and the
/// save. In that time a new "stop" cannot hold it back any more.
const SENDS: usize = 32;
const SENDS_PART: Duration = Duration::from_millis(5);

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
}

/// What is left when nothing can be done right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Idle {
    /// When the next thing is due, if anything still waits for a time.
    pub next: Option<i64>,
}

type Look = Box<dyn FnOnce(&Connection) + Send>;

enum Msg {
    Event(Incoming, Sender<bool>),
    Sent(i64, i64, SendResult),
    Thought(i64, Thought),
    Replace(Box<Program>, Sender<Result<(), String>>),
    Idle(Sender<Idle>),
    Look(Look),
    Wake,
    Stop,
}

/// Talks to a running engine. Dropping it stops the engine.
pub struct Handle {
    to: Sender<Msg>,
    thread: Option<JoinHandle<Res<()>>>,
}

const GONE: &str = "the engine has stopped";

impl Handle {
    fn ask<T>(&self, make: impl FnOnce(Sender<T>) -> Msg) -> Res<T> {
        let (tx, rx) = mpsc::channel();
        let gone = |_| EngineError::Other(GONE.into());
        self.to.send(make(tx)).map_err(|_| gone(()))?;
        rx.recv().map_err(|_| gone(()))
    }
    /// Saves an event and returns once it is saved. False means that it was saved before.
    pub fn event(&self, e: Incoming) -> Res<bool> {
        self.ask(|tx| Msg::Event(e, tx))
    }
    /// The same for several, in their order. They can be saved together, so this is faster
    /// than one call for each.
    pub fn events(&self, all: Vec<Incoming>) -> Res<Vec<bool>> {
        let gone = || EngineError::Other(GONE.into());
        let mut answers = Vec::new();
        for e in all {
            let (tx, rx) = mpsc::channel();
            self.to.send(Msg::Event(e, tx)).map_err(|_| gone())?;
            answers.push(rx);
        }
        let answers = answers.into_iter().map(|rx| rx.recv().map_err(|_| gone()));
        answers.collect()
    }
    /// Waits until only time can bring new work.
    pub fn idle(&self) -> Res<Idle> {
        self.ask(Msg::Idle)
    }
    /// Puts a new version of the program in place. Its rules apply at once to every action.
    /// The `Model` given at the start stays, so a program with other models needs a new start.
    pub fn replace(&self, program: Program) -> Res<Result<(), String>> {
        self.ask(|tx| Msg::Replace(Box::new(program), tx))
    }
    /// Reads the database between two steps.
    pub fn look<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> T + Send + 'static,
    ) -> Res<T> {
        self.ask(|tx| {
            Msg::Look(Box::new(move |c| {
                let _ = tx.send(f(c));
            }))
        })
    }
    /// Looks at the clock again. Needed when the clock has jumped.
    pub fn wake(&self) {
        let _ = self.to.send(Msg::Wake);
    }
    /// False once the engine has ended by itself. `stop` then gives the reason.
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
    /// Stops the engine and gives the error that ended it, if there was one.
    pub fn stop(mut self) -> Res<()> {
        self.end()
    }
    fn end(&mut self) -> Res<()> {
        let _ = self.to.send(Msg::Stop);
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err(EngineError::Other("the engine broke".into())),
            None => Ok(()),
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

/// Programs by hash, read from the file when first needed.
#[derive(Default)]
struct Library(RefCell<HashMap<String, Arc<Program>>>);

impl Programs for Library {
    fn get(&self, tx: &Connection, hash: &str) -> Res<Arc<Program>> {
        if let Some(p) = self.0.borrow().get(hash) {
            return Ok(p.clone());
        }
        let code: String = tx
            .prepare_cached("SELECT code FROM programs WHERE hash = ?1")?
            .query_row([hash], |r| r.get(0))?;
        let program: Program = unjson(&code)?;
        if program.format != crate::program::FORMAT {
            return Err(EngineError::Other(
                "this file has unfinished work from another version of karta".into(),
            ));
        }
        let program = Arc::new(program);
        self.0.borrow_mut().insert(hash.into(), program.clone());
        Ok(program)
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
    thinks: RefCell<BTreeMap<i64, i64>>,
    back: Sender<Msg>,
    /// The work that ran last, so that all work gets its turn.
    last_work: Cell<i64>,
    group: RefCell<Group>,
    /// Messages that wait for a group that can take them.
    later: RefCell<VecDeque<Msg>>,
    /// Sends are waiting for events to be looked at, so no new event is saved.
    behind: Cell<bool>,
}

/// What belongs to the transaction that is open now.
#[derive(Default)]
struct Group {
    open: bool,
    /// The names of its steps.
    steps: Vec<String>,
    /// What may only happen once it is saved.
    after: Vec<After>,
}

enum After {
    Tell(Sender<bool>, bool),
    Send(i64, i64, SendRequest),
}

/// Runs a step again and again, as long as it finds something to do and the limits allow.
/// Says if it did anything.
fn repeat(steps: usize, time: Duration, mut step: impl FnMut() -> Res<bool>) -> Res<bool> {
    let end = Instant::now() + time;
    for n in 0..steps {
        if (n > 0 && Instant::now() >= end) || !step()? {
            return Ok(n > 0);
        }
    }
    Ok(true)
}

/// Opens the file, takes it over and starts the engine.
pub fn start(path: &Path, program: Program, options: Options) -> Res<Handle> {
    let (conn, owner) = store::open(path, options.full_sync)?;
    let (to, from) = mpsc::channel();
    let engine = Engine {
        conn,
        owner,
        options,
        library: Library::default(),
        newest: RefCell::new((String::new(), Arc::new(program.clone()))),
        sends: RefCell::default(),
        thinks: RefCell::default(),
        back: to.clone(),
        last_work: Cell::new(0),
        group: RefCell::default(),
        later: RefCell::default(),
        behind: Cell::new(false),
    };
    engine.install(program)?.map_err(EngineError::Other)?;
    engine.recover()?;
    engine.save()?;
    let thread = std::thread::Builder::new()
        .name("karta engine".into())
        // Conditions inside conditions use the stack, up to a limit set by the parser.
        .stack_size(16 << 20)
        .spawn(move || engine.serve(&from))
        .map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(Handle {
        to,
        thread: Some(thread),
    })
}

struct Event {
    seq: i64,
    id: String,
    kind: String,
    sender: String,
    payload: Value,
    stage: String,
    agent: Option<i64>,
    program: Option<String>,
    step: usize,
    tries: i64,
    handled: bool,
    failed: bool,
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

    /// Runs one step inside the group that is open, or opens one. An error undoes this step
    /// and no other. The step is saved with its group, by `save`.
    fn write<T, E: From<EngineError>>(
        &self,
        what: &str,
        f: impl FnOnce(&Desk) -> Result<T, E>,
    ) -> Result<T, E> {
        let sql = |sql: &str| -> Res<()> {
            self.conn.prepare_cached(sql)?.execute([])?;
            Ok(())
        };
        if !self.group.borrow().open {
            // The file stays locked until the group is saved, so nobody can take it over in
            // the middle.
            store::begin(&self.conn, self.owner)?;
            self.group.borrow_mut().open = true;
        }
        sql("SAVEPOINT step")?;
        let result = f(&Desk {
            tx: &self.conn,
            programs: &self.library,
            now: self.now(),
        });
        if result.is_err() {
            // After some errors, such as a full disk, SQLite has undone the whole group
            // already. Those always end the engine, and the first error says why.
            if !self.conn.is_autocommit() {
                sql("ROLLBACK TO step")?;
                sql("RELEASE step")?;
            }
            return result;
        }
        sql("RELEASE step")?;
        self.hook(&format!("before saving {what}"));
        if self.options.hook.is_some() {
            self.group.borrow_mut().steps.push(what.into());
        }
        result
    }

    /// Saves the group that is open, and only then lets out what its steps asked for. If it
    /// cannot be saved, the engine ends and none of that happens.
    fn save(&self) -> Res<()> {
        if !self.group.borrow().open {
            return Ok(());
        }
        self.hook("before saving a group");
        self.conn.prepare_cached("COMMIT")?.execute([])?;
        let group = self.group.take();
        self.hook("after saving a group");
        for what in group.steps {
            self.hook(&format!("after saving {what}"));
        }
        for after in group.after {
            match after {
                After::Send(id, attempt, request) => self.start_send(id, attempt, request),
                After::Tell(to, new) => {
                    let _ = to.send(new);
                }
            }
        }
        Ok(())
    }

    fn after(&self, what: After) {
        self.group.borrow_mut().after.push(what);
    }

    fn newest(&self) -> Arc<Program> {
        self.newest.borrow().1.clone()
    }

    /// Makes a program the newest one. Refused if saved data has another shape.
    ///
    /// Saved by itself, because it must be saved before any step can use it.
    fn install(&self, program: Program) -> Res<Result<(), String>> {
        self.save()?;
        let hash = program.hash();
        let refused = self.write("the program", |desk| -> Res<Option<String>> {
            let tx = desk.tx;
            for def in &program.data {
                let new = json(def);
                let old: Option<String> = tx
                    .query_row("SELECT def FROM shapes WHERE name = ?1", [&def.name], |r| {
                        r.get(0)
                    })
                    .optional()?;
                let used = || -> Res<bool> {
                    Ok(tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM data WHERE name = ?1)
                             OR EXISTS (SELECT 1 FROM work WHERE state IN ('queued','ready',
                                'thinking','acting','recovering','waiting','woken'))
                             OR EXISTS (SELECT 1 FROM events WHERE stage <> 'done')",
                        [&def.name],
                        |r| r.get(0),
                    )?)
                };
                if old.as_ref().is_some_and(|o| *o != new) && used()? {
                    return Ok(Some(format!(
                        "The data `{}` has changed, but there are saved records or unfinished work that use the old form. Changing saved data is not supported yet",
                        def.name
                    )));
                }
                tx.execute(
                    "INSERT OR REPLACE INTO shapes VALUES (?1, ?2)",
                    params![def.name, new],
                )?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO programs VALUES (?1, ?2)",
                params![hash, program.to_json()],
            )?;
            Ok(None)
        })?;
        self.save()?;
        if let Some(why) = refused {
            return Ok(Err(why));
        }
        let program = Arc::new(program);
        self.library
            .0
            .borrow_mut()
            .insert(hash.clone(), program.clone());
        *self.newest.borrow_mut() = (hash, program);
        Ok(Ok(()))
    }

    /// Anything that was being sent when the last owner stopped has an unknown result.
    fn recover(&self) -> Res<()> {
        self.write("the recovery", |desk| {
            let ids: Vec<i64> = desk
                .tx
                .prepare("SELECT id FROM actions WHERE state = 'sending' ORDER BY id")?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for id in ids {
                desk.lose_action(id, desk.now)?;
            }
            // Attempts to send again that were out are lost too, and are due at once.
            desk.tx.execute(
                "UPDATE actions SET next = MIN(next, ?1) WHERE state = 'recovering'",
                [desk.now],
            )?;
            Ok(())
        })
    }

    fn serve(&self, from: &Receiver<Msg>) -> Res<()> {
        let mut waiting: Vec<Sender<Idle>> = Vec::new();
        loop {
            let Some(busy) = self.fill(from, &mut waiting)? else {
                return self.save();
            };
            self.save()?;
            self.start_thinks()?;
            if busy || self.has_event()? || !self.later.borrow().is_empty() {
                continue;
            }
            let next = self.next_time()?;
            if !waiting.is_empty() && !self.is_out()? {
                for w in waiting.drain(..) {
                    let _ = w.send(Idle { next });
                }
            }
            let out = || {
                let sends = self.sends.borrow().values().min().copied();
                let thinks = self.thinks.borrow().values().min().copied();
                sends.into_iter().chain(thinks).min()
            };
            let next = next.into_iter().chain(out()).min();
            // At most a minute, because the clock of the machine may be set.
            let sleep = next.map_or(MINUTE, |t| (t - self.now()).clamp(1, MINUTE));
            match from.recv_timeout(Duration::from_millis(sleep.unsigned_abs())) {
                Ok(msg) => self.later.borrow_mut().push_back(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    /// Runs the steps that are ready, as one group. Says if there may be more to do, or
    /// `None` if the engine should stop.
    ///
    /// The order matters. A send is checked against what is saved, so sends come last, and
    /// right after one more look at what has arrived. Nothing can be saved between the check
    /// of a send and the save of its group.
    fn fill(&self, from: &Receiver<Msg>, waiting: &mut Vec<Sender<Idle>>) -> Res<Option<bool>> {
        let events = || repeat(STEPS, PART, || self.step_event());
        let Some(mut busy) = self.take_in(from, waiting)? else {
            return Ok(None);
        };
        busy |= events()?;
        // Each of these is tried, so that none can keep the others from running.
        busy |= repeat(STEPS, PART, || self.step_timers())?;
        busy |= repeat(STEPS, PART, || self.step_work())?;
        let Some(more) = self.take_in(from, waiting)? else {
            return Ok(None);
        };
        busy |= more | events()?;
        // A "stop" that is saved must win over a send that has not started, so no send starts
        // while there is an event that nobody has looked at. No new one is saved until the
        // sends had their turn, so a flood of events cannot hold them back for ever.
        self.behind.set(self.has_event()?);
        if !self.behind.get() {
            busy |= repeat(SENDS, SENDS_PART, || self.step_send())?;
            busy |= repeat(SENDS, SENDS_PART, || self.step_resend())?;
        }
        Ok(Some(busy))
    }

    /// Takes in what has arrived, in its order. Says if there was anything, or `None` if the
    /// engine should stop.
    fn take_in(&self, from: &Receiver<Msg>, waiting: &mut Vec<Sender<Idle>>) -> Res<Option<bool>> {
        let mut kept = VecDeque::new();
        let mut go_on = true;
        let any = repeat(STEPS, PART, || {
            let msg = self.later.borrow_mut().pop_front();
            let Some(msg) = msg.or_else(|| from.try_recv().ok()) else {
                return Ok(false);
            };
            if self.behind.get() && matches!(msg, Msg::Event(..)) {
                kept.push_back(msg);
            } else {
                go_on = self.receive(msg, waiting)?;
            }
            Ok(go_on)
        })?;
        // These came before whatever is still there.
        let mut later = self.later.borrow_mut();
        kept.append(&mut later);
        *later = kept;
        Ok(go_on.then_some(any))
    }

    fn receive(&self, msg: Msg, waiting: &mut Vec<Sender<Idle>>) -> Res<bool> {
        match msg {
            Msg::Stop => return Ok(false),
            Msg::Wake => {}
            Msg::Look(f) => {
                // Only what is saved may be seen.
                self.save()?;
                f(&self.conn);
            }
            Msg::Idle(tx) => waiting.push(tx),
            Msg::Event(e, tx) => {
                let new = self.save_event(&e)?;
                self.after(After::Tell(tx, new));
            }
            Msg::Replace(program, tx) => {
                let result = self.install(*program)?;
                let _ = tx.send(result);
            }
            Msg::Sent(id, attempt, result) => {
                self.sends.borrow_mut().remove(&(id, attempt));
                self.finish_send(id, attempt, result)?;
            }
            Msg::Thought(id, thought) => {
                self.thinks.borrow_mut().remove(&id);
                self.finish_think(id, &thought)?;
            }
        }
        Ok(true)
    }

    // Events

    fn save_event(&self, e: &Incoming) -> Res<bool> {
        let payload = json(&Value::Record(vec![
            ("id".into(), Value::Id(e.id.clone())),
            ("from".into(), Value::Person(e.from.clone())),
            ("text".into(), Value::Text(e.text.clone())),
        ]));
        self.write("an event", |desk| {
            let n = desk
                .tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO events (id, kind, sender, payload, at, stage)
                     VALUES (?1, 'Message', ?2, ?3, ?4, 'new')",
                )?
                .execute(params![e.id, e.from, payload, desk.now])?;
            if n == 0 {
                let old: String = desk
                    .tx
                    .prepare_cached("SELECT payload FROM events WHERE id = ?1")?
                    .query_row([&e.id], |r| r.get(0))?;
                // The first one stands. Two different events with one ID mean that the
                // service or its adapter is wrong, and someone should know.
                let text = format!("The event {} came again and was ignored", e.id);
                if old == payload {
                    write_report(desk.tx, desk.now, "", true, &text)?;
                } else {
                    let text = format!("{text}, with other content");
                    write_report(desk.tx, desk.now, "", false, &text)?;
                }
            }
            Ok(n > 0)
        })
    }

    fn has_event(&self) -> Res<bool> {
        Ok(self.next_event()?.is_some())
    }

    /// The oldest event that is not finished. Strictly in the order they were saved.
    fn next_event(&self) -> Res<Option<Event>> {
        let row = self
            .conn
            .prepare_cached(
                "SELECT seq, id, kind, sender, payload, stage, agent, program, step, tries,
                        handled, failed
                 FROM events WHERE stage IN ('new','cases','deliver') ORDER BY seq LIMIT 1",
            )?
            .query_row([], |r| {
                let payload: String = r.get(4)?;
                Ok((
                    Event {
                        seq: r.get(0)?,
                        id: r.get(1)?,
                        kind: r.get(2)?,
                        sender: r.get(3)?,
                        payload: Value::Unit,
                        stage: r.get(5)?,
                        agent: r.get(6)?,
                        program: r.get(7)?,
                        step: r.get(8)?,
                        tries: r.get(9)?,
                        handled: r.get(10)?,
                        failed: r.get(11)?,
                    },
                    payload,
                ))
            })
            .optional()?;
        let Some((mut e, payload)) = row else {
            return Ok(None);
        };
        e.payload = unjson(&payload)?;
        Ok(Some(e))
    }

    fn step_event(&self) -> Res<bool> {
        let Some(e) = self.next_event()? else {
            return Ok(false);
        };
        match e.stage.as_str() {
            "new" => self.route(&e)?,
            "cases" => self.run_case(&e)?,
            _ => self.deliver(&e)?,
        }
        Ok(true)
    }

    fn route(&self, e: &Event) -> Res<()> {
        let program = self.newest();
        let hash = self.newest.borrow().0.clone();
        self.write("where an event goes", |desk| {
            let mut repeat = None;
            for def in &program.agents {
                for route in def.routes.iter().filter(|r| r.event == e.kind) {
                    match self.try_route(desk, &program, def, route, e)? {
                        Found::No => {}
                        Found::Repeat(agent, starter) => repeat = Some((agent, starter)),
                        Found::Agent(agent, created) => {
                            if created {
                                // An event that came too early may belong to this agent.
                                desk.tx.execute(
                                    "UPDATE events SET stage = 'new' WHERE stage = 'held'",
                                    [],
                                )?;
                            }
                            desk.tx
                                .prepare_cached(
                                    "UPDATE events SET stage = 'cases', agent = ?2, program = ?3
                                     WHERE seq = ?1",
                                )?
                                .execute(params![e.seq, agent, hash])?;
                            return Ok(());
                        }
                    }
                }
            }
            if let Some((agent, starter)) = repeat {
                let text = format!("The event {} came again for an agent that is running", e.id);
                if starter == e.sender {
                    desk.log(agent, &text)?;
                } else {
                    desk.report(agent, &format!("{text}, from {}", e.sender))?;
                }
                return end_event(desk, e.seq, "repeat");
            }
            desk.tx
                .prepare_cached("UPDATE events SET stage = 'held' WHERE seq = ?1")?
                .execute([e.seq])?;
            Ok(())
        })
    }

    fn try_route(
        &self,
        desk: &Desk,
        program: &Program,
        def: &AgentDef,
        route: &crate::program::Route,
        e: &Event,
    ) -> Res<Found> {
        let failed = |why: String| -> Res<Found> {
            let text = format!(
                "Could not tell if the event {} is for `{}`: {why}",
                e.id, def.name
            );
            write_report(desk.tx, desk.now, "", false, &text)?;
            Ok(Found::No)
        };
        let mut frame = Frame::new(route.key.slots, Value::Unit, Value::Unit);
        frame.set(FIRST_SLOT, e.payload.clone());
        let key = match Turn::new(desk, program, program, None).eval(&route.key, &mut frame) {
            Ok(k) => k,
            Err(Fault::Error(why)) => return failed(why),
            Err(Fault::Engine(e)) => return Err(e),
        };
        let alive: Option<(i64, String, String)> = desk
            .tx
            .prepare_cached("SELECT id, start, starter FROM agents WHERE kind = ?1 AND key = ?2")?
            .query_row([&def.name, &json(&key)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if alive.is_none() && route.kind == RouteKind::Receives {
            return Ok(Found::No);
        }
        let start = match &alive {
            Some((_, start, _)) => unjson(start)?,
            None => e.payload.clone(),
        };
        let mut frame = Frame::new(route.cond.slots, key.clone(), start);
        frame.set(FIRST_SLOT, e.payload.clone());
        match Turn::new(desk, program, program, None).test(&route.cond, &mut frame) {
            Ok(true) => {}
            Ok(false) => return Ok(Found::No),
            Err(Fault::Error(why)) => return failed(why),
            Err(Fault::Engine(e)) => return Err(e),
        }
        Ok(match (alive, route.kind) {
            (Some((id, _, starter)), RouteKind::StartsOn) => Found::Repeat(id, starter),
            (Some((id, ..)), _) => Found::Agent(id, false),
            (None, _) => {
                desk.tx
                    .prepare_cached(
                        "INSERT INTO agents (kind, key, start, starter, at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                    )?
                    .execute(params![
                        def.name,
                        json(&key),
                        json(&e.payload),
                        e.sender,
                        desk.now
                    ])?;
                Found::Agent(desk.tx.last_insert_rowid(), true)
            }
        })
    }

    /// The program an event was found an agent with. All its cases come from that one.
    fn bound(&self, e: &Event) -> Res<(Arc<Program>, i64)> {
        match (&e.program, e.agent) {
            (Some(p), Some(a)) => Ok((self.library.get(&self.conn, p)?, a)),
            _ => Err(EngineError::Other(
                "a saved event has lost its agent".into(),
            )),
        }
    }

    fn frame(&self, desk: &Desk, agent: i64, slots: usize, event: &Value) -> Res<Frame> {
        let (key, start): (String, String) = desk
            .tx
            .prepare_cached("SELECT key, start FROM agents WHERE id = ?1")?
            .query_row([agent], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut frame = Frame::new(slots, unjson(&key)?, unjson(&start)?);
        frame.set(FIRST_SLOT, event.clone());
        Ok(frame)
    }

    fn kind(&self, agent: i64) -> Res<String> {
        Ok(self
            .conn
            .prepare_cached("SELECT kind FROM agents WHERE id = ?1")?
            .query_row([agent], |r| r.get(0))?)
    }

    /// Runs the next case for the event, as a turn of its own.
    fn run_case(&self, e: &Event) -> Res<()> {
        let (program, agent) = self.bound(e)?;
        let kind = self.kind(agent)?;
        let cases = program.agent(&kind).map_or(&[][..], |a| &a.cases);
        let next = cases
            .iter()
            .enumerate()
            .skip(e.step)
            .find(|(_, c)| c.event == e.kind);
        let Some((place, case)) = next else {
            return self.write("the end of the cases", |desk| {
                desk.tx
                    .prepare_cached("UPDATE events SET stage = 'deliver' WHERE seq = ?1")?
                    .execute([e.seq])?;
                Ok(())
            });
        };
        let newest = self.newest();
        let result = self.write("a case", |desk| -> Result<(), Fault> {
            let who = Who {
                agent,
                kind: &kind,
                work: None,
                event: Some(e.seq),
                turn: next_turn(desk.tx)?,
            };
            let mut frame = self.frame(desk, agent, case.code.slots, &e.payload)?;
            let mut turn = Turn::new(desk, &program, &newest, Some(who));
            turn.run(&case.code, &mut frame)?;
            desk.tx
                .prepare_cached(
                    "UPDATE events SET step = ?2, tries = 0, handled = handled OR ?3 WHERE seq = ?1",
                )?
                .execute(params![e.seq, place + 1, turn.handled])?;
            self.settle_all(desk, agent, turn.touched)?;
            Ok(())
        });
        match result {
            Ok(()) => Ok(()),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(_)) if e.tries == 0 => {
                self.write("a second try of a case", |desk| {
                    desk.tx
                        .prepare_cached("UPDATE events SET step = ?2, tries = 1 WHERE seq = ?1")?
                        .execute(params![e.seq, place])?;
                    Ok(())
                })
            }
            Err(Fault::Error(why)) => self.write("a failed case", |desk| {
                desk.report(
                    agent,
                    &format!(
                        "The case on line {} failed for the event {}, which was not passed on: {why}",
                        case.line, e.id
                    ),
                )?;
                desk.tx
                    .prepare_cached(
                        "UPDATE events SET step = ?2, tries = 0, failed = 1 WHERE seq = ?1",
                    )?
                    .execute(params![e.seq, place + 1])?;
                Ok(())
            }),
        }
    }

    /// Queues work for the first `on` that fits.
    fn deliver(&self, e: &Event) -> Res<()> {
        let (program, agent) = self.bound(e)?;
        let kind = self.kind(agent)?;
        let hash = e.program.clone().unwrap_or_default();
        self.write("a delivery", |desk| {
            if e.failed {
                return end_event(desk, e.seq, "failed");
            }
            if e.handled {
                return end_event(desk, e.seq, "handled");
            }
            let who = Who {
                agent,
                kind: &kind,
                work: None,
                event: Some(e.seq),
                turn: next_turn(desk.tx)?,
            };
            let ons = program.agent(&kind).map_or(&[][..], |a| &a.ons);
            for (place, on) in ons.iter().enumerate().filter(|(_, o)| o.event == e.kind) {
                let found = || -> Result<Option<String>, Fault> {
                    let mut turn = Turn::new(desk, &program, &program, Some(who));
                    let mut frame = self.frame(desk, agent, on.cond.slots, &e.payload)?;
                    if !turn.test(&on.cond, &mut frame)? {
                        return Ok(None);
                    }
                    let Some(key) = &on.key else {
                        return Ok(Some(on.name.clone()));
                    };
                    let mut frame = self.frame(desk, agent, key.slots, &e.payload)?;
                    let key = turn.eval(key, &mut frame)?;
                    Ok(Some(format!("{}({})", on.name, key.show())))
                };
                let name = match found() {
                    Ok(Some(name)) => name,
                    Ok(None) => continue,
                    Err(Fault::Engine(e)) => return Err(e),
                    Err(Fault::Error(why)) => {
                        desk.report(
                            agent,
                            &format!("The event {} could not be delivered: {why}", e.id),
                        )?;
                        return end_event(desk, e.seq, "failed");
                    }
                };
                desk.tx
                    .prepare_cached(
                        "INSERT INTO work (agent, name, base, is_on, place, policy, program,
                                           state, event, turn, by_case, inputs)
                         VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, 'queued', ?7, ?8, 0, ?9)",
                    )?
                    .execute(params![
                        agent,
                        name,
                        on.name,
                        place,
                        match on.policy {
                            Policy::Queue => "Queue",
                            Policy::Merge => "Merge",
                            Policy::Interrupt => "Interrupt",
                        },
                        hash,
                        e.seq,
                        who.turn,
                        json(&[&e.payload])
                    ])?;
                desk.settle(agent, &name)?;
                return end_event(desk, e.seq, "delivered");
            }
            desk.log(agent, &format!("Nothing took the event {}", e.id))?;
            end_event(desk, e.seq, "not taken")
        })
    }

    fn settle_all(&self, desk: &Desk, agent: i64, mut names: Vec<String>) -> Res<()> {
        names.sort();
        names.dedup();
        for n in names {
            desk.settle(agent, &n)?;
        }
        Ok(())
    }

    // Work

    fn step_work(&self) -> Res<bool> {
        type Row = (i64, i64, String, bool, usize, String, String, Option<i64>);
        let find = |after: i64| -> Res<Option<Row>> {
            Ok(self
                .conn
                .prepare_cached(
                    "SELECT id, agent, name, is_on, place, program, frame, event FROM work
                     WHERE state = 'ready' AND id > ?1 ORDER BY id LIMIT 1",
                )?
                .query_row([after], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                })
                .optional()?)
        };
        let row = match find(self.last_work.get())? {
            None => find(0)?,
            found => found,
        };
        let Some((id, agent, name, is_on, place, hash, frame, event)) = row else {
            return Ok(false);
        };
        self.last_work.set(id);
        let program = self.library.get(&self.conn, &hash)?;
        let newest = self.newest();
        let kind = self.kind(agent)?;
        let code = WorkRef { is_on, place }.code(&program, &kind)?;
        let result = self.write("a turn", |desk| -> Result<(), Fault> {
            let who = Who {
                agent,
                kind: &kind,
                work: Some(id),
                event,
                turn: next_turn(desk.tx)?,
            };
            let mut frame: Frame = unjson(&frame)?;
            let mut turn = Turn::new(desk, &program, &newest, Some(who));
            let end = turn.run(code, &mut frame)?;
            let (state, until, think, action) = match end {
                End::Cancelled => ("cancelled", None, None, None),
                End::Done => ("done", None, None, None),
                End::Again => ("ready", None, None, None),
                End::Think(t) => ("thinking", None, Some(t), None),
                End::Act(a) => ("acting", None, None, Some(a)),
                End::Wait(ms) => ("waiting", Some(desk.now.saturating_add(ms)), None, None),
            };
            let frame = match end {
                End::Cancelled | End::Done => None,
                _ => Some(turn.save(&frame)?),
            };
            desk.tx
                .prepare_cached(
                    "UPDATE work SET state = ?2, frame = ?3, until = ?4, think = ?5, action = ?6,
                                     turns = turns + 1 WHERE id = ?1",
                )?
                .execute(params![id, state, frame, until, think, action])?;
            turn.touched.push(name.clone());
            self.settle_all(desk, agent, turn.touched)?;
            Ok(())
        });
        match result {
            Ok(()) => {}
            Err(Fault::Engine(e)) => return Err(e),
            Err(Fault::Error(why)) => self.write("a failed turn", |desk| {
                desk.tx
                    .prepare_cached("UPDATE work SET state = 'failed', frame = NULL WHERE id = ?1")?
                    .execute([id])?;
                desk.report(agent, &format!("The work `{name}` stopped: {why}"))?;
                desk.settle(agent, &name)
            })?,
        }
        Ok(true)
    }

    fn step_timers(&self) -> Res<bool> {
        let now = self.now();
        let mut busy = false;
        let due: Option<(i64, i64, String)> = self
            .conn
            .prepare_cached(
                "SELECT id, agent, name FROM work WHERE state = 'waiting' AND until <= ?1
                 ORDER BY until, id LIMIT 1",
            )?
            .query_row([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        if let Some((id, agent, name)) = due {
            busy = true;
            self.write("the end of a wait", |desk| {
                desk.tx
                    .prepare_cached("UPDATE work SET state = 'woken', until = NULL WHERE id = ?1")?
                    .execute([id])?;
                desk.settle(agent, &name)
            })?;
        }
        let held: Option<(i64, String, String)> = self
            .conn
            .prepare_cached(
                "SELECT seq, id, sender FROM events WHERE stage = 'held' AND at <= ?1
                 ORDER BY seq LIMIT 1",
            )?
            .query_row([now.saturating_sub(HOLD_FOR)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if let Some((seq, id, from)) = held {
            busy = true;
            self.write("an event nobody takes", |desk| {
                let text = format!("No agent took the event {id} from {from}");
                write_report(desk.tx, desk.now, "", false, &text)?;
                end_event(desk, seq, "no agent")
            })?;
        }
        let late: Vec<(i64, i64)> = {
            let sends = self.sends.borrow();
            let late = sends.iter().filter(|(_, until)| **until <= now);
            late.map(|(k, _)| *k).collect()
        };
        for (id, attempt) in late {
            busy = true;
            self.sends.borrow_mut().remove(&(id, attempt));
            self.finish_send(id, attempt, SendResult::Lost)?;
        }
        let late: Vec<i64> = {
            let thinks = self.thinks.borrow();
            let late = thinks.iter().filter(|(_, until)| **until <= now);
            late.map(|(k, _)| *k).collect()
        };
        for id in late {
            busy = true;
            self.thinks.borrow_mut().remove(&id);
            self.finish_think(
                id,
                &ModelResult::Failed("The AI took too long".into()).into(),
            )?;
        }
        Ok(busy)
    }

    fn next_time(&self) -> Res<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT MIN(t) FROM (
               SELECT MIN(until) AS t FROM work WHERE state = 'waiting'
               UNION ALL SELECT MIN(next) FROM actions WHERE state = 'recovering'
               UNION ALL SELECT MIN(at) + ?1 FROM events WHERE stage = 'held')",
            [HOLD_FOR],
            |r| r.get(0),
        )?)
    }

    /// Is something out whose result still matters?
    fn is_out(&self) -> Res<bool> {
        if !self.sends.borrow().is_empty() {
            return Ok(true);
        }
        // AI calls of cancelled work may hang for minutes. Nobody waits for those.
        Ok(self
            .conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM thinks WHERE state = 'asked')")?
            .query_row([], |r| r.get(0))?)
    }

    // Sending

    /// Sends that are out, and those that go out when the group is saved.
    fn sends_out(&self) -> usize {
        let group = self.group.borrow();
        let new = group.after.iter().filter(|a| matches!(a, After::Send(..)));
        self.sends.borrow().len() + new.count()
    }

    fn step_send(&self) -> Res<bool> {
        if self.sends_out() >= MAX_OUT {
            return Ok(false);
        }
        // One at a time for each agent, so that a person reads messages in the right order.
        let next: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT id FROM actions a WHERE state = 'asked' AND NOT EXISTS (
                   SELECT 1 FROM actions b WHERE b.state = 'sending' AND b.agent = a.agent)
                 ORDER BY id LIMIT 1",
            )?
            .query_row([], |r| r.get(0))
            .optional()?;
        match next {
            Some(id) => self.send(id, false).map(|()| true),
            None => Ok(false),
        }
    }

    fn step_resend(&self) -> Res<bool> {
        if self.sends_out() >= MAX_OUT {
            return Ok(false);
        }
        let next: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT id FROM actions WHERE state = 'recovering' AND next <= ?1
                 ORDER BY next, id LIMIT 1",
            )?
            .query_row([self.now()], |r| r.get(0))
            .optional()?;
        match next {
            Some(id) => self.send(id, true).map(|()| true),
            None => Ok(false),
        }
    }

    /// Checks the rules once more, saves that the action is being sent, and only then sends.
    fn send(&self, id: i64, again: bool) -> Res<()> {
        let newest = self.newest();
        let what = if again { "a resend" } else { "a send" };
        let out = self.write(what, |desk| -> Res<Option<(i64, SendRequest)>> {
            let (agent, action, inputs, key, bytes, attempts, until, stop): (
                i64,
                String,
                String,
                String,
                Vec<u8>,
                i64,
                Option<i64>,
                bool,
            ) = desk
                .tx
                .prepare_cached(
                    "SELECT agent, action, inputs, key, bytes, attempts, until, stop
                     FROM actions WHERE id = ?1",
                )?
                .query_row([id], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                })?;
            let give_up = |why: &str| {
                let unknown = Value::variant("Unknown", None);
                desk.end_action(id, "unknown", Some(unknown), why)?;
                Ok(None)
            };
            if again && until.is_some_and(|u| desk.now >= u) {
                return give_up("every result was lost for a day");
            }
            if again && stop {
                return give_up("its work was cancelled, so it is not sent again");
            }
            let kind: String = desk
                .tx
                .prepare_cached("SELECT kind FROM agents WHERE id = ?1")?
                .query_row([agent], |r| r.get(0))?;
            let inputs: Vec<(String, Value)> = unjson(&inputs)?;
            let why = gate::check(desk, &newest, agent, &kind, &action, &inputs, Some(id))?;
            match why {
                None => {}
                // It may have happened already, so it must not be called blocked.
                Some(why) if again => {
                    return give_up(&format!(
                        "the result was lost, and the rules no longer allow sending it again ({})",
                        why.show()
                    ));
                }
                Some(why) => {
                    let blocked = Value::variant("Blocked", Some(why));
                    desk.end_action(id, "blocked", Some(blocked), "")?;
                    return Ok(None);
                }
            }
            let attempt = attempts + 1;
            desk.tx
                .prepare_cached(
                    "UPDATE actions SET state = ?2, attempts = ?3, until = COALESCE(until, ?4),
                                        next = ?5 WHERE id = ?1",
                )?
                .execute(params![
                    id,
                    if again { "recovering" } else { "sending" },
                    attempt,
                    desk.now + RESEND_FOR,
                    again.then_some(desk.now + SEND_WITHIN + backoff(attempt))
                ])?;
            // A place in `count` with a time lasts from the latest attempt, because that may
            // be the one that arrived.
            desk.tx
                .prepare_cached("UPDATE places SET at = ?2 WHERE action = ?1")?
                .execute(params![id, desk.now])?;
            Ok(Some((attempt, SendRequest { key, bytes })))
        })?;
        if let Some((attempt, request)) = out {
            self.after(After::Send(id, attempt, request));
        }
        Ok(())
    }

    /// Only for a send that is saved.
    fn start_send(&self, id: i64, attempt: i64, request: SendRequest) {
        self.sends
            .borrow_mut()
            .insert((id, attempt), self.now() + SEND_WITHIN);
        let (chat, back, hook) = (
            self.options.chat.clone(),
            self.back.clone(),
            self.options.hook.clone(),
        );
        self.launch(Msg::Sent(id, attempt, SendResult::Lost), move || {
            let hook = |what: &str| hook.iter().for_each(|h| h(what));
            hook("before sending");
            let result = chat.send(&request);
            hook("after sending");
            let _ = back.send(Msg::Sent(id, attempt, result));
        });
    }

    /// Runs something on its own thread. If there is no thread to be had, `failed` is the
    /// result.
    fn launch(&self, failed: Msg, f: impl FnOnce() + Send + 'static) {
        if std::thread::Builder::new().spawn(f).is_err() {
            let _ = self.back.send(failed);
        }
    }

    fn finish_send(&self, id: i64, attempt: i64, result: SendResult) -> Res<()> {
        self.write("the result of a send", |desk| {
            let (agent, state, attempts): (i64, String, i64) = desk
                .tx
                .prepare_cached("SELECT agent, state, attempts FROM actions WHERE id = ?1")?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            let open = matches!(&*state, "sending" | "recovering");
            match result {
                SendResult::Done if open || state == "unknown" => {
                    let done = Value::variant("Done", Some(Value::variant("Sent", None)));
                    if !open {
                        desk.log(agent, "A send whose result was unknown did happen")?;
                    }
                    desk.end_action(id, "done", Some(done), "")
                }
                // Once a result was lost, one failure says nothing about the other attempts.
                SendResult::Failed { why, every_attempt }
                    if open && (every_attempt || (state == "sending" && attempts == 1)) =>
                {
                    let failed = Value::variant("Failed", Some(Value::Text(why)));
                    desk.end_action(id, "failed", Some(failed), "")
                }
                SendResult::Failed { .. } | SendResult::Lost if open && attempt == attempts => {
                    desk.lose_action(id, desk.now + backoff(attempt))
                }
                _ => Ok(()),
            }
        })
    }

    // The AI

    /// Starts the AI calls that are saved and not out yet. Never while a group is open, so
    /// that no call is made for something that a crash could still undo.
    fn start_thinks(&self) -> Res<()> {
        let free = MAX_OUT.saturating_sub(self.thinks.borrow().len());
        if free == 0 {
            return Ok(());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, model, request FROM thinks WHERE state = 'asked' ORDER BY id",
        )?;
        let mut rows = stmt.query([])?;
        let mut new: Vec<(i64, String, String)> = Vec::new();
        while new.len() < free
            && let Some(r) = rows.next()?
        {
            let id = r.get(0)?;
            if !self.thinks.borrow().contains_key(&id) {
                new.push((id, r.get(1)?, r.get(2)?));
            }
        }
        for (id, model, question) in new {
            self.start_think(id, model, &question)?;
        }
        Ok(())
    }

    fn start_think(&self, id: i64, model: String, question: &str) -> Res<()> {
        let Question { role, parts } = Question::read(question)?;
        // The newest program decides where a model runs, also for work that began before it.
        // One that is gone fails at once, so its time does not matter.
        let models = &self.newest().models;
        let limit = models.iter().find(|m| m.name == model);
        let until = self.now() + limit.map_or(MINUTE, |m| m.timeout) + THINK_GRACE;
        let request = ModelRequest {
            id,
            model,
            role,
            parts,
        };
        self.thinks.borrow_mut().insert(id, until);
        let (ai, back, hook) = (
            self.options.model.clone(),
            self.back.clone(),
            self.options.hook.clone(),
        );
        let failed = ModelResult::Failed("There was no room for another AI call".into());
        // The service has no key for "the same call again". If this process dies before the
        // answer is saved, the next one finds the call still asked and makes it again. Both
        // are paid for, but the work only ever sees one answer.
        self.launch(Msg::Thought(id, failed.into()), move || {
            let hook = |what: &str| hook.iter().for_each(|h| h(what));
            hook("before asking the AI");
            let thought = ai.think(&request);
            hook("after asking the AI");
            let _ = back.send(Msg::Thought(id, thought));
        });
        Ok(())
    }

    /// Saves the answer and gives it to its work in one step, so an answer that was saved is
    /// never asked for again. An answer for cancelled work is thrown away, but what it used is
    /// still counted.
    fn finish_think(&self, id: i64, thought: &Thought) -> Res<()> {
        let value = match &thought.result {
            ModelResult::Answer(t) => Value::variant("Answer", Some(Value::Text(t.clone()))),
            ModelResult::Refused => Value::variant("Refused", None),
            ModelResult::Cut => Value::variant("Cut", None),
            ModelResult::Invalid => Value::variant("Invalid", None),
            ModelResult::Failed(why) => Value::variant("Failed", Some(Value::Text(why.clone()))),
        };
        self.write("an AI answer", |desk| {
            if let Some(used) = thought.usage {
                desk.tx
                    .prepare_cached(
                        "INSERT INTO usage SELECT id, model, ?2, ?3, ?4 FROM thinks WHERE id = ?1",
                    )?
                    .execute(params![id, desk.now, used.input, used.output])?;
            }
            let n = desk
                .tx
                .prepare_cached(
                    "UPDATE thinks SET state = 'answered', answer = ?2
                     WHERE id = ?1 AND state = 'asked'",
                )?
                .execute(params![id, json(&value)])?;
            let (work, agent, frame): (i64, i64, Option<String>) = desk
                .tx
                .prepare_cached(
                    "SELECT w.id, w.agent, w.frame FROM thinks t JOIN work w ON w.id = t.work
                     WHERE t.id = ?1",
                )?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            // The program may pass over a bad result in silence, so there is always a trace.
            if n > 0 && !matches!(thought.result, ModelResult::Answer(_)) {
                desk.log(agent, &format!("An AI call {}", value.ending()))?;
            }
            match frame {
                Some(frame) if n > 0 => desk.resume(work, &frame, value, "ready"),
                _ => desk.log(agent, "A late AI answer was thrown away"),
            }
        })
    }
}

enum Found {
    No,
    /// The agent is running already, and this line only starts it.
    Repeat(i64, String),
    Agent(i64, bool),
}

fn end_event(desk: &Desk, seq: i64, outcome: &str) -> Res<()> {
    desk.tx
        .prepare_cached("UPDATE events SET stage = 'done', outcome = ?2 WHERE seq = ?1")?
        .execute(params![seq, outcome])?;
    Ok(())
}

/// 1, 2, 4 seconds and so on, up to ten minutes.
fn backoff(attempt: i64) -> i64 {
    (SECOND << attempt.clamp(1, 20).saturating_sub(1)).min(10 * MINUTE)
}
