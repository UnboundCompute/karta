//! Deletes records that are older than their `keep` time.

use rusqlite::params;

use super::book::{ANYONE, Book};
use super::log;
use super::names::quote;
use crate::program::Program;
use crate::store::Fault;
use crate::value::RowId;
use crate::work::Desk;

type Res<T> = Result<T, Fault>;

/// Looked at in one step, so that no step holds up the others.
const SOME: usize = 200;
/// When to look again at the latest, for records that were only kept because others point to
/// them, and for private values of work that has ended.
const AGAIN: i64 = 3_600_000;

/// Where the deleting has got to. Starts from the front after a crash, which does no harm.
#[derive(Clone, Copy, Default)]
pub struct Sweep {
    /// Nothing is due before this time.
    pub due: i64,
    table: usize,
    after: (i64, i64),
    deleted: bool,
    held: bool,
}

impl Sweep {
    pub fn is_due(&self, now: i64) -> bool {
        self.due <= now
    }

    pub fn soon(self, now: i64) -> Sweep {
        Sweep { due: now, ..self }
    }

    /// Looks at some records, and gives the place to go on from.
    pub fn step(mut self, desk: &Desk, program: &Program) -> Res<Sweep> {
        let now = desk.now;
        let kept = program.data.iter().filter(|d| d.more.outside.is_none());
        let kept: Vec<_> = kept.filter_map(|d| Some((d, d.more.keep?))).collect();
        let Some((def, keep)) = kept.get(self.table).copied() else {
            return Ok(Sweep {
                due: self.next(desk, &kept)?,
                ..Sweep::default()
            });
        };
        let before = now.saturating_sub(keep);
        let sql = format!(
            "SELECT changed_at, id FROM {} WHERE changed_at < ?1 AND (changed_at, id) > (?2, ?3)
             ORDER BY changed_at, id LIMIT {SOME}",
            quote(&def.name)
        );
        let rows: Vec<(i64, i64)> = desk
            .tx
            .prepare_cached(&sql)?
            .query_map(params![before, self.after.0, self.after.1], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        let book = Book { desk };
        let table = book.table(def, ANYONE)?;
        for (at, id) in &rows {
            self.after = (*at, *id);
            let id = RowId::Int(*id);
            if book.holders(def, &id)?.is_empty() {
                table.delete(&id)?;
                log::forget_record(desk.tx, &def.name, &id)?;
                self.deleted = true;
            } else {
                self.held = true;
            }
        }
        if rows.len() < SOME {
            // Also what is left of records that were removed, and old values of those that stay.
            desk.tx
                .prepare_cached("DELETE FROM karta_changes WHERE data = ?1 AND at < ?2")?
                .execute(params![def.name, before])?;
            self.table += 1;
            self.after = (0, 0);
        }
        Ok(self)
    }

    fn next(&self, desk: &Desk, kept: &[(&crate::program::DataDef, i64)]) -> Res<i64> {
        if self.held && self.deleted {
            // What pointed to them may be gone now.
            return Ok(desk.now);
        }
        let mut next = desk.now.saturating_add(AGAIN);
        for (def, keep) in kept {
            let sql = format!(
                "SELECT MIN(t) FROM (SELECT MIN(changed_at) AS t FROM {} WHERE changed_at >= ?2
                   UNION ALL SELECT MIN(at) FROM karta_changes WHERE data = ?1 AND at >= ?2)",
                quote(&def.name)
            );
            let first: Option<i64> = desk
                .tx
                .prepare_cached(&sql)?
                .query_row(params![def.name, desk.now.saturating_sub(*keep)], |r| {
                    r.get(0)
                })?;
            // A record that is added later is due later than this.
            let first = first.unwrap_or(desk.now).saturating_add(*keep);
            next = next.min(first.saturating_add(1));
        }
        Ok(next)
    }
}
