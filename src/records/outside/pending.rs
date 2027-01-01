//! The changes of tables in other databases that are not known to be saved there.

use rusqlite::{Connection, OptionalExtension, params};

use super::link::Why;
use super::{Away, Redo, lock};
use crate::records::table::{Row, Table};
use crate::store::{Fault, json, unjson};
use crate::value::Value;

/// What stands in the way of making the changes again.
pub(super) enum Stuck {
    /// Something with Karta's own file.
    Own(Fault),
    /// The other database does not answer.
    There(String),
}

impl<E: Into<Fault>> From<E> for Stuck {
    fn from(e: E) -> Self {
        Stuck::Own(e.into())
    }
}

/// Writes down a change, and gives its number. `last` is the last number that is used already.
pub(super) fn add(tx: &Connection, address: &str, last: i64, change: &Redo) -> Result<i64, Fault> {
    let seq: i64 = tx
        .prepare_cached("SELECT COALESCE(MAX(seq), 0) FROM karta_outside WHERE address = ?1")?
        .query_row([address], |r| r.get(0))?;
    let seq = seq.max(last) + 1;
    tx.prepare_cached("INSERT INTO karta_outside VALUES (?1, ?2, ?3)")?
        .execute(params![address, seq, json(change)])?;
    Ok(seq)
}

pub(super) fn any(tx: &Connection, address: Option<&str>) -> Result<bool, Fault> {
    Ok(tx
        .prepare_cached("SELECT 1 FROM karta_outside WHERE ?1 IS NULL OR address = ?1 LIMIT 1")?
        .query_row([address], |_| Ok(()))
        .optional()?
        .is_some())
}

pub(super) fn addresses(tx: &Connection) -> Result<Vec<String>, Fault> {
    let mut stmt = tx.prepare_cached("SELECT DISTINCT address FROM karta_outside")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Makes the changes that the other database does not have, and gives back those that it
/// refused. Nobody can wait for an answer any more, so the caller reports them.
pub(super) fn settle(tx: &Connection, db: &Away) -> Result<Vec<(Redo, String)>, Stuck> {
    let there = |w: Why| Stuck::There(w.text().into());
    let done = lock(&db.link).done().map_err(there)?;
    let clear = |seq: i64| {
        tx.prepare_cached("DELETE FROM karta_outside WHERE address = ?1 AND seq <= ?2")?
            .execute(params![db.address, seq])
    };
    clear(done)?;
    let rows: Vec<(i64, String)> = tx
        .prepare_cached("SELECT seq, change FROM karta_outside WHERE address = ?1 ORDER BY seq")?
        .query_map([&db.address], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut refused = Vec::new();
    let mut last = done;
    if !rows.is_empty() {
        lock(&db.link).begin().map_err(there)?;
    }
    for (seq, change) in rows {
        let change: Redo = unjson(&change)?;
        let result = make(db, &change);
        let mut link = lock(&db.link);
        link.end_step(result.is_ok());
        let again = link.is_broken() || std::mem::take(&mut link.busy);
        last = seq;
        match result {
            Ok(()) => {}
            Err(Fault::Engine(e)) => return Err(Stuck::Own(e.into())),
            Err(Fault::Error(why)) if again => return Err(Stuck::There(why)),
            Err(Fault::Error(why)) => refused.push((change, why)),
        }
    }
    let mut link = lock(&db.link);
    link.last = link.last.max(last);
    if last > done {
        link.save().map_err(there)?;
        clear(last)?;
    }
    Ok(refused)
}

fn make(db: &Away, change: &Redo) -> Result<(), Fault> {
    let table = Table {
        def: &change.def,
        db: Box::new(db.again()),
        owner: 0,
    };
    let row = |values: &Vec<Value>| Row {
        id: change.id.clone(),
        version: 0,
        created: 0,
        changed: 0,
        values: values.clone(),
    };
    let found = match (&change.old, &change.new) {
        (None, Some(new)) => table.insert(Some(&change.id), &row(new)).map(|_| true)?,
        (Some(old), Some(new)) => table.update(&row(old), &row(new))?,
        (Some(_), None) => table.delete(&change.id)?,
        (None, None) => true,
    };
    match found {
        true => Ok(()),
        false => Err(Fault::Error(
            "somebody else has changed or removed it in the meantime".into(),
        )),
    }
}
