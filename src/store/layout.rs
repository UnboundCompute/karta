//! The form of Karta's own tables, and how files with an older form are changed over.

use rusqlite::{Connection, OptionalExtension};

use super::{EngineError, meta, set_meta};

/// Changes when the tables below change in a way that an older karta cannot work with.
const LAYOUT: i64 = 2;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS karta_meta (name TEXT PRIMARY KEY, value) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS karta_programs (hash TEXT PRIMARY KEY, code TEXT NOT NULL);
-- The form of each kind of data, to notice when a new program changes it.
CREATE TABLE IF NOT EXISTS karta_shapes (name TEXT PRIMARY KEY, def TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS karta_events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, sender TEXT NOT NULL, payload TEXT NOT NULL,
  at INTEGER NOT NULL,
  -- new, cases, deliver, held or done
  stage TEXT NOT NULL, outcome TEXT,
  agent INTEGER, program TEXT, step INTEGER NOT NULL DEFAULT 0,
  tries INTEGER NOT NULL DEFAULT 0, handled INTEGER NOT NULL DEFAULT 0,
  failed INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS karta_events_open ON karta_events(stage, seq) WHERE stage <> 'done';
CREATE TABLE IF NOT EXISTS karta_agents (
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, key TEXT NOT NULL,
  start TEXT NOT NULL, starter TEXT NOT NULL, at INTEGER NOT NULL, UNIQUE (kind, key));
CREATE TABLE IF NOT EXISTS karta_work (
  id INTEGER PRIMARY KEY AUTOINCREMENT, agent INTEGER NOT NULL,
  -- the name that queues, and the same without its key
  name TEXT NOT NULL, base TEXT NOT NULL,
  is_on INTEGER NOT NULL, place INTEGER NOT NULL, policy TEXT NOT NULL, program TEXT NOT NULL,
  -- queued, ready, thinking, acting, recovering, waiting, woken, or ended:
  -- done, failed, cancelled, dropped, merged
  state TEXT NOT NULL,
  event INTEGER, turn INTEGER NOT NULL, by_case INTEGER NOT NULL,
  inputs TEXT NOT NULL, frame TEXT,
  -- turns run since it started or last woke
  turns INTEGER NOT NULL DEFAULT 0, until INTEGER, think INTEGER, action INTEGER);
CREATE INDEX IF NOT EXISTS karta_work_open ON karta_work(state)
  WHERE state IN ('queued','ready','thinking','acting','recovering','waiting','woken');
CREATE INDEX IF NOT EXISTS karta_work_name ON karta_work(agent, name, state);
CREATE TABLE IF NOT EXISTS karta_thinks (
  id INTEGER PRIMARY KEY AUTOINCREMENT, work INTEGER NOT NULL, model TEXT NOT NULL,
  request TEXT NOT NULL,
  -- asked, answered or dropped
  state TEXT NOT NULL, answer TEXT);
CREATE INDEX IF NOT EXISTS karta_thinks_open ON karta_thinks(id) WHERE state = 'asked';
CREATE INDEX IF NOT EXISTS karta_thinks_work ON karta_thinks(work);
-- What each AI call used, also one whose answer came too late. A call that a crash cut off
-- may have been paid for too, but nobody was there to hear how much it used.
CREATE TABLE IF NOT EXISTS karta_usage (
  think INTEGER NOT NULL, model TEXT NOT NULL, at INTEGER NOT NULL,
  input INTEGER NOT NULL, output INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS karta_actions (
  id INTEGER PRIMARY KEY AUTOINCREMENT, key TEXT NOT NULL UNIQUE,
  agent INTEGER NOT NULL, work INTEGER, turn INTEGER NOT NULL, event INTEGER,
  by_case INTEGER NOT NULL, action TEXT NOT NULL, inputs TEXT NOT NULL, bytes BLOB NOT NULL,
  -- does its work use the result
  read INTEGER NOT NULL,
  -- asked, sending, recovering, or ended: done, failed, unknown, blocked, cancelled
  state TEXT NOT NULL, result TEXT,
  attempts INTEGER NOT NULL DEFAULT 0, until INTEGER, next INTEGER,
  -- never send again, because its work was cancelled
  stop INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS karta_actions_open ON karta_actions(state, agent)
  WHERE state IN ('asked','sending','recovering');
CREATE INDEX IF NOT EXISTS karta_actions_work ON karta_actions(work);
-- Taken places of `count`. Kept apart from the actions, and only as hashes of the inputs.
CREATE TABLE IF NOT EXISTS karta_places (
  action INTEGER PRIMARY KEY, agent INTEGER NOT NULL, name TEXT NOT NULL,
  inputs TEXT NOT NULL, at INTEGER);
CREATE INDEX IF NOT EXISTS karta_places_name ON karta_places(name, agent, at);
-- Every change of a record. `old` and `new` hold the whole record.
CREATE TABLE IF NOT EXISTS karta_changes (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, data TEXT NOT NULL,
  -- the agent whose data it is, or 0
  owner INTEGER NOT NULL,
  id NOT NULL,
  -- add, change or remove
  kind TEXT NOT NULL, old TEXT, new TEXT,
  agent TEXT NOT NULL, person TEXT, work INTEGER, event INTEGER, turn INTEGER NOT NULL,
  at INTEGER NOT NULL,
  -- the change that this one took back
  undoes INTEGER);
CREATE INDEX IF NOT EXISTS karta_changes_record ON karta_changes(data, id, seq);
CREATE INDEX IF NOT EXISTS karta_changes_work ON karta_changes(work) WHERE work IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_changes_event ON karta_changes(event) WHERE event IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_changes_at ON karta_changes(data, at);
CREATE INDEX IF NOT EXISTS karta_changes_undoes ON karta_changes(undoes) WHERE undoes IS NOT NULL;
-- What the AI was shown in place of private values. `work` is a piece of work, or an event
-- with a minus for what a case has read.
CREATE TABLE IF NOT EXISTS karta_private (
  work INTEGER NOT NULL, value TEXT NOT NULL, stand_in TEXT NOT NULL,
  PRIMARY KEY (work, value), UNIQUE (work, stand_in)) WITHOUT ROWID;
-- People to forget, until all their work has ended. Newer events and actions are not meant.
CREATE TABLE IF NOT EXISTS karta_forget (
  person TEXT PRIMARY KEY, event INTEGER NOT NULL, action INTEGER NOT NULL) WITHOUT ROWID;
-- Changes of tables in other databases, until they are known to be saved there.
CREATE TABLE IF NOT EXISTS karta_outside (
  address TEXT NOT NULL, seq INTEGER NOT NULL, change TEXT NOT NULL,
  PRIMARY KEY (address, seq)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS karta_reports (
  id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, agent TEXT NOT NULL,
  -- `log` rows are for finding out what happened. Nobody needs to act on them
  log INTEGER NOT NULL, text TEXT NOT NULL);
";

/// The tables of the first layout, which had no prefix.
const FIRST: [&str; 12] = [
    "meta", "programs", "shapes", "events", "agents", "work", "thinks", "usage", "actions",
    "places", "data", "reports",
];

/// Makes the tables, or changes an older file over. Runs inside the caller's transaction, so
/// a file is never left halfway.
pub fn prepare(tx: &Connection) -> Result<(), EngineError> {
    let old = has_table(tx, "meta")? && !has_table(tx, "karta_meta")?;
    if old {
        let layout: Option<i64> = tx
            .query_row("SELECT value FROM meta WHERE name = 'layout'", [], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(other) = layout.filter(|l| *l != 1) {
            return Err(too_new(other));
        }
        rename_first(tx)?;
        set_meta(tx, "layout", LAYOUT)?;
    }
    tx.execute_batch(SCHEMA)?;
    crate::records::upgrade::move_records(tx)?;
    match meta(tx, "layout")? {
        None => set_meta(tx, "layout", LAYOUT)?,
        Some(LAYOUT) => {}
        Some(other) => return Err(too_new(other)),
    }
    Ok(())
}

fn too_new(layout: i64) -> EngineError {
    EngineError::Other(format!(
        "this file has layout {layout}, and this version of karta needs {LAYOUT}"
    ))
}

pub fn has_table(conn: &Connection, name: &str) -> Result<bool, rusqlite::Error> {
    conn.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table'
         AND name = ?1 COLLATE NOCASE)",
    )?
    .query_row([name], |r| r.get(0))
}

fn rename_first(tx: &Connection) -> Result<(), EngineError> {
    let mut stmt =
        tx.prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL")?;
    let indexes: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for name in indexes {
        tx.execute_batch(&format!("DROP INDEX \"{name}\""))?;
    }
    for name in FIRST {
        // A very old file may lack a table that came later.
        if has_table(tx, name)? {
            tx.execute_batch(&format!("ALTER TABLE {name} RENAME TO karta_{name}"))?;
        }
    }
    Ok(())
}
