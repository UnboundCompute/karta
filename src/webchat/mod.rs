//! The chat service behind the local chat page. It keeps people and messages in a file of its
//! own, next to the one of the engine.
//!
//! Saving is what makes every promise here true. A message to a person is delivered by saving
//! it under the key of its action, and the key is unique, so a second send with that key
//! changes nothing, in this run or any later one. A typed message is saved with its ID before
//! the page hears that it was accepted, and is marked only after the engine has saved it too.
//! What is not marked is handed over again with the same ID, which the engine recognises.
//!
//! Waiting for the disk takes most of the time, so writes that arrive while another one is
//! being saved are saved together. Each caller still hears back only once its own is saved.

mod engine;
mod files;
mod group;
mod live;
mod names;
mod pages;

pub use files::MOST_FILES;
pub use names::{MAX_NAME, clean_name, names};
pub use pages::{Message, Messages, Person};

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::adapters::{Attached, Clock, SystemClock, lock};
use crate::engine::Hook;
use crate::store::{EngineError, has_table, set_meta};
use group::Job;
use names::same;

type Res<T> = Result<T, EngineError>;

pub const MAX_TEXT: usize = 8000;
const MAX_PEOPLE: i64 = 500;

/// Used when nobody is named and the file is new.
const SAMPLE_PEOPLE: [&str; 2] = ["Alex", "Sam"];

const LAYOUT: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS karta_meta (name TEXT PRIMARY KEY, value) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS karta_people (
  id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE,
  -- the name without what the eye does not tell apart
  same TEXT NOT NULL,
  -- 0 for a name that an agent wrote to, but that nobody here uses
  member INTEGER NOT NULL,
  -- the last message that was looked at
  seen INTEGER NOT NULL DEFAULT 0,
  -- the last message from before the person was forgotten, if some are still there
  gone INTEGER);
CREATE TABLE IF NOT EXISTS karta_messages (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, person INTEGER NOT NULL,
  -- was it typed by the person
  mine INTEGER NOT NULL,
  text TEXT NOT NULL, at INTEGER NOT NULL,
  -- typed: the ID of the event, and the ID the page gave it
  event TEXT UNIQUE, client TEXT UNIQUE,
  -- from an agent: the key of the action
  action TEXT UNIQUE,
  -- the message that this one quotes, of the same person
  about INTEGER,
  taken INTEGER NOT NULL DEFAULT 1);
CREATE INDEX IF NOT EXISTS karta_messages_person ON karta_messages(person, seq);
CREATE INDEX IF NOT EXISTS karta_messages_open ON karta_messages(seq) WHERE taken = 0;
";

/// Why the page was told no.
#[derive(Debug)]
pub enum No {
    /// What was sent is wrong, and sending it again will not help.
    Wrong(String),
    /// It clashes with something that is there.
    Clash(String),
    Broken(EngineError),
}

impl<E: Into<EngineError>> From<E> for No {
    fn from(e: E) -> No {
        No::Broken(e.into())
    }
}

pub struct WebChat {
    conn: Mutex<Connection>,
    /// For reading, so that the page does not wait while something is being saved. It sees
    /// only what is saved.
    reader: Mutex<Connection>,
    jobs: Mutex<VecDeque<Job>>,
    live: live::Live,
    hook: Option<Hook>,
    /// Is there something to hand over, and should handing over end?
    open: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl WebChat {
    /// Opens the file. The given people are added to those who are in it already.
    pub fn open(
        path: &Path,
        people: Option<&[String]>,
        full_sync: bool,
        hook: Option<Hook>,
    ) -> Result<WebChat, No> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        if full_sync {
            conn.pragma_update(None, "fullfsync", true)?;
            conn.pragma_update(None, "checkpoint_fullfsync", true)?;
        }
        let tx = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)?;
        // Older files have the same tables without the prefix.
        for name in ["meta", "people", "messages"] {
            if has_table(&tx, name)? && !has_table(&tx, &format!("karta_{name}"))? {
                tx.execute_batch(&format!("ALTER TABLE {name} RENAME TO karta_{name}"))?;
            }
        }
        tx.execute_batch(
            "DROP INDEX IF EXISTS messages_person; DROP INDEX IF EXISTS messages_open;",
        )?;
        tx.execute_batch(SCHEMA)?;
        tx.execute_batch(files::SCHEMA)?;
        let quotes = "SELECT EXISTS (SELECT 1 FROM pragma_table_info('karta_messages')
                      WHERE name = 'about')";
        if !tx.query_row(quotes, [], |r| r.get::<_, bool>(0))? {
            tx.execute_batch("ALTER TABLE karta_messages ADD COLUMN about INTEGER")?;
        }
        let gone: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('karta_people') WHERE name = 'gone')",
            [],
            |r| r.get(0),
        )?;
        if !gone {
            tx.execute_batch("ALTER TABLE karta_people ADD COLUMN gone INTEGER")?;
        }
        match crate::store::meta(&tx, "layout")? {
            None => set_meta(&tx, "layout", LAYOUT)?,
            Some(LAYOUT) => {}
            Some(other) => {
                return Err(No::Wrong(format!(
                    "this file has layout {other}, and this version of karta needs {LAYOUT}"
                )));
            }
        }
        let known: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM karta_people WHERE member)",
            [],
            |r| r.get(0),
        )?;
        match people {
            Some(names) => {
                for name in names {
                    let there: Option<bool> = tx
                        .query_row(
                            "SELECT member FROM karta_people WHERE name = ?1",
                            [name],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if there != Some(true) {
                        add(&tx, name)?;
                    }
                }
            }
            None if !known => {
                for name in SAMPLE_PEOPLE {
                    add(&tx, name)?;
                }
            }
            None => {}
        }
        tx.commit()?;
        Ok(WebChat {
            conn: Mutex::new(conn),
            reader: Mutex::new(crate::store::read_only(path)?),
            jobs: Mutex::default(),
            live: live::Live::default(),
            hook,
            open: Mutex::new((true, false)),
            changed: Condvar::new(),
        })
    }

    fn hook(&self, what: &str) {
        if let Some(h) = &self.hook {
            h(what);
        }
    }

    /// Adds a person, or opens the chat of a name that an agent wrote to before.
    pub fn add_person(&self, raw: &str) -> Result<i64, No> {
        let name = clean_name(raw).map_err(No::Wrong)?;
        self.write("a person", move |tx| add(tx, &name))
    }

    /// Saves a typed message. Gives its number, which is the same if the page sends it again.
    pub fn accept(&self, person: i64, client: &str, text: &str) -> Result<i64, No> {
        self.reply(person, client, text, None, Vec::new())
    }

    /// The same for a message that quotes another one in the same chat, given by its number,
    /// or that has files.
    pub fn reply(
        &self,
        person: i64,
        client: &str,
        text: &str,
        about: Option<i64>,
        attached: Vec<Attached>,
    ) -> Result<i64, No> {
        let fits = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if !(8..=64).contains(&client.len()) || !client.chars().all(fits) {
            return Err(No::Wrong("The ID of the message is wrong".into()));
        }
        let text = text.replace("\r\n", "\n");
        files::check(&attached)?;
        if text.trim().is_empty() && attached.is_empty() {
            return Err(No::Wrong("The message is empty".into()));
        }
        if text.chars().count() > MAX_TEXT {
            return Err(No::Wrong(format!(
                "A message can have at most {MAX_TEXT} characters"
            )));
        }
        let client = client.to_string();
        let seq = self.write("a typed message", move |tx| {
            type Old = (i64, i64, String, Option<i64>);
            let old: Option<Old> = tx
                .prepare_cached(
                    "SELECT seq, person, text, about FROM karta_messages WHERE client = ?1",
                )?
                .query_row([&client], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?;
            if let Some((seq, who, what, quoted)) = old {
                let same = who == person && what == text && quoted == about;
                if same && files::are_of(tx, seq, &attached)? {
                    return Ok(seq);
                }
                return Err(No::Clash("This ID was used for a different message".into()));
            }
            let member: Option<bool> = tx
                .prepare_cached("SELECT member FROM karta_people WHERE id = ?1")?
                .query_row([person], |r| r.get(0))
                .optional()?;
            if member != Some(true) {
                return Err(No::Wrong("This person is not in the list".into()));
            }
            if let Some(about) = about {
                let there: bool = tx
                    .prepare_cached(
                        "SELECT EXISTS (SELECT 1 FROM karta_messages WHERE seq = ?1 AND person = ?2)",
                    )?
                    .query_row([about, person], |r| r.get(0))?;
                if !there {
                    return Err(No::Wrong("The quoted message is not in this chat".into()));
                }
            }
            // Random, and not the number of the row: if this file is deleted and the one of
            // the engine is not, a new message must never look like an old one.
            tx.prepare_cached(
                "INSERT INTO karta_messages (person, mine, text, at, event, client, about, taken)
                 VALUES (?1, 1, ?2, ?3, 'web-' || lower(hex(randomblob(16))), ?4, ?5, 0)",
            )?
            .execute(params![person, text, SystemClock.now(), client, about])?;
            let seq = tx.last_insert_rowid();
            files::save(tx, seq, &attached)?;
            tx.prepare_cached("UPDATE karta_people SET seen = ?2 WHERE id = ?1")?
                .execute([person, seq])?;
            clear(tx)?;
            Ok(seq)
        })?;
        lock(&self.open).0 = true;
        self.changed.notify_all();
        Ok(seq)
    }

    pub fn seen(&self, person: i64, upto: i64) -> Result<(), No> {
        self.write("what was seen", move |tx| {
            // Never past the last message, or later ones would count as seen.
            tx.prepare_cached(
                "UPDATE karta_people SET seen = MAX(seen, MIN(?2, (SELECT COALESCE(MAX(seq), 0)
                   FROM karta_messages WHERE person = ?1))) WHERE id = ?1",
            )?
            .execute([person, upto])?;
            clear(tx)
        })
    }
}

/// Deletes what is left of forgotten people, as far as they have read it.
fn clear(tx: &Connection) -> Result<(), No> {
    let deleted = tx
        .prepare_cached(
            "DELETE FROM karta_messages WHERE taken <> 0
           AND person IN (SELECT id FROM karta_people WHERE gone IS NOT NULL) AND EXISTS (
           SELECT 1 FROM karta_people p WHERE p.id = person AND seq <= p.gone
             AND (mine OR seq <= p.seen))",
        )?
        .execute([])?;
    if deleted > 0 {
        tx.prepare_cached(
            "DELETE FROM karta_attached WHERE message NOT IN (SELECT seq FROM karta_messages)",
        )?
        .execute([])?;
    }
    const OVER: &str = "gone IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM karta_messages m WHERE m.person = karta_people.id AND m.seq <= gone)";
    tx.prepare_cached(&format!(
        "DELETE FROM karta_people WHERE {OVER} AND NOT member
           AND id NOT IN (SELECT person FROM karta_messages)"
    ))?
    .execute([])?;
    tx.prepare_cached(&format!("UPDATE karta_people SET gone = NULL WHERE {OVER}"))?
        .execute([])?;
    Ok(())
}

fn add(tx: &Connection, name: &str) -> Result<i64, No> {
    let twin: Option<String> = tx
        .prepare_cached("SELECT name FROM karta_people WHERE member AND same = ?1")?
        .query_row([same(name)], |r| r.get(0))
        .optional()?;
    if let Some(twin) = twin {
        return Err(No::Clash(format!("{twin} is in the list already")));
    }
    enter(tx, name, true)
}

fn enter(tx: &Connection, name: &str, member: bool) -> Result<i64, No> {
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM karta_people", [], |r| r.get(0))?;
    let found: Option<i64> = tx
        .prepare_cached("SELECT id FROM karta_people WHERE name = ?1")?
        .query_row([name], |r| r.get(0))
        .optional()?;
    if let Some(id) = found {
        if member {
            tx.prepare_cached("UPDATE karta_people SET member = 1 WHERE id = ?1")?
                .execute([id])?;
        }
        return Ok(id);
    }
    if n >= MAX_PEOPLE {
        return Err(No::Wrong(format!(
            "The list is full, with {MAX_PEOPLE} names"
        )));
    }
    tx.prepare_cached("INSERT INTO karta_people (name, same, member) VALUES (?1, ?2, ?3)")?
        .execute(params![name, same(name), member])?;
    Ok(tx.last_insert_rowid())
}
