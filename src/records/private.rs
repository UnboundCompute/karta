//! Private values never reach the AI. It gets a stand-in such as `[phone 1]`, which is put
//! back in everything that comes from it.
//!
//! A private value is written down when code reads it, for the work that the code belongs to.
//! From then on it is found in any text, however it got there.

use rusqlite::{Connection, OptionalExtension, params};

use crate::value::Value;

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
            return Ok(stand_in);
        }
    }
    Ok(format!("[{field}]"))
}

/// Gives new work the values that it was handed, so that they stay private there too.
pub fn hand_on(conn: &Connection, from: i64, to: i64, inputs: &str) -> Res<()> {
    for (value, stand_in) in known(conn, from)? {
        let quoted = serde_json::to_string(&value).unwrap_or_default();
        if inputs.contains(&value) || inputs.contains(quoted.trim_matches('"')) {
            conn.prepare_cached("INSERT OR IGNORE INTO karta_private VALUES (?1, ?2, ?3)")?
                .execute(params![to, value, stand_in])?;
        }
    }
    Ok(())
}

/// Clears what belongs to work that has ended, so nothing more can come back from the AI.
pub fn clear(conn: &Connection) -> Res<()> {
    conn.execute(
        "DELETE FROM karta_private WHERE NOT EXISTS (
           SELECT 1 FROM karta_work w WHERE w.state IN ('queued','ready','thinking','acting',
             'recovering','waiting','woken') AND (w.id = work OR w.event = -work))
         AND NOT EXISTS (
           SELECT 1 FROM karta_events e WHERE e.stage <> 'done' AND e.seq = -work)",
        [],
    )
    .map(drop)
}

/// The text as the AI may see it.
pub fn hide(conn: &Connection, work: i64, text: &str) -> Res<String> {
    Ok(replace(text, &known(conn, work)?))
}

/// The text with the real values in place of the stand-ins.
pub fn restore(conn: &Connection, work: i64, text: &str) -> Res<String> {
    Ok(put_back(text, &known(conn, work)?))
}

/// Like `hide`, for a value of any kind.
pub fn hide_value(conn: &Connection, work: i64, v: &Value) -> Res<Value> {
    let known = known(conn, work)?;
    Ok(each_text(v, &|v| {
        let text = v.show();
        let hidden = replace(&text, &known);
        if hidden == text {
            v.clone()
        } else {
            Value::Text(hidden)
        }
    }))
}

/// Like `restore`, for a value of any kind.
pub fn restore_value(conn: &Connection, work: i64, v: &Value) -> Res<Value> {
    let known = known(conn, work)?;
    Ok(each_text(v, &|v| match v {
        Value::Text(s) => Value::Text(put_back(s, &known)),
        Value::Person(s) => Value::Person(put_back(s, &known)),
        Value::Id(s) => Value::Id(put_back(s, &known)),
        other => other.clone(),
    }))
}

fn each_text(v: &Value, f: &dyn Fn(&Value) -> Value) -> Value {
    let all = |items: &[Value]| items.iter().map(|v| each_text(v, f)).collect();
    match v {
        Value::Text(_) | Value::Person(_) | Value::Id(_) | Value::Role(_) | Value::Int(_) => f(v),
        Value::List(items) => Value::List(all(items)),
        Value::Context(items) => Value::Context(all(items)),
        Value::Record(fields) => {
            let fields = fields.iter();
            Value::Record(fields.map(|(n, v)| (n.clone(), each_text(v, f))).collect())
        }
        Value::Variant(n, Some(v)) => Value::Variant(n.clone(), Some(Box::new(each_text(v, f)))),
        other => other.clone(),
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
    use super::{put_back, replace};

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
}
