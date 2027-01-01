//! The one SQLite file that holds everything.
//!
//! Every write goes through `begin`, which takes the write lock and then checks that this
//! engine still owns the file. An engine that opened the file later has a higher number, so
//! an older one that wakes up again is refused before it can change anything.

pub use rusqlite::Connection;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use std::path::Path;
use std::time::Duration;

#[derive(Debug)]
pub enum EngineError {
    /// Another engine has taken over this file.
    NotOwner,
    Db(rusqlite::Error),
    Other(String),
    /// Long code was ended because the engine stops. Not a fault.
    Stopped,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::NotOwner => {
                write!(f, "another process has taken over this database file")
            }
            EngineError::Db(e) => write!(f, "the database failed: {e}"),
            EngineError::Other(s) => write!(f, "{s}"),
            EngineError::Stopped => write!(f, "the engine was stopped"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<rusqlite::Error> for EngineError {
    fn from(e: rusqlite::Error) -> Self {
        EngineError::Db(e)
    }
}

/// Why a piece of code stopped before its end.
#[derive(Debug)]
pub enum Fault {
    /// The program did something wrong. Its turn is undone and the engine goes on.
    Error(String),
    /// The engine itself cannot go on.
    Engine(EngineError),
}

impl From<rusqlite::Error> for Fault {
    fn from(e: rusqlite::Error) -> Self {
        Fault::Engine(e.into())
    }
}
impl From<EngineError> for Fault {
    fn from(e: EngineError) -> Self {
        Fault::Engine(e)
    }
}

const LAYOUT: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS programs (hash TEXT PRIMARY KEY, code TEXT NOT NULL);
-- The form of each kind of data, to notice when a new program changes it.
CREATE TABLE IF NOT EXISTS shapes (name TEXT PRIMARY KEY, def TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, sender TEXT NOT NULL, payload TEXT NOT NULL,
  at INTEGER NOT NULL,
  -- new, cases, moved, deliver, held or done
  stage TEXT NOT NULL, outcome TEXT,
  agent INTEGER, program TEXT, step INTEGER NOT NULL DEFAULT 0,
  tries INTEGER NOT NULL DEFAULT 0, handled INTEGER NOT NULL DEFAULT 0,
  failed INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS events_open ON events(stage, seq) WHERE stage <> 'done';
CREATE TABLE IF NOT EXISTS agents (
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, key TEXT NOT NULL,
  start TEXT NOT NULL, starter TEXT NOT NULL, at INTEGER NOT NULL, UNIQUE (kind, key));
CREATE TABLE IF NOT EXISTS work (
  id INTEGER PRIMARY KEY AUTOINCREMENT, agent INTEGER NOT NULL,
  -- the name that queues, and the same without its key
  name TEXT NOT NULL, base TEXT NOT NULL,
  is_on INTEGER NOT NULL, place INTEGER NOT NULL, policy TEXT NOT NULL, program TEXT NOT NULL,
  -- queued, held, ready, moved, thinking, acting, branching, recovering, waiting, woken, or
  -- ended:
  -- done, failed, cancelled, dropped, merged
  state TEXT NOT NULL,
  event INTEGER, turn INTEGER NOT NULL, by_case INTEGER NOT NULL,
  inputs TEXT NOT NULL, frame TEXT,
  -- turns run since it started or last woke
  turns INTEGER NOT NULL DEFAULT 0, until INTEGER, think INTEGER, action INTEGER);
CREATE INDEX IF NOT EXISTS work_open ON work(state)
  WHERE state IN ('queued','ready','thinking','acting','recovering','waiting','woken');
CREATE INDEX IF NOT EXISTS work_name ON work(agent, name, state);
CREATE TABLE IF NOT EXISTS thinks (
  id INTEGER PRIMARY KEY AUTOINCREMENT, work INTEGER NOT NULL, model TEXT NOT NULL,
  request TEXT NOT NULL,
  -- asked, tools while it uses some, answered or dropped
  state TEXT NOT NULL, answer TEXT);
CREATE INDEX IF NOT EXISTS thinks_open ON thinks(id) WHERE state = 'asked';
CREATE INDEX IF NOT EXISTS thinks_work ON thinks(work);
-- What each AI call used, also one whose answer came too late. A call that a crash cut off
-- may have been paid for too, but nobody was there to hear how much it used.
CREATE TABLE IF NOT EXISTS usage (
  think INTEGER NOT NULL, model TEXT NOT NULL, at INTEGER NOT NULL,
  input INTEGER NOT NULL, output INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS actions (
  id INTEGER PRIMARY KEY AUTOINCREMENT, key TEXT NOT NULL UNIQUE,
  agent INTEGER NOT NULL, work INTEGER, turn INTEGER NOT NULL, event INTEGER,
  by_case INTEGER NOT NULL, action TEXT NOT NULL, inputs TEXT NOT NULL, bytes BLOB NOT NULL,
  -- does its work use the result
  read INTEGER NOT NULL,
  -- held, asked, sending, recovering, or ended: done, failed, unknown, blocked, cancelled
  state TEXT NOT NULL, result TEXT,
  attempts INTEGER NOT NULL DEFAULT 0, until INTEGER, next INTEGER,
  -- never send again, because its work was cancelled
  stop INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS actions_open ON actions(state, agent)
  WHERE state IN ('asked','sending','recovering');
CREATE INDEX IF NOT EXISTS actions_work ON actions(work);
-- What only the actions written in Karta have, and the built-in ones that run like them.
CREATE TABLE IF NOT EXISTS outside (
  action INTEGER PRIMARY KEY,
  -- the version whose code it runs
  program TEXT NOT NULL,
  -- ready once the action is done and can be undone. Then as for actions: asked, sending,
  -- recovering, done, failed, unknown
  undo TEXT, undo_key TEXT, undo_order INTEGER,
  undo_tries INTEGER NOT NULL DEFAULT 0, undo_until INTEGER, undo_next INTEGER);
CREATE INDEX IF NOT EXISTS outside_open ON outside(undo, undo_order)
  WHERE undo IN ('asked','sending','recovering');
-- Taken places of `count`. Kept apart from the actions, and only as hashes of the inputs.
CREATE TABLE IF NOT EXISTS places (
  action INTEGER PRIMARY KEY, agent INTEGER NOT NULL, name TEXT NOT NULL,
  inputs TEXT NOT NULL, at INTEGER);
CREATE INDEX IF NOT EXISTS places_name ON places(name, agent, at);
CREATE TABLE IF NOT EXISTS data (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, agent INTEGER NOT NULL,
  key TEXT, row TEXT NOT NULL, work INTEGER, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS data_rows ON data(name, agent, seq);
CREATE UNIQUE INDEX IF NOT EXISTS data_key ON data(name, agent, key) WHERE key IS NOT NULL;
-- How to take back changes that are saved but not final. See `turn/undo.rs`.
CREATE TABLE IF NOT EXISTS undo (
  owner INTEGER NOT NULL, n INTEGER NOT NULL, what TEXT NOT NULL,
  PRIMARY KEY (owner, n)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS reports (
  id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, agent TEXT NOT NULL,
  -- `log` rows are for finding out what happened. Nobody needs to act on them
  log INTEGER NOT NULL, text TEXT NOT NULL);
";

/// Opens the file and takes it over. Gives the connection and this owner's number.
///
/// `full_sync` asks the disk itself to finish each write, which protects against loss of
/// power. Without it a commit still survives the death of the process.
pub fn open(path: &Path, full_sync: bool) -> Result<(Connection, i64), EngineError> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    if full_sync {
        conn.pragma_update(None, "fullfsync", true)?;
        conn.pragma_update(None, "checkpoint_fullfsync", true)?;
    }
    let tx = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA)?;
    add_columns(&tx)?;
    tx.execute_batch(crate::ai::SCHEMA)?;
    crate::ai::add_columns(&tx)?;
    match meta(&tx, "layout")? {
        None => set_meta(&tx, "layout", LAYOUT)?,
        Some(LAYOUT) => {}
        Some(other) => {
            return Err(EngineError::Other(format!(
                "this file has layout {other}, and this version of karta needs {LAYOUT}"
            )));
        }
    }
    let owner = meta(&tx, "owner")?.unwrap_or(0) + 1;
    set_meta(&tx, "owner", owner)?;
    tx.commit()?;
    Ok((conn, owner))
}

/// What was added to tables that older files have already.
fn add_columns(conn: &Connection) -> Result<(), rusqlite::Error> {
    for (table, column) in [
        // A case that was moved aside.
        ("events", "frame TEXT"),
        // The work that a branch belongs to, its place, and how it ended.
        ("work", "parent INTEGER"),
        ("work", "branch INTEGER"),
        ("work", "result TEXT"),
    ] {
        let name = column.split(' ').next().unwrap_or_default();
        let there: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, name],
            |r| r.get(0),
        )?;
        if !there {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column}"))?;
        }
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS work_moved ON work(agent) WHERE state = 'moved';
         CREATE INDEX IF NOT EXISTS events_moved ON events(agent) WHERE stage = 'moved';
         CREATE INDEX IF NOT EXISTS work_parent ON work(parent, state) WHERE parent IS NOT NULL;",
    )
}

/// Opens the file without taking it over.
pub fn read_only(path: &Path) -> Result<Connection, EngineError> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(conn)
}

/// Takes the write lock, until `COMMIT` or until the connection is closed.
pub fn begin(conn: &Connection, owner: i64) -> Result<(), EngineError> {
    conn.prepare_cached("BEGIN IMMEDIATE")?.execute([])?;
    if meta(conn, "owner")? != Some(owner) {
        conn.execute_batch("ROLLBACK")?;
        return Err(EngineError::NotOwner);
    }
    Ok(())
}

pub fn meta(conn: &Connection, name: &str) -> Result<Option<i64>, rusqlite::Error> {
    conn.prepare_cached("SELECT value FROM meta WHERE name = ?1")?
        .query_row([name], |r| r.get(0))
        .optional()
}

pub fn set_meta(conn: &Connection, name: &str, value: i64) -> Result<(), rusqlite::Error> {
    conn.prepare_cached("INSERT OR REPLACE INTO meta VALUES (?1, ?2)")?
        .execute(params![name, value])
        .map(drop)
}

/// Numbers turns, so that what was asked for in one turn can be told apart.
pub fn next_turn(conn: &Connection) -> Result<i64, rusqlite::Error> {
    let turn = meta(conn, "turn")?.unwrap_or(0) + 1;
    set_meta(conn, "turn", turn)?;
    Ok(turn)
}

pub fn write_report(
    conn: &Connection,
    at: i64,
    agent: &str,
    log: bool,
    text: &str,
) -> Result<(), rusqlite::Error> {
    conn.prepare_cached("INSERT INTO reports (at, agent, log, text) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![at, agent, log, text])
        .map(drop)
}

/// Plain data to its saved form.
pub fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("plain data")
}

pub fn unjson<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, EngineError> {
    serde_json::from_str(s)
        .map_err(|e| EngineError::Other(format!("a saved value is damaged: {e}")))
}
