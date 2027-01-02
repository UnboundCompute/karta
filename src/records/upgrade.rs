//! Moves the records of an older file, which were all kept in one table, into real tables.

use rusqlite::{Connection, params};

use super::cells::inner;
use super::log::{self, By, Change, Kind};
use super::shape::{create, renew, set_last_id};
use super::table::{Own, Row, Table};
use crate::program::DataDef;
use crate::store::{EngineError, Fault, has_table, meta, set_meta, unjson};
use crate::value::{RowId, Type, Value};

/// Runs inside the transaction that changes the file over.
pub fn move_records(tx: &Connection) -> Result<(), EngineError> {
    let old = has_table(tx, "karta_data")?;
    let moved = if old { move_all(tx) } else { Ok(()) };
    moved.and_then(|()| plain_numbers(tx)).map_err(|e| match e {
        Fault::Engine(e) => e,
        Fault::Error(why) => EngineError::Other(why),
    })
}

/// Numbers with a point were kept as JSON once. Now each is the plain text of the number.
fn plain_numbers(tx: &Connection) -> Result<(), Fault> {
    const DONE: &str = "plain_numbers";
    if meta(tx, DONE)?.is_some() {
        return Ok(());
    }
    for def in shapes(tx)? {
        if def.fields.iter().any(|(_, t)| *inner(t).0 == Type::Decimal) {
            renew(tx, &def)?;
        }
    }
    Ok(set_meta(tx, DONE, 1)?)
}

fn shapes(tx: &Connection) -> Result<Vec<DataDef>, Fault> {
    let defs: Vec<String> = tx
        .prepare("SELECT def FROM karta_shapes ORDER BY name")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(defs.iter().map(|d| unjson(d)).collect::<Result<_, _>>()?)
}

fn move_all(tx: &Connection) -> Result<(), Fault> {
    for def in shapes(tx)? {
        create(tx, &def)?;
        move_table(tx, &def)?;
    }
    // Saved work knows how new its data was by these numbers, so they go on from there.
    let last: i64 = tx.query_row(
        "SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'karta_data'), 0)",
        [],
        |r| r.get(0),
    )?;
    tx.execute("UPDATE karta_changes SET seq = -seq WHERE seq < 0", [])?;
    set_last_id(tx, "karta_changes", last)?;
    tx.execute_batch("DROP TABLE karta_data")?;
    Ok(())
}

fn move_table(tx: &Connection, def: &DataDef) -> Result<(), Fault> {
    let mut stmt = tx.prepare(
        "SELECT d.seq, d.agent, d.row, d.work, d.at, w.event, w.turn
         FROM karta_data d LEFT JOIN karta_work w ON w.id = d.work
         WHERE d.name = ?1 ORDER BY d.seq",
    )?;
    let mut rows = stmt.query([&def.name])?;
    while let Some(r) = rows.next()? {
        let seq: i64 = r.get(0)?;
        let owner: i64 = r.get(1)?;
        let at: i64 = r.get(4)?;
        let values: Vec<Value> = unjson(&r.get::<_, String>(2)?)?;
        let row = Row {
            id: RowId::Int(seq),
            version: 1,
            created: at,
            changed: at,
            values,
        };
        let table = Table {
            def,
            db: Box::new(Own(tx)),
            owner,
        };
        table.insert(Some(&row.id), &row)?;
        let by = By {
            agent: String::new(),
            person: None,
            work: r.get(3)?,
            event: r.get(5)?,
            // Which turn it was is not known any more, and no turn has this number.
            turn: 0,
        };
        let change = Change {
            def,
            owner,
            id: &row.id,
            kind: Kind::Add,
            old: None,
            new: Some(&row),
            undoes: None,
        };
        let entry = log::write(tx, &change, &by, at)?;
        // The entry keeps the number of the old row. It is set apart with a minus until all
        // are there, so that none is in the way of another.
        tx.execute(
            "UPDATE karta_changes SET seq = ?2 WHERE seq = ?1",
            params![entry, -seq],
        )?;
    }
    Ok(())
}
