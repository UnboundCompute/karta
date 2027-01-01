//! The chat service behind the local chat page. It keeps people and messages in a file of its
//! own, next to the one of the engine.
//!
//! Saving is what makes every promise here true. A message to a person is delivered by saving
//! it under the key of its action, and the key is unique, so a second send with that key
//! changes nothing, in this run or any later one. A typed message is saved with its ID before
//! the page hears that it was accepted, and is marked only after the engine has saved it too.
//! What is not marked is handed over again with the same ID, which the engine recognises.

use crate::adapters::{Chat, Clock, Incoming, SendRequest, SendResult, SystemClock, lock};
use crate::diag::is_bidi;
use crate::engine::{Handle, Hook};
use crate::store::{EngineError, set_meta};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::Serialize;
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

type Res<T> = Result<T, EngineError>;

pub const MAX_NAME: usize = 40;
pub const MAX_TEXT: usize = 8000;
const MAX_PEOPLE: i64 = 500;
/// Messages in one answer to the page, and about how many bytes of text.
const PAGE: usize = 50;
const PAGE_BYTES: usize = 512 << 10;
/// Used when nobody is named and the file is new.
const SAMPLE_PEOPLE: [&str; 2] = ["Alex", "Sam"];

const LAYOUT: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS people (
  id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE,
  -- the name without what the eye does not tell apart
  same TEXT NOT NULL,
  -- 0 for a name that an agent wrote to, but that nobody here uses
  member INTEGER NOT NULL,
  -- the last message that was looked at
  seen INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS messages (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, person INTEGER NOT NULL,
  -- was it typed by the person
  mine INTEGER NOT NULL,
  text TEXT NOT NULL, at INTEGER NOT NULL,
  -- typed: the ID of the event, and the ID the page gave it
  event TEXT UNIQUE, client TEXT UNIQUE,
  -- from an agent: the key of the action
  action TEXT UNIQUE,
  taken INTEGER NOT NULL DEFAULT 1);
CREATE INDEX IF NOT EXISTS messages_person ON messages(person, seq);
CREATE INDEX IF NOT EXISTS messages_open ON messages(seq) WHERE taken = 0;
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

#[derive(Serialize)]
pub struct Person {
    pub id: i64,
    pub name: String,
    pub member: bool,
    pub unread: i64,
    pub last: Option<Message>,
}

#[derive(Serialize)]
pub struct Message {
    pub seq: i64,
    pub mine: bool,
    pub text: String,
    pub at: i64,
    /// The ID from the page, so that it can tell which of its messages has arrived.
    pub client: Option<String>,
}

#[derive(Serialize)]
pub struct Messages {
    pub messages: Vec<Message>,
    /// There are more in the direction that was asked for.
    pub more: bool,
}

pub struct WebChat {
    conn: Mutex<Connection>,
    hook: Option<Hook>,
    /// Is there something to hand over, and should handing over end?
    open: Mutex<(bool, bool)>,
    changed: Condvar,
}

/// A name as it is used everywhere: it is the identity of a sender, so two that look the same
/// must not be two people.
pub fn clean_name(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let hidden = |c: char| {
        c.is_control()
            || is_bidi(c)
            || matches!(c, '\u{AD}' | '\u{115F}' | '\u{1160}' | '\u{180E}' | '\u{200B}'
                | '\u{2028}' | '\u{2029}' | '\u{2060}'..='\u{2065}' | '\u{206A}'..='\u{206F}'
                | '\u{2800}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}')
    };
    if raw.contains(hidden) {
        return Err("A name cannot have control characters or other hidden ones".into());
    }
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if same(&name).is_empty() {
        return Err("A name cannot be empty".into());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("A name can have at most {MAX_NAME} characters"));
    }
    Ok(name)
}

fn same(name: &str) -> String {
    // The two joiners are needed in some scripts, but cannot be seen by themselves.
    let seen = name
        .chars()
        .filter(|c| !matches!(c, '\u{200C}' | '\u{200D}'));
    seen.collect::<String>().to_lowercase()
}

/// Reads names with commas between them.
pub fn names(list: &str) -> Result<Vec<String>, String> {
    let mut all: Vec<String> = Vec::new();
    for raw in list.split(',') {
        let name = clean_name(raw)?;
        if all.iter().any(|n| same(n) == same(&name)) {
            return Err(format!("{name} is named twice"));
        }
        all.push(name);
    }
    Ok(all)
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
        tx.execute_batch(SCHEMA)?;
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
            "SELECT EXISTS (SELECT 1 FROM people WHERE member)",
            [],
            |r| r.get(0),
        )?;
        match people {
            Some(names) => {
                for name in names {
                    let there: Option<bool> = tx
                        .query_row("SELECT member FROM people WHERE name = ?1", [name], |r| {
                            r.get(0)
                        })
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

    fn write<T>(&self, what: &str, f: impl FnOnce(&Connection) -> Result<T, No>) -> Result<T, No> {
        let conn = lock(&self.conn);
        let tx = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)?;
        let value = f(&tx)?;
        self.hook(&format!("before saving {what}"));
        tx.commit()?;
        self.hook(&format!("after saving {what}"));
        Ok(value)
    }

    /// Adds a person, or opens the chat of a name that an agent wrote to before.
    pub fn add_person(&self, raw: &str) -> Result<i64, No> {
        let name = clean_name(raw).map_err(No::Wrong)?;
        self.write("a person", |tx| add(tx, &name))
    }

    /// Saves a typed message. Gives its number, which is the same if the page sends it again.
    pub fn accept(&self, person: i64, client: &str, text: &str) -> Result<i64, No> {
        let fits = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if !(8..=64).contains(&client.len()) || !client.chars().all(fits) {
            return Err(No::Wrong("The ID of the message is wrong".into()));
        }
        let text = text.replace("\r\n", "\n");
        if text.trim().is_empty() {
            return Err(No::Wrong("The message is empty".into()));
        }
        if text.chars().count() > MAX_TEXT {
            return Err(No::Wrong(format!(
                "A message can have at most {MAX_TEXT} characters"
            )));
        }
        let seq = self.write("a typed message", |tx| {
            let old: Option<(i64, i64, String)> = tx
                .prepare_cached("SELECT seq, person, text FROM messages WHERE client = ?1")?
                .query_row([client], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            if let Some((seq, who, what)) = old {
                if who == person && what == text {
                    return Ok(seq);
                }
                return Err(No::Clash("This ID was used for a different message".into()));
            }
            let member: Option<bool> = tx
                .prepare_cached("SELECT member FROM people WHERE id = ?1")?
                .query_row([person], |r| r.get(0))
                .optional()?;
            if member != Some(true) {
                return Err(No::Wrong("This person is not in the list".into()));
            }
            // Random, and not the number of the row: if this file is deleted and the one of
            // the engine is not, a new message must never look like an old one.
            tx.prepare_cached(
                "INSERT INTO messages (person, mine, text, at, event, client, taken)
                 VALUES (?1, 1, ?2, ?3, 'web-' || lower(hex(randomblob(16))), ?4, 0)",
            )?
            .execute(params![person, text, SystemClock.now(), client])?;
            let seq = tx.last_insert_rowid();
            tx.prepare_cached("UPDATE people SET seen = ?2 WHERE id = ?1")?
                .execute([person, seq])?;
            Ok(seq)
        })?;
        lock(&self.open).0 = true;
        self.changed.notify_all();
        Ok(seq)
    }

    /// Gives typed messages to the engine, one after the other, until `close` is called or the
    /// engine has stopped. Only one thread may do this, or the order is lost.
    pub fn hand_over(&self, engine: &Handle) -> Res<()> {
        loop {
            let next: Option<String> = lock(&self.conn)
                .prepare_cached("SELECT event FROM messages WHERE taken = 0 ORDER BY seq LIMIT 1")?
                .query_row([], |r| r.get(0))
                .optional()?;
            if lock(&self.open).1 {
                return Ok(());
            }
            if let Some(event) = next.and_then(|id| self.receive(&id)) {
                let id = event.id.clone();
                self.hook("before handing over");
                engine.event(event)?;
                self.hook("after handing over");
                let marked = self.write("that it was taken", |tx| {
                    tx.prepare_cached("UPDATE messages SET taken = 1 WHERE event = ?1")?
                        .execute([&id])?;
                    Ok(())
                });
                if let Err(No::Broken(e)) = marked {
                    return Err(e);
                }
                continue;
            }
            let open = lock(&self.open);
            // Looks again now and then, for what another process saved here while it was
            // being replaced by this one.
            let (mut open, _) = self
                .changed
                .wait_timeout_while(open, Duration::from_secs(2), |o| !o.0 && !o.1)
                .unwrap_or_else(|e| e.into_inner());
            open.0 = false;
        }
    }

    /// Ends `hand_over`. What is not handed over yet waits in the file for the next run.
    pub fn close(&self) {
        lock(&self.open).1 = true;
        self.changed.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        lock(&self.open).1
    }

    pub fn people(&self) -> Res<Vec<Person>> {
        let conn = lock(&self.conn);
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, member, (SELECT COUNT(*) FROM messages m
               WHERE m.person = p.id AND m.seq > p.seen AND NOT m.mine)
             FROM people p ORDER BY id",
        )?;
        let mut last = conn.prepare_cached(
            "SELECT seq, mine, substr(text, 1, 80), at, client FROM messages WHERE person = ?1
             ORDER BY seq DESC LIMIT 1",
        )?;
        let people = stmt.query_map([], |r| {
            let id = r.get(0)?;
            Ok(Person {
                id,
                name: r.get(1)?,
                member: r.get(2)?,
                unread: r.get(3)?,
                last: last.query_row([id], message).optional()?,
            })
        })?;
        Ok(people.collect::<Result<_, _>>()?)
    }

    /// The messages of one person after the given one, oldest first.
    pub fn after(&self, person: i64, seq: i64) -> Res<Messages> {
        self.page(
            person,
            seq,
            "SELECT seq, mine, text, at, client FROM messages WHERE person = ?1 AND seq > ?2
             ORDER BY seq",
        )
    }

    /// The last messages of one person before the given one, oldest first.
    pub fn before(&self, person: i64, seq: i64) -> Res<Messages> {
        let mut page = self.page(
            person,
            seq,
            "SELECT seq, mine, text, at, client FROM messages WHERE person = ?1 AND seq < ?2
             ORDER BY seq DESC",
        )?;
        page.messages.reverse();
        Ok(page)
    }

    fn page(&self, person: i64, seq: i64, sql: &str) -> Res<Messages> {
        let conn = lock(&self.conn);
        let mut stmt = conn.prepare_cached(sql)?;
        let mut rows = stmt.query([person, seq])?;
        let (mut messages, mut bytes) = (Vec::new(), 0);
        while let Some(r) = rows.next()? {
            if messages.len() == PAGE || bytes > PAGE_BYTES {
                return Ok(Messages {
                    messages,
                    more: true,
                });
            }
            let m = message(r)?;
            bytes += m.text.len();
            messages.push(m);
        }
        Ok(Messages {
            messages,
            more: false,
        })
    }

    pub fn seen(&self, person: i64, upto: i64) -> Result<(), No> {
        self.write("what was seen", |tx| {
            // Never past the last message, or later ones would count as seen.
            tx.prepare_cached(
                "UPDATE people SET seen = MAX(seen, MIN(?2, (SELECT COALESCE(MAX(seq), 0)
                   FROM messages WHERE person = ?1))) WHERE id = ?1",
            )?
            .execute([person, upto])?;
            Ok(())
        })
    }

    /// Puts the words of a message where the engine only names its ID.
    pub fn explain(&self, report: &str) -> Res<String> {
        const ID: usize = "web-".len() + 32;
        let Some(start) = report.find("web-") else {
            return Ok(report.into());
        };
        let Some(id) = report.get(start..start + ID) else {
            return Ok(report.into());
        };
        let text: Option<String> = lock(&self.conn)
            .prepare_cached("SELECT substr(text, 1, 61) FROM messages WHERE event = ?1")?
            .query_row([id], |r| r.get(0))
            .optional()?;
        Ok(match text {
            Some(text) => {
                let short: String = text.chars().take(60).collect();
                let more = if short.len() < text.len() { "..." } else { "" };
                report.replacen(id, &format!("\"{short}{more}\""), 1)
            }
            None => report.into(),
        })
    }
}

fn message(r: &Row) -> Result<Message, rusqlite::Error> {
    Ok(Message {
        seq: r.get(0)?,
        mine: r.get(1)?,
        text: r.get(2)?,
        at: r.get(3)?,
        client: r.get(4)?,
    })
}

fn add(tx: &Connection, name: &str) -> Result<i64, No> {
    let twin: Option<String> = tx
        .prepare_cached("SELECT name FROM people WHERE member AND same = ?1")?
        .query_row([same(name)], |r| r.get(0))
        .optional()?;
    if let Some(twin) = twin {
        return Err(No::Clash(format!("{twin} is in the list already")));
    }
    enter(tx, name, true)
}

fn enter(tx: &Connection, name: &str, member: bool) -> Result<i64, No> {
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM people", [], |r| r.get(0))?;
    let found: Option<i64> = tx
        .prepare_cached("SELECT id FROM people WHERE name = ?1")?
        .query_row([name], |r| r.get(0))
        .optional()?;
    if let Some(id) = found {
        if member {
            tx.prepare_cached("UPDATE people SET member = 1 WHERE id = ?1")?
                .execute([id])?;
        }
        return Ok(id);
    }
    if n >= MAX_PEOPLE {
        return Err(No::Wrong(format!(
            "The list is full, with {MAX_PEOPLE} names"
        )));
    }
    tx.prepare_cached("INSERT INTO people (name, same, member) VALUES (?1, ?2, ?3)")?
        .execute(params![name, same(name), member])?;
    Ok(tx.last_insert_rowid())
}

impl Chat for WebChat {
    /// `raw` is the ID of a saved message. Who sent it was settled when it was saved.
    fn receive(&self, raw: &str) -> Option<Incoming> {
        lock(&self.conn)
            .prepare_cached(
                "SELECT m.event, p.name, m.text FROM messages m JOIN people p ON p.id = m.person
                 WHERE m.event = ?1",
            )
            .and_then(|mut s| {
                s.query_row([raw], |r| {
                    Ok(Incoming {
                        id: r.get(0)?,
                        from: r.get(1)?,
                        text: r.get(2)?,
                    })
                })
            })
            .ok()
    }

    /// A message to a name that is not in the list is kept too, in a chat that can only be
    /// read. It happens when this file was deleted and the one of the engine was not. Failing
    /// would hide from a tester what the agent wanted to say, and to whom. Only a name that
    /// could never be in the list fails.
    fn send(&self, request: &SendRequest) -> SendResult {
        let failed = |why: String, every_attempt| SendResult::Failed { why, every_attempt };
        let Some(letter) = request.letter() else {
            return failed("The request cannot be read".into(), true);
        };
        if clean_name(&letter.to).as_ref() != Ok(&letter.to) {
            return failed("Nobody in this chat can have that name".into(), true);
        }
        let saved = self.write("a delivery", |tx| {
            let person = enter(tx, &letter.to, false)?;
            tx.prepare_cached(
                "INSERT INTO messages (person, mine, text, at, action) VALUES (?1, 0, ?2, ?3, ?4)
                 ON CONFLICT (action) DO NOTHING",
            )?
            .execute(params![person, letter.text, SystemClock.now(), request.key])?;
            Ok(())
        });
        match saved {
            Ok(()) => SendResult::Done,
            Err(No::Wrong(why) | No::Clash(why)) => failed(why, false),
            // It may have failed after the disk had it. The same key makes a retry safe.
            Err(No::Broken(_)) => SendResult::Lost,
        }
    }
}
