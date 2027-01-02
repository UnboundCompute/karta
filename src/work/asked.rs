//! One question as it is saved, and the answers that need no AI.

use jiff::tz::TimeZone;
use rusqlite::{Connection, Row};

use super::Res;
use crate::ai::Shape;
use crate::clock;
use crate::store::unjson;
use crate::value::Value;

/// A question as it is saved.
#[derive(Clone, Debug)]
pub struct Asked {
    pub id: i64,
    pub agent: i64,
    pub work: i64,
    /// The flow, the step, and the place among the questions of that step.
    pub place: Option<(i64, String, u32)>,
    pub purpose: String,
    pub text: String,
    pub shape: Shape,
    /// How many numbered things it is about.
    pub items: Option<usize>,
    pub exact: bool,
    /// The names and the last values of the inputs of `send`.
    pub send: Option<(Vec<String>, Vec<Value>)>,
    pub parts: Vec<(usize, Value)>,
    pub tries: Option<i64>,
    /// How many changes its case had made before it was asked.
    pub changes: i64,
    pub at: i64,
    /// Nothing was asked. Any message of the person about this answers it.
    pub talk: i64,
}

/// The whole message is the answer, as in an instruction with `until`.
pub(crate) const TALK_TEXT: i64 = 1;
/// A case inside the case answers it once it is done.
pub(crate) const TALK_INNER: i64 = 2;

/// A question that was answered, as the place that a case can go back to.
pub struct Before {
    pub question: i64,
    pub step: String,
    pub n: u32,
    pub changes: i64,
    /// Where its answer stands among all that the flow has saved.
    pub(super) answer: i64,
}

impl Asked {
    /// The answer, if it takes no AI to read it.
    pub fn read_plain(&self, text: &str) -> Option<Value> {
        match self.items {
            None => self.shape.read_plain(text),
            Some(items) => self.read_items(text, items),
        }
    }

    /// An answer that somebody types in the place of the person: as it is, a list with commas
    /// between its parts, or JSON for what has fields. A time without an offset is one in `zone`.
    pub(super) fn read_by_hand(&self, text: &str, zone: &TimeZone) -> Option<Value> {
        let fits = |n: usize| self.items.is_none_or(|all| all == n);
        if let Some(v) = self.shape.read_plain(text) {
            return Some(v);
        }
        if let Ok(v) = serde_json::from_str(text)
            && let Ok(v) = self.shape.read(&v, "the answer", zone)
            && !matches!(&v, Value::List(all) if !fits(all.len()))
        {
            return Some(v);
        }
        let time = |text: &str| clock::read(text, zone).map(Value::Time);
        match &self.shape {
            Shape::List(of) => {
                let one = |text: &str| match &**of {
                    Shape::Time => time(text),
                    of => of.read_plain(text),
                };
                let all: Option<Vec<Value>> = text.split(',').map(one).collect();
                all.filter(|all| fits(all.len())).map(Value::List)
            }
            Shape::Time => time(text),
            _ => None,
        }
    }

    /// What an answer looks like, in words.
    pub fn form(&self) -> String {
        match (&self.shape, self.items) {
            (Shape::List(of), Some(n)) => format!("{n} answers in order, each {}", of.describe()),
            (Shape::Row { short, .. }, _) => format!("the id of one {short}"),
            (shape, _) => shape.describe(),
        }
    }
}

pub(super) fn open_of(conn: &Connection, flow: i64) -> Res<Vec<(Asked, Vec<String>)>> {
    let all = all(
        conn,
        "WHERE q.flow = ?1 AND q.state = 'open' ORDER BY q.id",
        [flow],
    )?;
    let one = |q: Asked| {
        let people = people(conn, q.id)?;
        Ok((q, people))
    };
    all.into_iter().map(one).collect()
}

pub(super) fn people(conn: &Connection, question: i64) -> Res<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT person FROM karta_asked WHERE question = ?1 AND NOT lost ORDER BY person",
    )?;
    let all = stmt.query_map([question], |r| r.get(0))?;
    Ok(all.collect::<Result<_, _>>()?)
}

pub(super) fn all(conn: &Connection, which: &str, with: impl rusqlite::Params) -> Res<Vec<Asked>> {
    let rows: Vec<_> = conn
        .prepare_cached(&format!("{ALL} {which}"))?
        .query_map(with, read)?
        .collect::<Result<_, _>>()?;
    let all = rows.into_iter().map(|(mut q, shape, send, parts)| {
        q.shape = unjson(&shape)?;
        q.send = send.as_deref().map(unjson).transpose()?;
        q.parts = unjson(&parts)?;
        Ok(q)
    });
    all.collect()
}

const ALL: &str = "SELECT q.id, q.agent, q.work, q.flow, q.step, q.n, q.purpose, q.text, q.shape,
                          q.items, q.exact, q.send, q.parts, q.tries, q.at, q.changes, q.talk
                   FROM karta_questions q";

fn read(r: &Row) -> rusqlite::Result<(Asked, String, Option<String>, String)> {
    let flow: Option<i64> = r.get(3)?;
    let asked = Asked {
        id: r.get(0)?,
        agent: r.get(1)?,
        work: r.get(2)?,
        place: match flow {
            Some(flow) => Some((flow, r.get(4)?, r.get(5)?)),
            None => None,
        },
        purpose: r.get(6)?,
        text: r.get(7)?,
        shape: Shape::Text,
        items: r.get(9)?,
        exact: r.get(10)?,
        send: None,
        parts: Vec::new(),
        tries: r.get(13)?,
        at: r.get(14)?,
        changes: r.get(15)?,
        talk: r.get(16)?,
    };
    Ok((asked, r.get(8)?, r.get(11)?, r.get(12)?))
}
