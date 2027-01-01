//! What it takes to go back: a list of changes, kept until they are final.
//!
//! Earlier turns are saved, so the database cannot undo them by itself. Each change of data,
//! each action and each started work is noted with its owner. `take_back` goes through the
//! notes from the newest to the oldest. It works for a `try`, for a turn that was moved aside
//! and for a branch of a `parallel for`, and for anything else that keeps its notes.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::store::{EngineError, json, unjson};
use crate::work::{Desk, Spare};

type Res<T> = Result<T, EngineError>;

/// A change, with what was there before.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Undo {
    Data {
        name: String,
        agent: i64,
        /// The number of the new record, if there is one.
        new: Option<i64>,
        old: Option<OldRow>,
    },
    Act(i64),
    Work(i64),
}

/// A record of `data` as it is saved.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OldRow {
    pub seq: i64,
    pub key: Option<String>,
    pub row: String,
    pub work: Option<i64>,
    pub at: i64,
}

impl Desk<'_> {
    /// Saves one change as number `n` of this owner.
    pub fn note(&self, owner: i64, n: i64, what: &Undo) -> Res<()> {
        self.tx
            .prepare_cached("INSERT OR REPLACE INTO undo (owner, n, what) VALUES (?1, ?2, ?3)")?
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
                    "SELECT n, what FROM undo WHERE owner = ?1 AND n >= ?2
                     ORDER BY n DESC LIMIT 1",
                )?
                .query_row([owner, from], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((n, what)) = last else {
                return Ok(names);
            };
            match unjson(&what)? {
                Undo::Data {
                    name,
                    agent: of,
                    new,
                    old,
                } => self.restore(agent, &name, of, new, old)?,
                Undo::Act(id) => {
                    let open: bool = self
                        .tx
                        .prepare_cached(
                            "SELECT state IN ('asked','held') FROM actions WHERE id = ?1",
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
                            "SELECT name FROM work WHERE id = ?1 AND state IN ('queued','held')",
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
                .prepare_cached("DELETE FROM undo WHERE owner = ?1 AND n = ?2")?
                .execute([owner, n])?;
        }
    }

    /// Puts a record back, unless other code has changed it since.
    fn restore(
        &self,
        agent: i64,
        name: &str,
        of: i64,
        new: Option<i64>,
        old: Option<OldRow>,
    ) -> Res<()> {
        let free = match (new, &old) {
            (Some(new), _) => {
                let gone = self
                    .tx
                    .prepare_cached("DELETE FROM data WHERE seq = ?1")?
                    .execute([new])?;
                gone > 0
            }
            (None, Some(old)) if old.key.is_some() => !self
                .tx
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM data
                                    WHERE name = ?1 AND agent = ?2 AND key = ?3)",
                )?
                .query_row(params![name, of, old.key], |r| r.get::<_, bool>(0))?,
            _ => true,
        };
        if !free {
            let name = name.rsplit('.').next().unwrap_or_default();
            return self.report(
                agent,
                &format!(
                    "A change to `{name}` was not taken back, because other code has changed the same record since"
                ),
            );
        }
        if let Some(o) = old {
            self.tx
                .prepare_cached(
                    "INSERT INTO data (seq, name, agent, key, row, work, at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?
                .execute(params![o.seq, name, of, o.key, o.row, o.work, o.at])?;
        }
        Ok(())
    }

    /// The changes of this owner are final.
    pub fn forget(&self, owner: i64) -> Res<()> {
        self.tx
            .prepare_cached("DELETE FROM undo WHERE owner = ?1")?
            .execute([owner])?;
        Ok(())
    }
}
