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
  -- told until the turn that tells it has ended, new, cases, stray, moved, deliver, held or done
  stage TEXT NOT NULL, outcome TEXT,
  agent INTEGER, program TEXT, step INTEGER NOT NULL DEFAULT 0,
  tries INTEGER NOT NULL DEFAULT 0, handled INTEGER NOT NULL DEFAULT 0,
  failed INTEGER NOT NULL DEFAULT 0,
  -- a case that was moved aside
  frame TEXT);
CREATE INDEX IF NOT EXISTS karta_events_at ON karta_events(at);
CREATE INDEX IF NOT EXISTS karta_events_open ON karta_events(stage, seq) WHERE stage <> 'done';
CREATE TABLE IF NOT EXISTS karta_agents (
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, key TEXT NOT NULL,
  start TEXT NOT NULL, starter TEXT NOT NULL, at INTEGER NOT NULL, UNIQUE (kind, key));
CREATE TABLE IF NOT EXISTS karta_work (
  id INTEGER PRIMARY KEY AUTOINCREMENT, agent INTEGER NOT NULL,
  -- the name that queues, and the same without its key
  name TEXT NOT NULL, base TEXT NOT NULL,
  is_on INTEGER NOT NULL, place INTEGER NOT NULL, policy TEXT NOT NULL, program TEXT NOT NULL,
  -- queued, held, ready, moved, thinking, acting, branching, recovering, waiting, asking, woken,
  -- or ended: done, failed, cancelled, dropped, merged
  state TEXT NOT NULL,
  event INTEGER, turn INTEGER NOT NULL, by_case INTEGER NOT NULL,
  inputs TEXT NOT NULL, frame TEXT,
  -- turns run since it started or last woke
  turns INTEGER NOT NULL DEFAULT 0, until INTEGER, think INTEGER, action INTEGER,
  -- the work that a branch belongs to, its place, and how it ended
  parent INTEGER, branch INTEGER, result TEXT);
CREATE INDEX IF NOT EXISTS karta_work_state ON karta_work(state, id);
CREATE INDEX IF NOT EXISTS karta_work_event ON karta_work(event);
CREATE INDEX IF NOT EXISTS karta_work_name ON karta_work(agent, name, state);
CREATE TABLE IF NOT EXISTS karta_thinks (
  id INTEGER PRIMARY KEY AUTOINCREMENT, work INTEGER NOT NULL, model TEXT NOT NULL,
  request TEXT NOT NULL,
  -- asked, tools while it uses some, answered or dropped
  state TEXT NOT NULL, answer TEXT, agent INTEGER, event INTEGER);
CREATE INDEX IF NOT EXISTS karta_thinks_open ON karta_thinks(id) WHERE state = 'asked';
CREATE INDEX IF NOT EXISTS karta_thinks_work ON karta_thinks(work);
-- What each AI call used, also one whose answer came too late. A call that a crash cut off
-- may have been paid for too, but nobody was there to hear how much it used.
CREATE TABLE IF NOT EXISTS karta_usage (
  think INTEGER NOT NULL, model TEXT NOT NULL, at INTEGER NOT NULL,
  input INTEGER NOT NULL, output INTEGER NOT NULL, cost INTEGER);
CREATE TABLE IF NOT EXISTS karta_actions (
  id INTEGER PRIMARY KEY AUTOINCREMENT, key TEXT NOT NULL UNIQUE,
  agent INTEGER NOT NULL, work INTEGER, turn INTEGER NOT NULL, event INTEGER,
  by_case INTEGER NOT NULL, action TEXT NOT NULL, inputs TEXT NOT NULL, bytes BLOB NOT NULL,
  -- does its work use the result
  read INTEGER NOT NULL,
  -- kept until its case has worked, held, asked, sending, recovering, or ended: done, failed, unknown, blocked, cancelled
  state TEXT NOT NULL, result TEXT,
  attempts INTEGER NOT NULL DEFAULT 0, until INTEGER, next INTEGER,
  -- never send again, because its work was cancelled
  stop INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS karta_actions_open ON karta_actions(state, agent)
  WHERE state IN ('asked','sending','recovering');
CREATE INDEX IF NOT EXISTS karta_actions_work ON karta_actions(work);
CREATE INDEX IF NOT EXISTS karta_actions_event ON karta_actions(event);
-- What only the actions written in Karta have, and the built-in ones that run like them.
CREATE TABLE IF NOT EXISTS karta_action_code (
  action INTEGER PRIMARY KEY,
  -- the version whose code it runs
  program TEXT NOT NULL,
  -- ready once the action is done and can be undone, after if that is to happen as soon as
  -- its result is known. Then as for actions: asked, sending, recovering, done, failed, unknown
  undo TEXT, undo_key TEXT, undo_order INTEGER,
  undo_tries INTEGER NOT NULL DEFAULT 0, undo_until INTEGER, undo_next INTEGER);
CREATE INDEX IF NOT EXISTS karta_action_code_open ON karta_action_code(undo, undo_order)
  WHERE undo IN ('asked','sending','recovering');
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
-- How to take back changes that are saved but not final. See `turn/undo.rs`.
CREATE TABLE IF NOT EXISTS karta_undo (
  owner INTEGER NOT NULL, n INTEGER NOT NULL, what TEXT NOT NULL,
  PRIMARY KEY (owner, n)) WITHOUT ROWID;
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

/// What was added to tables that older files have already.
const ADDED: [(&str, &str, &str); 31] = [
    ("karta_events", "frame", "TEXT"),
    // the agent that another one told this, in which turn, and how many questions led to it
    ("karta_events", "target", "TEXT"),
    ("karta_events", "turn", "INTEGER"),
    ("karta_events", "depth", "INTEGER"),
    ("karta_work", "parent", "INTEGER"),
    ("karta_work", "branch", "INTEGER"),
    ("karta_work", "result", "TEXT"),
    // 1 for a row that is a `cleanup`, 2 for work whose `cleanup` has a row
    ("karta_work", "cleanup", "INTEGER"),
    // when work that no event started was seen to be over
    ("karta_work", "over", "INTEGER"),
    ("karta_thinks", "agent", "INTEGER"),
    ("karta_thinks", "event", "INTEGER"),
    ("karta_usage", "cost", "INTEGER"),
    ("karta_work", "flow", "INTEGER"),
    // The flow that waits with its messages, or the number of other work below zero.
    ("karta_actions", "flow", "INTEGER"),
    // The AI call that says what the message belongs to.
    ("karta_events", "think", "INTEGER"),
    // After how many rounds in a row it has got nowhere with its moves.
    ("karta_thinks", "refused", "INTEGER NOT NULL DEFAULT 0"),
    ("karta_calls", "is_move", "INTEGER NOT NULL DEFAULT 0"),
    ("karta_calls", "is_quiet", "INTEGER NOT NULL DEFAULT 0"),
    // Counts up as cases are used. The highest one of a person is the case in use.
    ("karta_flows", "used", "INTEGER NOT NULL DEFAULT 0"),
    // The flow of the case around this one.
    ("karta_flows", "outer", "INTEGER"),
    // When something last happened in it, and when its next time comes.
    ("karta_flows", "since", "INTEGER"),
    ("karta_flows", "due", "INTEGER"),
    // After how long it closes, how it reminds people, and how often it has done that.
    ("karta_flows", "remember", "INTEGER"),
    ("karta_flows", "remind", "TEXT"),
    ("karta_flows", "reminded", "INTEGER NOT NULL DEFAULT 0"),
    // Not a question: it waits for a message (1), or for a case inside the case (2).
    ("karta_questions", "talk", "INTEGER NOT NULL DEFAULT 0"),
    // Its number in the last list of open questions, and the message that led to the list.
    ("karta_asked", "place", "INTEGER"),
    ("karta_asked", "heard", "INTEGER"),
    // Who may still take back what this work, begun with `do`, has done. As in `karta_undo`.
    ("karta_work", "kept_by", "INTEGER"),
    // Counts up as actions are done, and the work that took the action back.
    ("karta_action_code", "done_order", "INTEGER"),
    ("karta_action_code", "undo_for", "INTEGER"),
];

/// Indexes that use the added columns.
const INDEXES: &str = "
CREATE INDEX IF NOT EXISTS karta_work_moved ON karta_work(agent) WHERE state = 'moved';
CREATE INDEX IF NOT EXISTS karta_events_moved ON karta_events(agent) WHERE stage = 'moved';
CREATE INDEX IF NOT EXISTS karta_flows_due ON karta_flows(due)
  WHERE state = 'open' AND due IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_flows_outer ON karta_flows(outer) WHERE outer IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_flows_event ON karta_flows(event) WHERE outer IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_thinks_event ON karta_thinks(event);
CREATE INDEX IF NOT EXISTS karta_work_over ON karta_work(over) WHERE over IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_work_alone ON karta_work(id) WHERE event IS NULL AND over IS NULL;
CREATE INDEX IF NOT EXISTS karta_work_parent ON karta_work(parent, state)
  WHERE parent IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_actions_flow ON karta_actions(flow) WHERE flow IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_action_code_done ON karta_action_code(done_order)
  WHERE done_order IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_action_code_order ON karta_action_code(undo_order)
  WHERE undo_order IS NOT NULL;
CREATE INDEX IF NOT EXISTS karta_action_code_for ON karta_action_code(undo_for)
  WHERE undo_for IS NOT NULL;
";

/// The tables of the first layout, which had no prefix, and their names of today.
const FIRST: [(&str, &str); 14] = [
    ("meta", "karta_meta"),
    ("programs", "karta_programs"),
    ("shapes", "karta_shapes"),
    ("events", "karta_events"),
    ("agents", "karta_agents"),
    ("work", "karta_work"),
    ("thinks", "karta_thinks"),
    ("usage", "karta_usage"),
    ("actions", "karta_actions"),
    ("outside", "karta_action_code"),
    ("places", "karta_places"),
    ("data", "karta_data"),
    ("undo", "karta_undo"),
    ("reports", "karta_reports"),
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
    tx.execute_batch(crate::ai::SCHEMA)?;
    tx.execute_batch(crate::work::SCHEMA)?;
    tx.execute_batch(crate::work::QUESTIONS)?;
    tx.execute_batch(crate::work::wait::SCHEMA)?;
    tx.execute_batch(crate::work::asks::SCHEMA)?;
    tx.execute_batch(crate::work::every::SCHEMA)?;
    tx.execute_batch(crate::work::whenever::SCHEMA)?;
    add_columns(tx)?;
    tx.execute_batch(INDEXES)?;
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
    for (old, new) in FIRST {
        // A very old file may lack a table that came later.
        if has_table(tx, old)? {
            tx.execute_batch(&format!("ALTER TABLE {old} RENAME TO {new}"))?;
        }
    }
    Ok(())
}

fn add_columns(tx: &Connection) -> Result<(), EngineError> {
    for (table, column, kind) in ADDED {
        let there: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, column],
            |r| r.get(0),
        )?;
        if !there {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
        }
    }
    Ok(())
}
