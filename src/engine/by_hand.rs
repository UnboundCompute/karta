//! Changes that somebody makes to a file while no engine runs on it. They are saved at once.
//! What follows from them, such as sending an answer on, happens in the next run.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use rusqlite::{Connection, OptionalExtension, params};

use super::{Engine, Library, Res};
use crate::adapters::{Clock, SystemClock};
use crate::program::Program;
use crate::records::outside::Outsides;
use crate::settings::Settings;
use crate::store::{self, EngineError, unjson};
use crate::work::{Change, Desk, Spot};

/// Something that is asked of a flow from outside.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Flow(i64, Change),
    /// A question, and the words that answer it.
    Answer(i64, String),
}

/// What came of it, if it was possible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Did {
    Now,
    /// It is saved, and is the first thing that the next run does.
    AtStart,
}

/// Only for the owner whose number was read before. If an engine has started since then, this
/// is refused with `NotOwner`, and the engine must be asked.
pub fn by_hand(path: &Path, owner: i64, ask: &Ask) -> Res<Result<Did, String>> {
    let conn = store::connect(path, true)?;
    store::begin(&conn, owner)?;
    // Closing the connection undoes whatever is not committed.
    let done = match ask {
        Ask::Flow(id, Change::Cancel) => cancel_later(&conn, *id)?.map(|()| Did::AtStart),
        ask => direct(&conn, ask)?.map(|()| Did::Now),
    };
    if done.is_ok() {
        conn.execute_batch("COMMIT")?;
    }
    Ok(done)
}

fn direct(conn: &Connection, ask: &Ask) -> Res<Result<(), String>> {
    let newest: String = conn.query_row(
        "SELECT code FROM karta_programs ORDER BY rowid DESC LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    let newest: Program = unjson(&newest)?;
    let mut settings = Settings::default();
    if let Some(zone) = store::kept_zone(conn)? {
        settings.time_zone = zone;
    }
    let desk = Desk {
        tx: conn,
        programs: &Library::default(),
        newest: &newest,
        outside: &Outsides::default(),
        now: SystemClock.now(),
        stop: &AtomicBool::new(false),
        settings: &settings,
        spot: &Spot::default(),
    };
    match ask {
        Ask::Flow(id, change) => desk.change_flow(*id, change),
        Ask::Answer(id, text) => desk.answer_question(*id, text),
    }
}

/// Taking back and telling people need the program with its settings, so only the wish is
/// saved here.
fn cancel_later(conn: &Connection, id: i64) -> Res<Result<(), String>> {
    let state: Option<String> = conn
        .query_row("SELECT state FROM karta_flows WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(match state.as_deref() {
        None => Err(format!("There is no flow {id}")),
        Some("open" | "paused" | "gone") => {
            conn.execute(
                "INSERT OR REPLACE INTO karta_meta VALUES (?1, ?2)",
                params![format!("{CANCEL}{id}"), id],
            )?;
            Ok(())
        }
        Some(state) => Err(format!("Flow {id} is {state} and cannot be cancelled")),
    })
}

const CANCEL: &str = "cancel flow ";

/// The flows that the next run cancels before it does anything else.
pub fn to_cancel(conn: &Connection) -> Res<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT value FROM karta_meta WHERE substr(name, 1, length(?1)) = ?1 ORDER BY value",
    )?;
    let all = stmt.query_map([CANCEL], |r| r.get(0))?;
    Ok(all.collect::<Result<_, _>>()?)
}

impl Engine {
    pub(super) fn cancel_waiting(&self) -> Res<()> {
        for id in to_cancel(&self.conn)? {
            // One that has ended since then has nothing left to cancel.
            let _ = self.change_flow(id, &Change::Cancel)?;
            self.write("a cancel that was asked for", |desk| {
                desk.tx.execute(
                    "DELETE FROM karta_meta WHERE name = ?1",
                    [format!("{CANCEL}{id}")],
                )?;
                Ok::<_, EngineError>(())
            })?;
        }
        Ok(())
    }
}
