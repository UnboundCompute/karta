//! What the page shows.

use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;

use super::files::NAMES;
use super::{Res, WebChat};
use crate::adapters::lock;

/// Messages in one answer to the page, and about how many bytes of text.
const PAGE: usize = 50;
const PAGE_BYTES: usize = 512 << 10;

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
    /// The beginning of the message that it quotes.
    pub quote: Option<String>,
    /// The names of its files.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Serialize)]
pub struct Messages {
    pub messages: Vec<Message>,
    /// There are more in the direction that was asked for.
    pub more: bool,
}

impl WebChat {
    pub fn people(&self) -> Res<Vec<Person>> {
        let conn = lock(&self.reader);
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, member, (SELECT COUNT(*) FROM karta_messages m
               WHERE m.person = p.id AND m.seq > p.seen AND NOT m.mine)
             FROM karta_people p ORDER BY id",
        )?;
        let mut last = conn.prepare_cached(&format!(
            "SELECT seq, mine, substr(text, 1, 80), at, client, NULL, {NAMES} FROM karta_messages m
             WHERE person = ?1 ORDER BY seq DESC LIMIT 1"
        ))?;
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
            "SELECT seq, mine, text, at, client, {quote}, {files} FROM karta_messages m WHERE person = ?1 AND seq > ?2
             ORDER BY seq",
        )
    }

    /// The last messages of one person before the given one, oldest first.
    pub fn before(&self, person: i64, seq: i64) -> Res<Messages> {
        let mut page = self.page(
            person,
            seq,
            "SELECT seq, mine, text, at, client, {quote}, {files} FROM karta_messages m WHERE person = ?1 AND seq < ?2
             ORDER BY seq DESC",
        )?;
        page.messages.reverse();
        Ok(page)
    }

    fn page(&self, person: i64, seq: i64, sql: &str) -> Res<Messages> {
        let conn = lock(&self.reader);
        let quote = "(SELECT CASE WHEN trim(q.text) <> '' THEN substr(q.text, 1, 120)
             ELSE (SELECT group_concat(name, ', ') FROM karta_attached WHERE message = q.seq) END
             FROM karta_messages q WHERE q.seq = m.about)";
        let mut stmt =
            conn.prepare_cached(&sql.replace("{quote}", quote).replace("{files}", NAMES))?;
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

    /// The name of somebody who uses this chat.
    pub fn member(&self, person: i64) -> Res<Option<String>> {
        Ok(lock(&self.reader)
            .prepare_cached("SELECT name FROM karta_people WHERE id = ?1 AND member")?
            .query_row([person], |r| r.get(0))
            .optional()?)
    }

    /// The number of the message that an action has sent to this person.
    pub fn seq_of(&self, person: i64, action: &str) -> Res<Option<i64>> {
        Ok(lock(&self.reader)
            .prepare_cached("SELECT seq FROM karta_messages WHERE person = ?1 AND action = ?2")?
            .query_row(params![person, action], |r| r.get(0))
            .optional()?)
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
        let text: Option<String> = lock(&self.reader)
            .prepare_cached("SELECT substr(text, 1, 61) FROM karta_messages WHERE event = ?1")?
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
        quote: r.get(5)?,
        files: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
    })
}
