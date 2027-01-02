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
use crate::value::Value;
use crate::work::{ACTIVE, Desk, Spare};

type Res<T> = Result<T, EngineError>;

/// A change, with what was there before.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Undo {
    /// The entry in the history of records, which knows what was there before.
    Row(i64),
    Act(i64),
    Work(i64),
    /// Something that was told to another agent.
    Event(i64),
}

/// What came of taking things back.
#[derive(Clone, Debug, Default)]
pub struct Taken {
    /// The names of stopped work, which must be settled.
    pub stopped: Vec<String>,
    /// What stays as it is, and why.
    pub left: Vec<String>,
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

    /// Takes back what this owner has done from number `from` on: its records, and its actions
    /// through their `undo`. Messages stay sent, and work that has begun goes on. Gives the
    /// names of stopped work, which must be settled.
    pub fn take_back(&self, agent: i64, owner: i64, from: i64) -> Res<Vec<String>> {
        let taken = self.back(agent, owner, from, false)?;
        for why in &taken.left {
            self.report(agent, why)?;
        }
        Ok(taken.stopped)
    }

    /// Takes back all that one owner has done over any number of turns, the last thing first:
    /// its records, the work it started, and its actions through their `undo`. The owner must
    /// have kept its notes, with `Frame::keep`.
    pub fn take_back_all(&self, agent: i64, owner: i64) -> Res<Taken> {
        self.back(agent, owner, 0, true)
    }

    /// The same from change number `from` on.
    pub fn take_back_from(&self, agent: i64, owner: i64, from: i64) -> Res<Taken> {
        self.back(agent, owner, from, true)
    }

    /// `begun`: also stops work that has begun, and names agents that were told something.
    fn back(&self, agent: i64, owner: i64, from: i64, begun: bool) -> Res<Taken> {
        let mut rows = Vec::new();
        let mut others = Vec::new();
        for what in self.notes(owner, from)? {
            match what {
                Undo::Row(seq) => rows.push(seq),
                other => others.push(other),
            }
        }
        // Branches note side by side, so only the history knows the order among them.
        rows.sort_unstable();
        let mut taken = Taken::default();
        for what in others.into_iter().rev() {
            match what {
                Undo::Act(id) => self.back_act(id, &mut taken)?,
                Undo::Work(id) => self.back_work(id, begun, &mut taken)?,
                Undo::Event(seq) => self.back_told(seq, begun, &mut taken)?,
                Undo::Row(_) => {}
            }
        }
        for seq in rows.into_iter().rev() {
            // Several changes of one record give the same reason once.
            if let Some(why) = self.back_row(agent, owner, seq)?
                && !taken.left.contains(&why)
            {
                taken.left.push(why);
            }
        }
        self.tx
            .prepare_cached("DELETE FROM karta_undo WHERE owner = ?1 AND n >= ?2")?
            .execute([owner, from])?;
        Ok(taken)
    }

    fn notes(&self, owner: i64, from: i64) -> Res<Vec<Undo>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT what FROM karta_undo WHERE owner = ?1 AND n >= ?2 ORDER BY n",
        )?;
        let rows = stmt.query_map([owner, from], |r| r.get::<_, String>(0))?;
        rows.map(|r| unjson(&r?)).collect()
    }

    fn back_act(&self, id: i64, taken: &mut Taken) -> Res<()> {
        let found: Option<(String, String)> = self
            .tx
            .prepare_cached("SELECT state, action FROM karta_actions WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        // A message that named a forgotten person. What can be undone is never deleted before.
        let Some((state, action)) = found else {
            return Ok(());
        };
        match state.as_str() {
            "asked" | "held" | "kept" => self.end_action(id, "cancelled", None, "")?,
            // A message cannot be taken back, and everybody knows that.
            // Reading changes nothing.
            _ if ["send", "File.read", "File.list"].contains(&action.as_str()) => {}
            "done" | "sending" | "recovering" => {
                if let Err(why) = self.undo_action(id)?
                    && !taken.left.contains(&why)
                {
                    taken.left.push(why);
                }
            }
            // It may still turn out that it was done.
            "unknown" => self.undo_later(id)?,
            _ => {}
        }
        Ok(())
    }

    fn back_work(&self, id: i64, started: bool, taken: &mut Taken) -> Res<()> {
        let sql = format!(
            "SELECT name FROM karta_work WHERE id = ?1
               AND (state IN ('queued','held') OR (?2 AND state IN {ACTIVE}))"
        );
        let name: Option<String> = self
            .tx
            .prepare_cached(&sql)?
            .query_row(params![id, started], |r| r.get(0))
            .optional()?;
        if let Some(name) = name {
            self.cancel_work(id, Spare::default())?;
            taken.stopped.push(name);
        }
        Ok(())
    }

    /// What the other agent has not seen yet, it never sees.
    fn back_told(&self, seq: i64, seen: bool, taken: &mut Taken) -> Res<()> {
        let sql = "DELETE FROM karta_events WHERE seq = ?1 AND stage IN ('new','told','held')";
        if self.tx.prepare_cached(sql)?.execute([seq])? > 0 || !seen {
            return Ok(());
        }
        let row: Option<(String, Option<String>)> = self
            .tx
            .prepare_cached("SELECT kind, target FROM karta_events WHERE seq = ?1")?
            .query_row([seq], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((event, target)) = row {
            let name = match target {
                Some(target) => {
                    let (kind, key): (String, Value) = unjson(&target)?;
                    format!("`{kind}({})`", key.show())
                }
                None => "The agent of a forgotten person".into(),
            };
            taken.left.push(match event.is_empty() {
                true => format!("{name} was already started"),
                false => format!("{name} was already told `{event}`"),
            });
        }
        Ok(())
    }

    /// Puts a record back, in whatever database it is, unless other code has changed it since.
    fn back_row(&self, agent: i64, owner: i64, seq: i64) -> Res<Option<String>> {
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
            Ok(left) => Ok(left.map(|l| l.show())),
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
