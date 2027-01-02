//! Taking back an action that is done.

use rusqlite::{OptionalExtension, params};

use super::Desk;
use crate::store::EngineError;

type Res<T> = Result<T, EngineError>;

/// Actions that are taken back together. The one that was done last is undone first.
#[derive(Clone, Copy, Debug)]
pub struct Batch {
    order: i64,
    /// The work that takes them back, or an event with a minus.
    by: Option<i64>,
}

impl Desk<'_> {
    /// For all that is taken back now, by this owner if there is one.
    pub fn undo_batch(&self, by: Option<i64>) -> Res<Batch> {
        let sql = "SELECT COALESCE(MAX(undo_order), 0) + 1 FROM karta_action_code
                   WHERE undo_order IS NOT NULL";
        let order = self.tx.prepare_cached(sql)?.query_row([], |r| r.get(0))?;
        Ok(Batch { order, by })
    }

    /// Asks for the `undo` of a finished action, inside the transaction of the caller. The
    /// engine runs it once that is saved, and again until it has an answer. Asking twice is the
    /// same as asking once. The inner error says why it cannot be undone.
    pub fn undo_action(&self, id: i64, batch: Batch) -> Res<Result<(), String>> {
        let row: Option<(String, String, Option<String>)> = self
            .tx
            .prepare_cached(
                "SELECT a.action, a.state, o.undo FROM karta_actions a
                 LEFT JOIN karta_action_code o ON o.action = a.id WHERE a.id = ?1",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((action, state, undo)) = row else {
            return Ok(Err(format!("There is no action number {id}")));
        };
        // Its result is not known yet. If it turns out to be done, it is undone then.
        if ["sending", "recovering"].contains(&state.as_str()) {
            self.undo_later(id, batch)?;
            return Ok(Ok(()));
        }
        if state != "done" {
            return Ok(Err(format!(
                "`{action}` cannot be undone, because it is not done. It is {state}"
            )));
        }
        match undo.as_deref() {
            None => return Ok(Err(format!("`{action}` has no `undo`"))),
            Some("ready") => {}
            Some(_) => return Ok(Ok(())),
        }
        // One that was to be undone as soon as it was done keeps its place among the others.
        self.tx
            .prepare_cached(
                "UPDATE karta_action_code SET undo = 'asked', undo_key = lower(hex(randomblob(16))),
                   undo_order = COALESCE(undo_order, ?2), undo_for = COALESCE(undo_for, ?3)
                 WHERE action = ?1",
            )?
            .execute(params![id, batch.order, batch.by])?;
        Ok(Ok(()))
    }

    /// Undoes the action as soon as it is known that it was done.
    pub(crate) fn undo_later(&self, id: i64, batch: Batch) -> Res<()> {
        self.tx
            .prepare_cached(
                "UPDATE karta_action_code SET undo = 'after', undo_order = ?2, undo_for = ?3
                 WHERE action = ?1",
            )?
            .execute(params![id, batch.order, batch.by])?;
        Ok(())
    }
}
