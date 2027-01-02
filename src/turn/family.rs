//! The work that belongs to other work: the branches of its `parallel for`, and what it began
//! with `do`. Until the other work is final, all of it is taken back together.

use rusqlite::{OptionalExtension, params};

use super::undo::Undo;
use crate::store::{EngineError, unjson};
use crate::work::{ACTIVE, Desk};

type Res<T> = Result<T, EngineError>;

/// What one owner and all that belongs to it have done.
#[derive(Default)]
pub(super) struct Family {
    /// The work that belongs to the owner, without the owner itself.
    pub works: Vec<i64>,
    pub rows: Vec<i64>,
    pub acts: Vec<i64>,
    pub told: Vec<i64>,
}

impl Desk<'_> {
    /// Hands out the notes of this owner from number `from` on, and all notes of what belongs
    /// to it. They are deleted, as the caller takes everything back.
    pub(super) fn gather(&self, owner: i64, from: i64) -> Res<Family> {
        let mut all = Family::default();
        // Not by calling itself, since work may have begun work thousands of times.
        let mut next = vec![(owner, from)];
        while let Some((id, from)) = next.pop() {
            if id != owner {
                all.works.push(id);
            }
            for what in self.notes(id, from)? {
                match what {
                    Undo::Row(seq) => all.rows.push(seq),
                    Undo::Act(id) => all.acts.push(id),
                    Undo::Event(seq) => all.told.push(seq),
                    Undo::Work(id) => next.push((id, 0)),
                }
            }
            self.tx
                .prepare_cached("DELETE FROM karta_undo WHERE owner = ?1 AND n >= ?2")?
                .execute([id, from])?;
            next.extend(self.branches_of(id, true)?.into_iter().map(|id| (id, 0)));
        }
        if owner > 0 {
            // A later change by one of them must not keep an earlier one from being taken back.
            let sql = "UPDATE karta_changes SET work = ?2 WHERE work = ?1";
            let mut stmt = self.tx.prepare_cached(sql)?;
            for id in &all.works {
                stmt.execute([*id, owner])?;
            }
        }
        Ok(all)
    }

    fn notes(&self, owner: i64, from: i64) -> Res<Vec<Undo>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT what FROM karta_undo WHERE owner = ?1 AND n >= ?2 ORDER BY n",
        )?;
        let rows = stmt.query_map([owner, from], |r| r.get::<_, String>(0))?;
        rows.map(|r| unjson(&r?)).collect()
    }

    /// The branches whose changes are not those of this work yet.
    fn branches_of(&self, id: i64, active: bool) -> Res<Vec<i64>> {
        let mut stmt = self.tx.prepare_cached(&format!(
            "SELECT w.id FROM karta_work w WHERE w.parent = ?1 AND CASE WHEN w.state IN {ACTIVE}
               THEN ?2 ELSE EXISTS (SELECT 1 FROM karta_undo u WHERE u.owner = w.id) END"
        ))?;
        let all = stmt.query_map(params![id, active], |r| r.get(0))?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// This owner may take back what the work does, until it is final.
    pub(super) fn keep_for(&self, id: i64, owner: i64) -> Res<()> {
        self.tx
            .prepare_cached("UPDATE karta_work SET kept_by = ?2 WHERE id = ?1")?
            .execute([id, owner])?;
        Ok(())
    }

    /// May other work still take back what this one does?
    pub(crate) fn belongs(&self, id: i64) -> Res<bool> {
        Ok(self
            .tx
            .prepare_cached(
                "SELECT parent IS NOT NULL OR kept_by IS NOT NULL FROM karta_work WHERE id = ?1",
            )?
            .query_row([id], |r| r.get(0))
            .optional()?
            .unwrap_or(false))
    }

    /// The changes of this owner are final, and so are those of the work it began. What of
    /// that still runs drops its notes at its next turn.
    pub fn forget(&self, owner: i64) -> Res<()> {
        self.forget_from(owner, 0)
    }

    /// The same for its changes from number `from` on.
    pub(super) fn forget_from(&self, owner: i64, from: i64) -> Res<()> {
        let mut next = vec![(owner, from)];
        while let Some((id, from)) = next.pop() {
            for what in self.notes(id, from)? {
                let Undo::Work(work) = what else { continue };
                let over: Option<bool> = self
                    .tx
                    .prepare_cached(&format!(
                        "UPDATE karta_work SET kept_by = NULL WHERE id = ?1 AND kept_by = ?2
                         RETURNING state NOT IN {ACTIVE} AND state NOT IN ('queued','held')"
                    ))?
                    .query_row([work, id], |r| r.get(0))
                    .optional()?;
                if over == Some(true) {
                    next.push((work, 0));
                }
            }
            self.tx
                .prepare_cached("DELETE FROM karta_undo WHERE owner = ?1 AND n >= ?2")?
                .execute([id, from])?;
            // Nobody knows which part of the work a branch belongs to, unless it is all of it.
            if from == 0 {
                next.extend(self.branches_of(id, false)?.into_iter().map(|id| (id, 0)));
            }
        }
        Ok(())
    }
}
