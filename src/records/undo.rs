//! Takes back the changes of one piece of work, or of everything that came from one event.

use super::book::{ANYONE, Book, gone};
use super::cells::Cell;
use super::log::{self, By, Entry, Kind};
use super::table::Row;
use crate::store::Fault;
use crate::value::{RowId, Value};

/// Whose changes are taken back.
#[derive(Clone, Copy, Debug)]
pub enum Whose {
    Work(i64),
    /// Everything that came from this event, in any work and in any case.
    Event(i64),
}

/// A record that was left as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Left {
    /// The name of the data as the program writes it.
    pub data: String,
    pub id: RowId,
    pub why: String,
}

/// Undoes all changes, the last one first, as changes made by `by`. A record that somebody
/// else has changed since stays as it is, and is given back with the reason. What has been
/// taken back already is passed over, so this can be called again.
///
/// Runs inside the step of the caller.
pub fn undo(book: &Book, whose: Whose, by: &By) -> Result<Vec<Left>, Fault> {
    let (column, number) = match whose {
        Whose::Work(n) => ("work", n),
        Whose::Event(n) => ("event", n),
    };
    // What an undo has written is not part of the work itself.
    let mine = format!("{column} = ?1 AND undoes IS NULL");
    let cond = format!(
        "{mine} AND NOT EXISTS (SELECT 1 FROM karta_changes u WHERE u.undoes = karta_changes.seq)
         ORDER BY seq DESC"
    );
    let entries = log::read(book.desk.tx, &cond, &[Cell::Integer(number)])?;
    let mut left: Vec<Left> = Vec::new();
    for e in &entries {
        let short = e.data.rsplit('.').next().unwrap_or(&e.data);
        if left.iter().any(|l| l.data == short && l.id == e.id) {
            continue;
        }
        let why = match is_changed(book, e, column, number)? {
            true => Some("somebody else has changed it since".into()),
            false => match take_back(book, e, by) {
                Ok(why) => why,
                Err(Fault::Error(why)) => Some(why),
                Err(e) => return Err(e),
            },
        };
        if let Some(why) = why {
            left.push(Left {
                data: short.into(),
                id: e.id.clone(),
                why,
            });
        }
    }
    Ok(left)
}

/// Was there a later change that is not part of what is undone?
fn is_changed(book: &Book, e: &Entry, column: &str, number: i64) -> Result<bool, Fault> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM karta_changes c WHERE data = ?1 AND id = ?2 AND seq > ?3
           AND undoes IS NULL AND {column} IS NOT ?4
           AND NOT EXISTS (SELECT 1 FROM karta_changes u WHERE u.undoes = c.seq))"
    );
    Ok(book.desk.tx.prepare_cached(&sql)?.query_row(
        rusqlite::params![e.data, super::cells::id_cell(&e.id), e.seq, number],
        |r| r.get(0),
    )?)
}

fn take_back(book: &Book, e: &Entry, by: &By) -> Result<Option<String>, Fault> {
    let now = book.desk.now;
    let Some(def) = book.def(&e.data) else {
        return Ok(Some("the program no longer has this data".into()));
    };
    let row = book.table(def, ANYONE)?.one(&e.id)?;
    let values = |p: &Option<log::Past>| -> Vec<Value> {
        p.as_ref().map(|p| p.values(def, now)).unwrap_or_default()
    };
    // Another program may have written to the table without a word in the log.
    if let Some(row) = &row
        && e.new.is_some()
        && row.values != values(&e.new)
    {
        return Ok(Some("somebody else has changed it since".into()));
    }
    match (e.kind, row) {
        (Kind::Add, None) | (Kind::Change, None) => return Ok(Some(gone(def))),
        (Kind::Add, Some(row)) => book.remove(def, e.owner, &row, by, Some(e.seq))?,
        (Kind::Change, Some(row)) => {
            book.change(def, e.owner, &row, values(&e.old), by, Some(e.seq))?;
        }
        (Kind::Remove, Some(_)) => {
            return Ok(Some("a record with this id is there again".into()));
        }
        (Kind::Remove, None) => {
            let old = e.old.as_ref();
            let back = Row {
                id: e.id.clone(),
                version: old.map_or(1, |p| p.version + 1),
                created: old.map_or(now, |p| p.created),
                changed: now,
                values: values(&e.old),
            };
            book.insert(def, e.owner, Some(&e.id), back, by, Some(e.seq))?;
        }
    }
    Ok(None)
}
