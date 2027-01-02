//! The one SQLite file that holds everything.
//!
//! Every write goes through `begin`, which takes the write lock and then checks that this
//! engine still owns the file. An engine that opened the file later has a higher number, so
//! an older one that wakes up again is refused before it can change anything.

mod layout;

pub use layout::{has_table, prepare};
pub use rusqlite::Connection;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use std::path::Path;
use std::time::Duration;

use crate::records::cells;

#[derive(Debug)]
pub enum EngineError {
    /// Another engine has taken over this file.
    NotOwner,
    Db(rusqlite::Error),
    Other(String),
    /// Long code was ended because the engine stops. Not a fault.
    Stopped,
    /// The step waits for a slow database, and runs again from its start. Not a fault.
    Aside,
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
            EngineError::Aside => write!(f, "another database has not answered yet"),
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

/// Opens the file and takes it over. Gives the connection and this owner's number.
///
/// `full_sync` asks the disk itself to finish each write, which protects against loss of
/// power. Without it a commit still survives the death of the process.
///
/// `commands` says where the new owner takes commands.
pub fn open(
    path: &Path,
    full_sync: bool,
    commands: Option<&str>,
) -> Result<(Connection, i64), EngineError> {
    let conn = connect(path, full_sync)?;
    let tx = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)?;
    prepare(&tx)?;
    let owner = take_over(&tx)?;
    if let Some(place) = commands {
        tx.execute("INSERT INTO karta_meta VALUES ('commands', ?1)", [place])?;
    }
    tx.commit()?;
    Ok((conn, owner))
}

/// Opens the file to write, and changes nothing in it yet.
pub fn connect(path: &Path, full_sync: bool) -> Result<Connection, EngineError> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.create_collation(cells::NUMBERS, cells::in_order)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    // What is deleted must not stay in the unused parts of the file.
    conn.pragma_update(None, "secure_delete", true)?;
    conn.set_prepared_statement_cache_capacity(256);
    if full_sync {
        conn.pragma_update(None, "fullfsync", true)?;
        conn.pragma_update(None, "checkpoint_fullfsync", true)?;
    }
    Ok(conn)
}

/// From here on no older engine can write. Gives the number of the new owner.
pub fn take_over(tx: &Connection) -> Result<i64, EngineError> {
    let owner = meta(tx, "owner")?.unwrap_or(0) + 1;
    set_meta(tx, "owner", owner)?;
    // The old one takes no more commands.
    tx.execute("DELETE FROM karta_meta WHERE name = 'commands'", [])?;
    Ok(owner)
}

/// Opens the file without taking it over.
pub fn read_only(path: &Path) -> Result<Connection, EngineError> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.create_collation(cells::NUMBERS, cells::in_order)?;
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
    conn.prepare_cached("SELECT value FROM karta_meta WHERE name = ?1")?
        .query_row([name], |r| r.get(0))
        .optional()
}

pub fn set_meta(conn: &Connection, name: &str, value: i64) -> Result<(), rusqlite::Error> {
    conn.prepare_cached("INSERT OR REPLACE INTO karta_meta VALUES (?1, ?2)")?
        .execute(params![name, value])
        .map(drop)
}

const ZONE: &str = "time zone";

/// Keeps the time zone of the settings for commands that come while no program runs, which
/// know only the file.
pub fn keep_zone(conn: &Connection, name: &str) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT OR REPLACE INTO karta_meta VALUES (?1, ?2)",
        params![ZONE, name],
    )
    .map(drop)
}

pub fn kept_zone(conn: &Connection) -> Result<Option<String>, rusqlite::Error> {
    conn.query_row(
        "SELECT value FROM karta_meta WHERE name = ?1",
        [ZONE],
        |r| r.get(0),
    )
    .optional()
}

/// A number that no other file has. Given to a file when it is first used.
pub fn file_number(conn: &Connection) -> Result<i64, EngineError> {
    if let Some(n) = meta(conn, "file")? {
        return Ok(n);
    }
    let mut bytes = [0; 8];
    aws_lc_rs::rand::fill(&mut bytes)
        .map_err(|_| EngineError::Other("there are no random numbers".into()))?;
    let n = i64::from_le_bytes(bytes);
    set_meta(conn, "file", n)?;
    Ok(n)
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
    conn.prepare_cached("INSERT INTO karta_reports (at, agent, log, text) VALUES (?1, ?2, ?3, ?4)")?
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
