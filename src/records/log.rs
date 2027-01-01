//! Every change of a record: who made it, for whom, when, and what was there before.

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use super::cells::{Cell, id_cell, id_from};
use super::table::Row;
use crate::program::DataDef;
use crate::store::{Fault, json, unjson};
use crate::value::{RowId, Value};

type Res<T> = Result<T, Fault>;

/// Who makes a change.
#[derive(Clone, Debug, Default)]
pub struct By {
    /// The name of the agent, for people to read.
    pub agent: String,
    /// The person it worked for, if there is one.
    pub person: Option<String>,
    pub work: Option<i64>,
    /// The event that began it all. All work that came from one event has the same.
    pub event: Option<i64>,
    pub turn: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Add,
    Change,
    Remove,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Add => "add",
            Kind::Change => "change",
            Kind::Remove => "remove",
        }
    }
}

/// A record as it once was. The fields go by name, so that it can be read when the data has
/// other fields by now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Past {
    pub version: i64,
    pub created: i64,
    pub changed: i64,
    pub values: Vec<(String, Value)>,
}

impl Past {
    pub fn of(def: &DataDef, row: &Row) -> Past {
        let names = def.fields.iter().map(|(n, _)| n.clone());
        Past {
            version: row.version,
            created: row.created,
            changed: row.changed,
            values: names.zip(row.values.iter().cloned()).collect(),
        }
    }

    /// The values in the order of the fields of today.
    pub fn values(&self, def: &DataDef, now: i64) -> Vec<Value> {
        let find = |name: &str| self.values.iter().find(|(n, _)| n == name);
        let mut out = Vec::new();
        for (i, (name, _)) in def.fields.iter().enumerate() {
            let was = def.more.fields.get(i).and_then(|m| m.was.as_deref());
            let found = find(name).or_else(|| was.and_then(find));
            out.push(match found {
                Some((_, v)) => v.clone(),
                None => def.start_value(i, now).unwrap_or_else(Value::none),
            });
        }
        out
    }
}

pub struct Entry {
    pub seq: i64,
    pub data: String,
    pub owner: i64,
    pub id: RowId,
    pub kind: Kind,
    pub old: Option<Past>,
    pub new: Option<Past>,
    pub by: By,
    pub at: i64,
    /// The entry that it takes back.
    pub undoes: Option<i64>,
}

pub struct Change<'a> {
    pub def: &'a DataDef,
    pub owner: i64,
    pub id: &'a RowId,
    pub kind: Kind,
    pub old: Option<&'a Row>,
    pub new: Option<&'a Row>,
    /// The entry that this change takes back.
    pub undoes: Option<i64>,
}

pub fn write(conn: &Connection, c: &Change, by: &By, now: i64) -> Res<i64> {
    let past = |r: Option<&Row>| r.map(|r| json(&Past::of(c.def, r)));
    conn.prepare_cached(
        "INSERT INTO karta_changes (data, owner, id, kind, old, new, agent, person, work, event,
                                    turn, at, undoes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?
    .execute(params![
        c.def.name,
        c.owner,
        id_cell(c.id),
        c.kind.name(),
        past(c.old),
        past(c.new),
        by.agent,
        by.person,
        by.work,
        by.event,
        by.turn,
        now,
        c.undoes
    ])?;
    Ok(conn.last_insert_rowid())
}

/// The number of the newest change. One with a higher number came later.
pub fn newest(conn: &Connection) -> Res<i64> {
    Ok(conn
        .prepare_cached("SELECT COALESCE(MAX(seq), 0) FROM karta_changes")?
        .query_row([], |r| r.get(0))?)
}

const COLUMNS: &str =
    "seq, data, owner, id, kind, old, new, agent, person, work, event, turn, at, undoes";

/// Reads entries, with a condition on the columns of the table.
pub fn read(conn: &Connection, cond: &str, args: &[Cell]) -> Res<Vec<Entry>> {
    let sql = format!("SELECT {COLUMNS} FROM karta_changes WHERE {cond}");
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let past = |s: Option<String>| s.map(|s| unjson::<Past>(&s)).transpose();
        let kind: String = r.get(4)?;
        out.push(Entry {
            seq: r.get(0)?,
            data: r.get(1)?,
            owner: r.get(2)?,
            id: id_from(r.get(3)?).map_err(Fault::Error)?,
            kind: match kind.as_str() {
                "add" => Kind::Add,
                "change" => Kind::Change,
                _ => Kind::Remove,
            },
            old: past(r.get(5)?)?,
            new: past(r.get(6)?)?,
            by: By {
                agent: r.get(7)?,
                person: r.get(8)?,
                work: r.get(9)?,
                event: r.get(10)?,
                turn: r.get(11)?,
            },
            at: r.get(12)?,
            undoes: r.get(13)?,
        });
    }
    Ok(out)
}

pub fn of_record(conn: &Connection, data: &str, id: &RowId) -> Res<Vec<Entry>> {
    let args = [Cell::Text(data.into()), id_cell(id)];
    read(conn, "data = ?1 AND id = ?2 ORDER BY seq", &args)
}

/// What has happened to a record after the entry `seq`. A change that was taken back again
/// counts as if it never was.
pub fn since(conn: &Connection, data: &str, id: &RowId, seq: i64) -> Res<Vec<Entry>> {
    let args = [Cell::Text(data.into()), id_cell(id), Cell::Integer(seq)];
    read(
        conn,
        "data = ?1 AND id = ?2 AND seq > ?3 AND (undoes IS NULL OR undoes <= ?3)
           AND NOT EXISTS (SELECT 1 FROM karta_changes u WHERE u.undoes = karta_changes.seq)
         ORDER BY seq",
        &args,
    )
}

impl By {
    /// Is this neither the work nor the turn of `by`?
    pub fn is_other(&self, by: &By) -> bool {
        self.turn != by.turn && (self.work.is_none() || self.work != by.work)
    }
}

pub fn forget_record(conn: &Connection, data: &str, id: &RowId) -> Res<()> {
    conn.prepare_cached("DELETE FROM karta_changes WHERE data = ?1 AND id = ?2")?
        .execute(params![data, id_cell(id)])?;
    Ok(())
}
