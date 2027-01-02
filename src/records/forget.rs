//! `forget`: deletes what is saved about a person.
//!
//! Records go at once. What Karta keeps for its own work goes once the work that runs for the
//! person has ended, because that may still have to tell them so.

use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

use super::alone;
use super::book::{ANYONE, Book, fail};
use super::history;
use super::log::{self, By};
use super::names::quote;
use super::table::{Row, Which};
use crate::ast::BinOp;
use crate::program::{DataDef, Filter, With};
use crate::store::{EngineError, Fault, json};
use crate::value::{RowId, Type, Value};
use crate::work::{ACTIVE, forget_asked};

type Res<T> = Result<T, Fault>;

/// Deletes the records in which this person stands, and takes them out of lists.
pub fn records(book: &Book, person: &str, by: &By) -> Res<()> {
    let me = Value::Person(person.into());
    for def in &book.desk.newest.data {
        for (i, (name, ty)) in def.fields.iter().enumerate() {
            let table = book.table(def, ANYONE)?;
            let one = match ty {
                Type::Person => Some(me.clone()),
                Type::Option(t) if **t == Type::Person => Some(Value::some(me.clone())),
                _ => None,
            };
            if let Some(v) = one {
                let same = Filter::Compare(BinOp::Eq, name.clone(), With::Arg(0));
                for row in table.select(Which::Filter(&same, &[v]), false, None)? {
                    delete(book, def, &row.id, by, 0)?;
                }
            } else if has_people(ty) {
                for row in table.select(Which::All, false, None)? {
                    without(book, def, row, i, &me, by)?;
                }
            }
        }
    }
    let tx = book.desk.tx;
    tx.execute(
        "UPDATE karta_changes SET person = NULL WHERE person = ?1",
        [person],
    )?;
    // Older forms of records that stay can name the person too.
    tx.execute(
        "DELETE FROM karta_changes WHERE instr(old, ?1) > 0 OR instr(new, ?1) > 0",
        [json(&me)],
    )?;
    Ok(())
}

fn has_people(ty: &Type) -> bool {
    match ty {
        Type::Person => true,
        Type::List(t) | Type::Option(t) => has_people(t),
        _ => false,
    }
}

/// Saves the record without `gone` in one of its fields, if it is there.
fn without(book: &Book, def: &DataDef, row: Row, field: usize, gone: &Value, by: &By) -> Res<()> {
    let mut values = row.values.clone();
    values[field] = take_out(&values[field], gone);
    if values[field] != row.values[field] {
        let owner = owner(book, def, &row.id)?;
        book.change(def, owner, &row, values, by, None)?;
        if def.more.outside.is_none() {
            log::forget_record(book.desk.tx, &def.name, &row.id)?;
        }
    }
    Ok(())
}

fn take_out(v: &Value, gone: &Value) -> Value {
    match v {
        Value::List(items) => {
            let left = items.iter().filter(|v| *v != gone);
            Value::List(left.map(|v| take_out(v, gone)).collect())
        }
        Value::Variant(_, Some(inner)) if **inner == *gone => Value::none(),
        Value::Variant(n, Some(inner)) => {
            Value::Variant(n.clone(), Some(Box::new(take_out(inner, gone))))
        }
        v => v.clone(),
    }
}

fn owner(book: &Book, def: &DataDef, id: &RowId) -> Res<i64> {
    let (RowId::Int(id), true) = (id, def.private) else {
        return Ok(0);
    };
    let sql = format!("SELECT karta_agent FROM {} WHERE id = ?1", quote(&def.name));
    Ok(book.desk.tx.query_row(&sql, [id], |r| r.get(0))?)
}

/// Deletes a record with its history. A record that points to it loses the pointer, or goes
/// too if it cannot be without.
fn delete(book: &Book, def: &DataDef, id: &RowId, by: &By, depth: usize) -> Res<()> {
    if depth > 100 {
        return fail("Too many records point to each other to forget this person");
    }
    let gone = Value::Ref(def.name.clone(), id.clone());
    for (other, field, holder) in book.holders(def, id)? {
        let Some(row) = book.table(other, ANYONE)?.one(&holder)? else {
            continue;
        };
        if matches!(other.fields[field].1, Type::Data(_)) {
            delete(book, other, &holder, by, depth + 1)?;
        } else {
            without(book, other, row, field, &gone, by)?;
        }
    }
    if let Some(row) = book.table(def, ANYONE)?.one(id)? {
        book.remove(def, owner(book, def, id)?, &row, by, None)?;
    }
    log::forget_record(book.desk.tx, &def.name, id)
}

/// Notes that the rest is to be deleted later.
pub fn later(conn: &Connection, person: &str) -> Res<()> {
    conn.execute(
        "INSERT OR REPLACE INTO karta_forget SELECT ?1,
           (SELECT COALESCE(MAX(seq), 0) FROM karta_events),
           (SELECT COALESCE(MAX(id), 0) FROM karta_actions)",
        [person],
    )?;
    Ok(())
}

/// What a saved event is called once its sender is forgotten. So it is still known if the
/// service sends it again.
pub fn forgotten(event: &str) -> String {
    let hash = Sha256::digest(event.as_bytes());
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    format!("forgotten {hex}")
}

/// Somebody to forget for whom nothing runs any more.
pub fn ready(conn: &Connection) -> Result<Option<String>, EngineError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT f.person FROM karta_forget f WHERE NOT EXISTS (
               SELECT 1 FROM karta_events e WHERE e.sender = f.person AND e.seq <= f.event
                 AND NOT (e.stage = 'done' AND {}))
             AND NOT EXISTS (
               SELECT 1 FROM karta_work w JOIN karta_agents g ON g.id = w.agent
               WHERE g.key = json_object('Person', f.person) AND w.event IS NULL
                 AND (w.state IN {ACTIVE} OR w.state IN ('queued','held')))
             -- What their own agents have out may still tell them something.
             AND NOT EXISTS (
               SELECT 1 FROM karta_actions a JOIN karta_agents g ON g.id = a.agent
               LEFT JOIN karta_action_code o ON o.action = a.id
               WHERE {THEIRS} AND COALESCE(a.event, 0) <= f.event
                 AND (a.state IN ('asked','sending','recovering')
                   OR o.undo IN ('asked','sending','recovering')))
             AND NOT EXISTS (
               SELECT 1 FROM karta_thinks t JOIN karta_agents g ON g.id = t.agent
               WHERE {THEIRS} AND COALESCE(t.event, 0) <= f.event
                 AND t.state IN ('asked','tools'))
             LIMIT 1",
        history::ended("e.seq")
    ))?;
    let mut rows = stmt.query([])?;
    Ok(rows.next()?.map(|r| r.get(0)).transpose()?)
}

/// The agents `g` that belong to the person of `f`.
const THEIRS: &str = "g.key IN (json_object('Person', f.person), json_object('Text', f.person),
                                json_object('Id', f.person))";

const ENDED: &str = "('done','failed','unknown','blocked','cancelled')";

/// Deletes what is left in Karta's own tables.
pub fn rest(tx: &Connection, person: &str) -> Result<(), EngineError> {
    let (event, action): (i64, i64) = tx.query_row(
        "SELECT event, action FROM karta_forget WHERE person = ?1",
        [person],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut stmt =
        tx.prepare("SELECT seq, id FROM karta_events WHERE sender = ?1 AND seq <= ?2")?;
    let events: Vec<(i64, String)> = stmt
        .query_map(params![person, event], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let empty = json(&Value::Record(vec![
        ("id".into(), Value::Id(String::new())),
        ("from".into(), Value::Person(String::new())),
        ("text".into(), Value::Text(String::new())),
    ]));
    for (seq, id) in &events {
        tx.prepare_cached(
            "DELETE FROM karta_places WHERE action IN (SELECT id FROM karta_actions WHERE event = ?1)",
        )?
        .execute([seq])?;
        history::drop_event(tx, *seq)?;
        delete_mentions(tx, "karta_reports", "text", "1 = 1", id)?;
        tx.prepare_cached(
            "UPDATE karta_events SET id = ?2, sender = '', payload = ?3, target = NULL
             WHERE seq = ?1",
        )?
        .execute(params![seq, forgotten(id), empty])?;
    }
    // What somebody else told their agent, or told about them. A case that still runs needs it.
    tx.execute(
        &format!(
            "UPDATE karta_events SET payload = ?3, target = NULL
             WHERE seq <= ?2 AND stage = 'done' AND target IS NOT NULL
               AND (instr(target, ?1) > 0 OR instr(payload, ?1) > 0) AND {}",
            history::ended("karta_events.seq")
        ),
        params![json(&Value::Person(person.into())), event, empty],
    )?;
    // Messages written later belong to a new acquaintance.
    tx.execute(
        "DELETE FROM karta_chat WHERE person = ?1 AND COALESCE(event, 0) <= ?2",
        params![person, event],
    )?;
    agents(tx, person, &empty)?;
    forget_asked(tx, person)?;
    // What others said to them or about them, as far as it names them.
    let old = format!("id <= {action} AND state IN {ENDED}");
    tx.execute_batch(&format!(
        "CREATE TEMP TABLE IF NOT EXISTS karta_old (id INTEGER PRIMARY KEY);
         DELETE FROM karta_old; INSERT INTO karta_old SELECT id FROM karta_actions WHERE {old}"
    ))?;
    // What can still be undone is needed for that, and an open question for its answer.
    let done = format!(
        "{old} AND id NOT IN (SELECT action FROM karta_action_code
           WHERE undo IN ('after','asked','sending','recovering') OR (undo = 'ready'
             AND action IN (SELECT json_extract(what, '$.Act') FROM karta_undo
               WHERE json_extract(what, '$.Act') IS NOT NULL)))
         AND id NOT IN (SELECT a.action FROM karta_asked a
           JOIN karta_questions q ON q.id = a.question WHERE q.state = 'open')"
    );
    delete_mentions(tx, "karta_actions", "inputs", &done, person)?;
    tx.execute_batch(
        "DELETE FROM karta_places WHERE action IN (SELECT id FROM karta_old
           EXCEPT SELECT id FROM karta_actions);
         DROP TABLE karta_old",
    )?;
    let ended = format!(
        "state NOT IN ('asked','tools')
         AND id NOT IN (SELECT think FROM karta_events WHERE think IS NOT NULL AND stage <> 'done')
         AND work NOT IN
           (SELECT id FROM karta_work WHERE state IN {ACTIVE} OR state IN ('queued','held'))"
    );
    delete_mentions(tx, "karta_thinks", "request", &ended, person)?;
    delete_mentions(tx, "karta_reports", "agent || ' ' || text", "1 = 1", person)?;
    tx.execute("DELETE FROM karta_forget WHERE person = ?1", [person])?;
    Ok(())
}

/// An agent that was started for this person goes with its data. One that they only started
/// stays, without what they wrote.
fn agents(tx: &Connection, person: &str, empty: &str) -> Result<(), EngineError> {
    let p = person.to_string();
    let keys = [
        Value::Person(p.clone()),
        Value::Text(p.clone()),
        Value::Id(p),
    ]
    .map(|v| json(&v));
    let theirs: Vec<i64> = tx
        .prepare("SELECT id FROM karta_agents WHERE key IN (?1, ?2, ?3)")?
        .query_map(keys.clone(), |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in theirs {
        alone::of_agent(tx, id)?;
    }
    let mut stmt = tx.prepare(
        "SELECT id, kind FROM karta_agents a WHERE key IN (?1, ?2, ?3)
         AND NOT EXISTS (SELECT 1 FROM karta_events WHERE agent = a.id AND stage <> 'done')
         AND NOT EXISTS (SELECT 1 FROM karta_work WHERE agent = a.id)
         AND NOT EXISTS (SELECT 1 FROM karta_thinks
           WHERE agent = a.id AND state IN ('asked','tools'))
         AND NOT EXISTS (SELECT 1 FROM karta_actions c LEFT JOIN karta_action_code o
           ON o.action = c.id WHERE c.agent = a.id
           AND (c.state IN ('held','kept','asked','sending','recovering')
             OR o.undo IN ('after','asked','sending','recovering')))",
    )?;
    let found: Vec<(i64, String)> = stmt
        .query_map(keys, |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, kind) in found {
        let mut tables = tx.prepare(
            "SELECT s.name FROM karta_shapes s JOIN sqlite_master m ON m.name = s.name
             WHERE m.type = 'table' AND substr(s.name, 1, length(?1)) = ?1",
        )?;
        let tables: Vec<String> = tables
            .query_map([format!("{kind}.")], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for table in tables {
            let sql = format!("DELETE FROM {} WHERE karta_agent = ?1", quote(&table));
            tx.execute(&sql, [id])?;
            tx.execute(
                "DELETE FROM karta_changes WHERE data = ?1 AND owner = ?2",
                params![table, id],
            )?;
        }
        tx.execute("DELETE FROM karta_agents WHERE id = ?1", [id])?;
        tx.execute("DELETE FROM karta_every WHERE agent = ?1", [id])?;
        tx.execute("DELETE FROM karta_whenever WHERE agent = ?1", [id])?;
    }
    // The changes that this agent made to data of all agents stay, but not its name.
    tx.execute(
        "UPDATE karta_changes SET agent = substr(agent, 1, length(agent) - length(?1))
         WHERE substr(agent, -length(?1)) = ?1",
        [format!("({person})")],
    )?;
    tx.execute(
        "UPDATE karta_agents SET start = ?2, starter = '' WHERE starter = ?1",
        params![person, empty],
    )?;
    Ok(())
}

/// Deletes the rows whose text has this name or id as whole words.
fn delete_mentions(
    tx: &Connection,
    table: &str,
    column: &str,
    which: &str,
    name: &str,
) -> Result<(), EngineError> {
    // As it stands in saved JSON.
    let quoted = json(&name);
    let needle = quoted.trim_matches('"');
    if needle.is_empty() {
        return Ok(());
    }
    let sql = format!("SELECT id, {column} FROM {table} WHERE {which} AND instr({column}, ?1) > 0");
    let found: Vec<(i64, String)> = tx
        .prepare_cached(&sql)?
        .query_map([needle], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, text) in found {
        if mentions(&text, needle) {
            tx.prepare_cached(&format!("DELETE FROM {table} WHERE id = ?1"))?
                .execute([id])?;
        }
    }
    Ok(())
}

fn mentions(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        ![before, after]
            .into_iter()
            .flatten()
            .any(char::is_alphanumeric)
    })
}

#[cfg(test)]
mod tests {
    use super::mentions;

    #[test]
    fn a_name_counts_only_as_a_whole_word() {
        assert!(mentions("The event 3 from Al was dropped", "Al"));
        assert!(!mentions("Also this", "Al"));
    }
}
