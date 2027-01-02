//! Taking back an action that is done.

use rusqlite::{OptionalExtension, params};

use super::Desk;
use crate::store::EngineError;

impl Desk<'_> {
    /// Asks for the `undo` of a finished action, inside the transaction of the caller. The
    /// engine runs it once that is saved, and again until it has an answer. Actions are
    /// undone in the order of these calls. Asking twice is the same as asking once. The inner
    /// error says why it cannot be undone.
    pub fn undo_action(&self, id: i64) -> Result<Result<(), String>, EngineError> {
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
            self.undo_later(id)?;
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
        self.tx
            .prepare_cached(
                "UPDATE karta_action_code SET undo = 'asked', undo_key = lower(hex(randomblob(16))),
                   undo_order = (SELECT COALESCE(MAX(undo_order), 0) + 1 FROM karta_action_code)
                 WHERE action = ?1",
            )?
            .execute(params![id])?;
        Ok(Ok(()))
    }

    /// Undoes the action as soon as it is known that it was done.
    pub(crate) fn undo_later(&self, id: i64) -> Result<(), EngineError> {
        self.tx
            .prepare_cached("UPDATE karta_action_code SET undo = 'after' WHERE action = ?1")?
            .execute(params![id])?;
        Ok(())
    }
}
