//! Private values never reach the AI. It gets a stand-in such as `[phone 1]`, which is put
//! back in everything that comes from it.
//!
//! A private value is written down when code reads it, for the work that the code belongs to.
//! From then on it is found in any text, however it got there.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value as Json;

use crate::store::json;
use crate::work::ACTIVE;

type Res<T> = Result<T, rusqlite::Error>;

/// What a piece of work has read, and what the cases have read for its event. Those are kept
/// under the number of the event with a minus.
const MINE: &str = "(work = ?1 OR work = (SELECT -event FROM karta_work WHERE id = ?1))";

/// Shorter ones are only replaced as whole words, so that a `5` does not break up `150`.
const LONG: usize = 6;

/// Remembers a value of the field `field` and gives its stand-in.
pub fn note(conn: &Connection, work: i64, field: &str, value: &str) -> Res<String> {
    if value.trim().is_empty() {
        return Ok(value.into());
    }
    let known = conn
        .prepare_cached(&format!(
            "SELECT stand_in FROM karta_private WHERE {MINE} AND value = ?2"
        ))?
        .query_row(params![work, value], |r| r.get(0))
        .optional()?;
    if let Some(known) = known {
        return Ok(known);
    }
    let taken: i64 = conn
        .prepare_cached(&format!("SELECT COUNT(*) FROM karta_private WHERE {MINE}"))?
        .query_row([work], |r| r.get(0))?;
    for n in 1..=taken + 1 {
        let stand_in = format!("[{field} {n}]");
        let new = conn
            .prepare_cached(&format!(
                "INSERT OR IGNORE INTO karta_private SELECT ?1, ?2, ?3 WHERE NOT EXISTS
                   (SELECT 1 FROM karta_private WHERE {MINE} AND stand_in = ?3)"
            ))?
            .execute(params![work, value, stand_in])?;
        if new > 0 {
            // It may stand in older messages of this chat, which the AI can get later.
            tag(conn, CHAT_OF, work, field, value)?;
            return Ok(stand_in);
        }
    }
    Ok(format!("[{field}]"))
}

/// The messages of the chat that this work belongs to.
const CHAT_OF: &str = "(agent, person) IN (SELECT agent, person FROM karta_chat
   WHERE event = COALESCE((SELECT event FROM karta_work WHERE id = ?1), -?1))";

/// Writes down that some messages of a chat hold a private value.
fn tag(conn: &Connection, which: &str, of: i64, field: &str, value: &str) -> Res<()> {
    conn.prepare_cached(&format!(
        "UPDATE karta_chat SET private = json_insert(COALESCE(private, '[]'), '$[#]',
           json_array(?2, ?3))
         WHERE {which} AND instr(text, ?3) AND instr(COALESCE(private, ''), ?4) = 0"
    ))?
    .execute(params![of, field, value, json(&(field, value))])
    .map(drop)
}

/// The same for one message, with all that the work or case knows that has sent it.
pub fn tag_message(conn: &Connection, keeper: i64, message: i64) -> Res<()> {
    for (value, stand_in) in known(conn, keeper)? {
        tag(conn, "id = ?1", message, field_of(&stand_in), &value)?;
    }
    Ok(())
}

/// `phone` of `[phone 1]`.
fn field_of(stand_in: &str) -> &str {
    let inner = stand_in.trim_matches(['[', ']']);
    inner.rsplit_once(' ').map_or(inner, |(field, _)| field)
}

/// Gives new work the values that it was handed, so that they stay private there too.
pub fn hand_on(conn: &Connection, from: i64, to: i64, inputs: &str) -> Res<()> {
    for (value, stand_in) in known(conn, from)? {
        let quoted = json(&value);
        if inputs.contains(&value) || inputs.contains(quoted.trim_matches('"')) {
            note(conn, to, field_of(&stand_in), &value)?;
        }
    }
    Ok(())
}

/// Clears what belongs to work that has ended, so nothing more can come back from the AI.
pub fn clear(conn: &Connection) -> Res<()> {
    conn.execute(
        &format!(
            "DELETE FROM karta_private WHERE NOT EXISTS (
               SELECT 1 FROM karta_work w WHERE (w.state IN {ACTIVE} OR w.state IN ('queued','held'))
                 AND (w.id = work OR w.event = -work))
             AND NOT EXISTS (
               SELECT 1 FROM karta_events e WHERE e.stage <> 'done' AND e.seq = -work)
             AND NOT EXISTS (
               SELECT 1 FROM karta_thinks t WHERE t.state IN ('asked','tools') AND t.event = -work)
             -- What is sent goes into the chat, and is marked there.
             AND NOT EXISTS (
               SELECT 1 FROM karta_actions a WHERE a.state IN ('held','kept','asked','sending','recovering')
                 AND (a.work = karta_private.work OR a.event = -karta_private.work))"
        ),
        [],
    )
    .map(drop)
}

/// The private values that a piece of work, or with a minus the cases of an event, have read.
#[derive(Default)]
pub struct Pairs(Vec<(String, String)>);

impl Pairs {
    pub fn of(conn: &Connection, keeper: i64) -> Res<Pairs> {
        known(conn, keeper).map(Pairs)
    }

    /// The text as the AI may see it.
    pub fn hide(&self, text: &str) -> String {
        replace(text, &self.0)
    }

    /// The text with the real values in place of the stand-ins.
    pub fn restore(&self, text: &str) -> String {
        put_back(text, &self.0)
    }

    /// The same for all texts in a JSON value.
    pub fn restore_json(&self, v: &mut Json) {
        match v {
            Json::String(s) => *s = self.restore(s),
            Json::Array(items) => items.iter_mut().for_each(|v| self.restore_json(v)),
            Json::Object(fields) => fields.values_mut().for_each(|v| self.restore_json(v)),
            _ => {}
        }
    }

    /// The next piece of a text that comes bit by bit. The beginning of what may become a
    /// stand-in is held back in `held`.
    pub fn restore_next(&self, held: &mut String, new: &str) -> String {
        held.push_str(new);
        let longest = self.0.iter().map(|(_, s)| s.len()).max().unwrap_or(0);
        let open = held.rfind('[').filter(|at| {
            let rest = &held[*at..];
            !rest.contains(']') && rest.len() < longest
        });
        let rest = held.split_off(open.unwrap_or(held.len()));
        self.restore(&std::mem::replace(held, rest))
    }
}

/// Pairs of a value and its stand-in, the longest value first.
fn known(conn: &Connection, work: i64) -> Res<Vec<(String, String)>> {
    conn.prepare_cached(&format!(
        "SELECT value, stand_in FROM karta_private WHERE {MINE} ORDER BY length(value) DESC, value"
    ))?
    .query_map([work], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect()
}

/// In one pass, so that nothing is replaced inside a stand-in.
fn replace(text: &str, known: &[(String, String)]) -> String {
    swap(text, |rest, before| {
        known.iter().find_map(|(value, stand_in)| {
            let after = rest.strip_prefix(value.as_str())?;
            let is_part = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            let whole = value.chars().count() >= LONG
                || !(is_part(before) || is_part(after.chars().next()));
            whole.then(|| (value.len(), stand_in.clone()))
        })
    })
}

fn put_back(text: &str, known: &[(String, String)]) -> String {
    swap(text, |rest, _| {
        known.iter().find_map(|(value, stand_in)| {
            // The AI may begin a sentence with one and write it with a capital.
            let found = rest.get(..stand_in.len())?;
            found
                .eq_ignore_ascii_case(stand_in)
                .then(|| (stand_in.len(), value.clone()))
        })
    })
}

fn swap(text: &str, at: impl Fn(&str, Option<char>) -> Option<(usize, String)>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut before = None;
    while let Some(c) = rest.chars().next() {
        let size = match at(rest, before) {
            Some((n, new)) if n > 0 => {
                out.push_str(&new);
                n
            }
            _ => {
                out.push(c);
                c.len_utf8()
            }
        };
        before = rest[..size].chars().next_back();
        rest = &rest[size..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Pairs, put_back, replace};

    fn known() -> Vec<(String, String)> {
        [
            ("+91 99", "[phone 1]"),
            ("Flat 2", "[home 2]"),
            ("1", "[floor 3]"),
        ]
        .map(|(a, b)| (a.into(), b.into()))
        .to_vec()
    }

    #[test]
    fn stand_ins_go_in_and_come_out() {
        let text = "Call +91 99 at Flat 2, floor 1, not 11.";
        let hidden = replace(text, &known());
        assert_eq!(
            hidden,
            "Call [phone 1] at [home 2], floor [floor 3], not 11."
        );
        assert_eq!(put_back(&hidden, &known()), text);
        assert_eq!(put_back("[Phone 1]!", &known()), "+91 99!");
    }

    #[test]
    fn a_text_in_pieces_is_restored() {
        let (pairs, mut held) = (Pairs(known()), String::new());
        let pieces = ["Call [pho", "ne 1", "] or [x] [", "1, 2, 3, 4, 5"];
        let out = pieces.map(|p| pairs.restore_next(&mut held, p));
        assert_eq!(out, ["Call ", "", "+91 99 or [x] ", "[1, 2, 3, 4, 5"]);
    }
}
