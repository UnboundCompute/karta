//! What it takes to go back: a list of changes, kept until they are final.
//!
//! Earlier turns are saved, so the database cannot undo them by itself. Each change of data,
//! each action and each started work is noted with its owner. `take_back` goes through the
//! notes from the newest to the oldest. It works for a `try`, for a turn that was moved aside
//! and for a branch of a `parallel for`, and for anything else that keeps its notes.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::records::book::Book;
use crate::records::log::By;
use crate::records::undo::{self, Whose};
use crate::store::{EngineError, Fault, json, unjson};
use crate::work::{Desk, Spare};

type Res<T> = Result<T, EngineError>;

/// A change, with what was there before.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Undo {
    /// The entry in the history of records, which knows what was there before.
    Row(i64),
    Act(i64),
    Work(i64),
}

impl Desk<'_> {
    /// Saves one change as number `n` of this owner.
    pub fn note(&self, owner: i64, n: i64, what: &Undo) -> Res<()> {
        self.tx
            .prepare_cached(
                "INSERT OR REPLACE INTO karta_undo (owner, n, what) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![owner, n, json(what)])?;
        Ok(())
    }

    /// Takes back everything of this owner from number `from` on. What was sent stays sent.
    /// Gives the names of stopped work, which must be settled.
    pub fn take_back(&self, agent: i64, owner: i64, from: i64) -> Res<Vec<String>> {
        let mut names = Vec::new();
        loop {
            let last: Option<(i64, String)> = self
                .tx
                .prepare_cached(
                    "SELECT n, what FROM karta_undo WHERE owner = ?1 AND n >= ?2
                     ORDER BY n DESC LIMIT 1",
                )?
                .query_row([owner, from], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((n, what)) = last else {
                return Ok(names);
            };
            match unjson(&what)? {
                Undo::Row(seq) => self.take_back_row(agent, owner, seq)?,
                Undo::Act(id) => {
                    let open: bool = self
                        .tx
                        .prepare_cached(
                            "SELECT state IN ('asked','held') FROM karta_actions WHERE id = ?1",
                        )?
                        .query_row([id], |r| r.get(0))?;
                    if open {
                        self.end_action(id, "cancelled", None, "")?;
                    }
                }
                Undo::Work(id) => {
                    let name: Option<String> = self
                        .tx
                        .prepare_cached(
                            "SELECT name FROM karta_work WHERE id = ?1 AND state IN ('queued','held')",
                        )?
                        .query_row([id], |r| r.get(0))
                        .optional()?;
                    if let Some(name) = name {
                        self.cancel_work(id, Spare::default())?;
                        names.push(name);
                    }
                }
            }
            self.tx
                .prepare_cached("DELETE FROM karta_undo WHERE owner = ?1 AND n = ?2")?
                .execute([owner, n])?;
        }
    }

    /// Puts a record back, in whatever database it is, unless other code has changed it since.
    fn take_back_row(&self, agent: i64, owner: i64, seq: i64) -> Res<()> {
        let work = (owner > 0).then_some(owner);
        let event = (owner < 0).then_some(-owner);
        let by = By {
            agent: self.agent_name(agent)?,
            work,
            event,
            ..By::default()
        };
        let whose = match work {
            Some(work) => Whose::Work(work),
            None => Whose::Event(-owner),
        };
        match undo::one(&Book { desk: self }, seq, whose, &by) {
            Ok(None) => Ok(()),
            Ok(Some(left)) => self.report(agent, &left.show()),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => Err(EngineError::Other(why)),
        }
    }

    /// The changes of this owner are final.
    pub fn forget(&self, owner: i64) -> Res<()> {
        self.tx
            .prepare_cached("DELETE FROM karta_undo WHERE owner = ?1")?
            .execute([owner])?;
        Ok(())
    }
}
