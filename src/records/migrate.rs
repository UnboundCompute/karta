//! Changes saved records over to a new program when that loses something, for `karta migrate`.

use std::path::Path;

use super::shape::{self, Loss};
use crate::program::Program;
use crate::store::{self, EngineError, Fault};

/// What came of it.
#[derive(Debug, PartialEq)]
pub enum Done {
    /// Nothing is lost, and the records have the new form now.
    Fits,
    Changed,
    /// The answer was no.
    Left,
}

/// Shows `ask` what would be lost. The file is not locked while it asks, so the losses are
/// counted again after a yes, and must still be the same.
pub fn migrate(
    path: &Path,
    program: &Program,
    now: i64,
    ask: impl FnOnce(&[Loss]) -> bool,
) -> Result<Done, String> {
    let conn = store::connect(path, true).map_err(|e| e.to_string())?;
    let change = |accepted: &[Loss]| -> Result<Vec<Loss>, Fault> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let lost = store::prepare(&conn)
            .map_err(Fault::from)
            .and_then(|()| shape::prepare(&conn, program, now));
        match &lost {
            Ok(lost) if lost == accepted => {
                // An engine that still runs on this file must not go on with the old form.
                store::take_over(&conn)?;
                conn.execute_batch("COMMIT")?;
            }
            _ => conn.execute_batch("ROLLBACK")?,
        }
        lost
    };
    let change = |accepted: &[Loss]| {
        change(accepted).map_err(|why| match why {
            Fault::Error(why) => why,
            Fault::Engine(why) => EngineError::to_string(&why),
        })
    };
    let lost = change(&[])?;
    if lost.is_empty() {
        return Ok(Done::Fits);
    }
    if !ask(&lost) {
        return Ok(Done::Left);
    }
    if change(&lost)? != lost {
        return Err(
            "The records have changed in the meantime. Nothing was done, run this again".into(),
        );
    }
    // What was given up must not stay in the file next to the main one.
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    Ok(Done::Changed)
}
