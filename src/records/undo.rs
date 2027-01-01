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

impl Left {
    pub fn show(&self) -> String {
        let Left { data, id, why } = self;
        format!("The change of the `{data}` with the id {id} was not taken back: {why}")
    }
}

impl Whose {
    fn column(self) -> (&'static str, i64) {
        match self {
            Whose::Work(n) => ("work", n),
            Whose::Event(n) => ("event", n),
        }
    }
}

const SINCE: &str = "somebody else has changed it since";

/// Undoes all changes, the last one first, as changes made by `by`. A record that somebody
/// else has changed since stays as it is, and is given back with the reason. What has been
/// taken back already is passed over, so this can be called again.
///
/// Runs inside the step of the caller.
pub fn undo(book: &Book, whose: Whose, by: &By) -> Result<Vec<Left>, Fault> {
    let (column, number) = whose.column();
    // What an undo has written is not part of the work itself.
    let cond = format!(
        "{column} = ?1 AND undoes IS NULL
           AND NOT EXISTS (SELECT 1 FROM karta_changes u WHERE u.undoes = karta_changes.seq)
         ORDER BY seq DESC"
    );
    let entries = log::read(book.desk.tx, &cond, &[Cell::Integer(number)])?;
    let mut left: Vec<Left> = Vec::new();
    for e in &entries {
        let short = e.data.rsplit('.').next().unwrap_or(&e.data);
        if left.iter().any(|l| l.data == short && l.id == e.id) {
            continue;
        }
        left.extend(entry(book, e, whose, by)?);
    }
    Ok(left)
}

/// Undoes the one change with this number in the history.
pub fn one(book: &Book, seq: i64, whose: Whose, by: &By) -> Result<Option<Left>, Fault> {
    let cond = "seq = ?1
           AND NOT EXISTS (SELECT 1 FROM karta_changes u WHERE u.undoes = karta_changes.seq)";
    let entries = log::read(book.desk.tx, cond, &[Cell::Integer(seq)])?;
    match entries.first() {
        Some(e) => entry(book, e, whose, by),
        // Its old values were deleted in the meantime, as `keep` or `forget` demand.
        None => Ok(None),
    }
}

fn entry(book: &Book, e: &Entry, whose: Whose, by: &By) -> Result<Option<Left>, Fault> {
    let why = match is_changed(book, e, whose)? {
        true => Some(SINCE.into()),
        false => match take_back(book, e, by) {
            Ok(why) => why,
            Err(Fault::Error(why)) => Some(why),
            Err(e) => return Err(e),
        },
    };
    Ok(why.map(|why| Left {
        data: e.data.rsplit('.').next().unwrap_or(&e.data).into(),
        id: e.id.clone(),
        why,
    }))
}

/// Was there a later change that is not part of what is undone?
fn is_changed(book: &Book, e: &Entry, whose: Whose) -> Result<bool, Fault> {
    let later = log::since(book.desk.tx, &e.data, &e.id, e.seq)?;
    Ok(later.iter().any(|l| match whose {
        Whose::Work(n) => l.by.work != Some(n),
        Whose::Event(n) => l.by.event != Some(n),
    }))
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
        return Ok(Some(SINCE.into()));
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
