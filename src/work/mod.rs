//! Named work and actions as saved rows: starting, stopping and handing over results.
//!
//! Everything here runs inside a transaction that the caller commits.

mod agents;
mod asked;
pub mod asks;
mod beside;
mod cancel;
mod cleanup;
mod control;
mod details;
pub mod every;
mod flows;
mod listed;
mod local;
mod open;
mod questions;
mod undo;
pub mod wait;
pub mod whenever;

pub use asks::Answer;

use std::sync::atomic::AtomicBool;

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::program::{HIDDEN, Program};
use crate::records::outside::Outsides;
use crate::settings::Settings;
use crate::store::{EngineError, json, unjson, write_report};
use crate::turn::{Frame, WorkRef};
use crate::value::Value;

pub use asked::{Asked, Before};
pub(crate) use asked::{TALK_INNER, TALK_TEXT};
pub use control::{Change, entries, flows as all_flows, waiting_for};
pub(crate) use control::{forget as forget_flows, forget_asked};
pub use details::{Given, Start};
pub use flows::{Entry, Flow, LIVE, SCHEMA};
pub use listed::done_and_open;
pub(crate) use listed::{Listed, PICKED};
pub(crate) use open::{Due, Reminders};
pub(crate) use questions::QUOTES;
pub use questions::SCHEMA as QUESTIONS;
pub(crate) use undo::Batch;

type Res<T> = Result<T, EngineError>;

/// What a cancel must leave alone: things asked for in this very turn, or by a case for the
/// same event.
#[derive(Clone, Copy, Default)]
pub struct Spare {
    pub turn: Option<i64>,
    pub event: Option<i64>,
    /// The work that cancels. If that is its own end, it keeps what it has done, as with
    /// `return`. Others are cut off in the middle, so their open `try` is taken back.
    pub running: Option<i64>,
}

impl Spare {
    fn keeps(&self, turn: i64, by_case: bool, event: Option<i64>) -> bool {
        self.turn == Some(turn) || (by_case && event.is_some() && event == self.event)
    }
}

/// Finds a program by its hash. Work goes on with the code it started with.
pub trait Programs {
    fn get(&self, tx: &Connection, hash: &str) -> Res<std::sync::Arc<Program>>;
}

pub struct Desk<'a> {
    pub tx: &'a Connection,
    pub programs: &'a dyn Programs,
    /// The data in the file has the form of this one.
    pub newest: &'a Program,
    /// Tables in other databases.
    pub outside: &'a Outsides,
    pub now: i64,
    /// Set from outside when long code must end.
    pub stop: &'a AtomicBool,
    pub settings: &'a Settings,
    /// Where in the program the last failure was that nothing has handled.
    pub spot: &'a Spot,
}

/// The file and line of a failure, in words.
pub type Spot = std::cell::RefCell<String>;

impl Desk<'_> {
    /// The place of the last failure, to be put after the reason in a report. Only once.
    pub fn place(&self) -> String {
        self.spot.take()
    }
}

struct ActionRow {
    id: i64,
    turn: i64,
    by_case: bool,
    event: Option<i64>,
    state: String,
}

fn action_row(r: &Row) -> rusqlite::Result<ActionRow> {
    Ok(ActionRow {
        id: r.get(0)?,
        turn: r.get(1)?,
        by_case: r.get(2)?,
        event: r.get(3)?,
        state: r.get(4)?,
    })
}

pub const ACTIVE: &str =
    "('ready','moved','thinking','acting','branching','recovering','waiting','asking','woken')";
pub const BUSY: &str = "('ready','moved','thinking','acting','branching')";

impl Desk<'_> {
    pub fn agent_name(&self, agent: i64) -> Res<String> {
        let row: Option<(String, String)> = self
            .tx
            .prepare_cached("SELECT kind, key FROM karta_agents WHERE id = ?1")?
            .query_row([agent], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(match row {
            // What stands at the top of a program has no agent to name.
            Some((kind, _)) if kind == HIDDEN => String::new(),
            Some((kind, key)) => format!("{kind}({})", unjson::<Value>(&key)?.show()),
            None => String::new(),
        })
    }

    pub fn report(&self, agent: i64, text: &str) -> Res<()> {
        Ok(write_report(
            self.tx,
            self.now,
            &self.agent_name(agent)?,
            false,
            text,
        )?)
    }

    pub fn log(&self, agent: i64, text: &str) -> Res<()> {
        Ok(write_report(
            self.tx,
            self.now,
            &self.agent_name(agent)?,
            true,
            text,
        )?)
    }

    /// Gives the name to whoever should have it now. Called after anything that could free a
    /// name or add to its queue.
    ///
    /// An event with `interrupt` cancels the work that is busy, once that work has run its
    /// first turn since it started or woke. The test is made here, from what is saved, and
    /// not when the event arrives. So a burst of events ends the same way as slow ones, and
    /// a crash in between changes nothing.
    pub fn settle(&self, agent: i64, name: &str) -> Res<()> {
        self.look_at_asks(agent)?;
        loop {
            let busy: Option<(i64, i64)> = self
                .tx
                .prepare_cached(&format!(
                    "SELECT id, CASE cleanup WHEN 1 THEN 0 ELSE turns END FROM karta_work WHERE agent = ?1 AND name = ?2 AND state IN {BUSY}"
                ))?
                .query_row(params![agent, name], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some((id, turns)) = busy {
                let interrupted: bool = turns > 0
                    && self
                        .tx
                        .prepare_cached(
                            "SELECT EXISTS (SELECT 1 FROM karta_work WHERE agent = ?1 AND name = ?2
                               AND state = 'queued' AND policy = 'Interrupt')",
                        )?
                        .query_row(params![agent, name], |r| r.get(0))?;
                if !interrupted {
                    return Ok(());
                }
                self.log(agent, &format!("`{name}` was interrupted by a newer event"))?;
                for other in self.cancel_work(id, Spare::default())? {
                    self.settle(agent, &other)?;
                }
                continue;
            }
            let woken: Option<i64> = self
                .tx
                .prepare_cached(
                    "SELECT id FROM karta_work WHERE agent = ?1 AND name = ?2 AND state = 'woken'
                     ORDER BY id LIMIT 1",
                )?
                .query_row(params![agent, name], |r| r.get(0))
                .optional()?;
            if let Some(id) = woken {
                self.tx
                    .prepare_cached(
                        "UPDATE karta_work SET state = 'ready', turns = 0 WHERE id = ?1",
                    )?
                    .execute([id])?;
                return Ok(());
            }
            return self.start_next(agent, name);
        }
    }

    fn start_next(&self, agent: i64, name: &str) -> Res<()> {
        struct Queued {
            id: i64,
            is_on: bool,
            place: usize,
            program: String,
            policy: String,
            inputs: String,
            event: Option<i64>,
        }
        let mut stmt = self.tx.prepare_cached(
            "SELECT id, is_on, place, program, policy, inputs, event FROM karta_work
             WHERE agent = ?1 AND name = ?2 AND state = 'queued' ORDER BY id",
        )?;
        let mut rows = stmt.query_map(params![agent, name], |r| {
            Ok(Queued {
                id: r.get(0)?,
                is_on: r.get(1)?,
                place: r.get(2)?,
                program: r.get(3)?,
                policy: r.get(4)?,
                inputs: r.get(5)?,
                event: r.get(6)?,
            })
        })?;
        let Some(first) = rows.next().transpose()? else {
            return Ok(());
        };
        let mut inputs: Vec<Value> = unjson(&first.inputs)?;
        let mut event = first.event;
        if first.policy == "Merge" {
            // Everything waiting for this same handler is given to it together, oldest first.
            let mut all = std::mem::take(&mut inputs);
            for next in rows {
                let next = next?;
                if (next.is_on, next.place) != (first.is_on, first.place)
                    || next.program != first.program
                {
                    break;
                }
                all.extend(unjson::<Vec<Value>>(&next.inputs)?);
                let last = event.max(next.event);
                self.ask_merged(event, last)?;
                self.ask_merged(next.event, last)?;
                event = last;
                self.tx
                    .prepare_cached("UPDATE karta_work SET state = 'merged' WHERE id = ?1")?
                    .execute([next.id])?;
            }
            inputs = vec![Value::List(all)];
            // Its `cleanup` is given the same.
            self.tx
                .prepare_cached("UPDATE karta_work SET inputs = ?2 WHERE id = ?1")?
                .execute(params![first.id, json(&inputs)])?;
        }
        let program = self.programs.get(self.tx, &first.program)?;
        let (kind, key, start): (String, String, String) = self
            .tx
            .prepare_cached("SELECT kind, key, start FROM karta_agents WHERE id = ?1")?
            .query_row([agent], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let place = WorkRef {
            is_on: first.is_on,
            place: first.place,
        };
        let code = place.code(&program, &kind)?;
        let mut frame = Frame::new(code.slots, unjson(&key)?, unjson(&start)?);
        for (i, v) in inputs.into_iter().enumerate() {
            frame.set(crate::program::FIRST_SLOT + i, v);
        }
        place.begin(&program, &kind, first.id, &mut frame);
        self.tx
            .prepare_cached(
                "UPDATE karta_work SET state = 'ready', turns = 0, frame = ?2, event = ?3 WHERE id = ?1",
            )?
            .execute(params![first.id, json(&frame), event])?;
        Ok(())
    }

    /// Ends an action. Its place goes back only if it certainly did not happen. The result
    /// goes to the work that waits for it. If none does, a bad one is reported.
    pub fn end_action(&self, id: i64, state: &str, result: Option<Value>, why: &str) -> Res<()> {
        self.tx
            .prepare_cached(
                "UPDATE karta_actions SET state = ?2, result = ?3, next = NULL WHERE id = ?1",
            )?
            .execute(params![id, state, result.as_ref().map(json)])?;
        if matches!(state, "blocked" | "failed" | "cancelled") {
            self.tx
                .prepare_cached("DELETE FROM karta_places WHERE action = ?1")?
                .execute([id])?;
        }
        let (agent, action): (i64, String) = self
            .tx
            .prepare_cached("SELECT agent, action FROM karta_actions WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if matches!(state, "failed" | "cancelled") {
            let why = if why.is_empty() { state } else { why };
            self.lose_question(id, why)?;
        }
        self.look_at_asks(agent)?;
        if state == "cancelled" {
            return self.log(
                agent,
                &format!("`{action}` was cancelled before it was sent"),
            );
        }
        let Some(result) = result else { return Ok(()) };
        let why = if why.is_empty() {
            String::new()
        } else {
            format!(": {why}")
        };
        if self.hand_over(id, &result)? {
            if state != "done" {
                self.log(agent, &format!("`{action}` {}{why}", self.ending(&result)))?;
            }
        } else if state != "done" {
            self.report(agent, &format!("`{action}` {}{why}", self.ending(&result)))?;
        }
        Ok(())
    }

    /// Gives a result to the work that is paused on this action, if there is one.
    pub fn hand_over(&self, action: i64, result: &Value) -> Res<bool> {
        let row: Option<(i64, i64, String, String, String)> = self
            .tx
            .prepare_cached(
                "SELECT id, agent, name, state, frame FROM karta_work
                 WHERE id = (SELECT work FROM karta_actions WHERE id = ?1) AND action = ?1
                   AND state IN ('acting','recovering')",
            )?
            .query_row([action], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()?;
        let Some((work, agent, name, state, frame)) = row else {
            return Ok(false);
        };
        let state = if state == "acting" { "ready" } else { "woken" };
        self.resume(work, &frame, result.clone(), state)?;
        self.settle(agent, &name)?;
        Ok(true)
    }

    pub fn resume(&self, work: i64, frame: &str, value: Value, state: &str) -> Res<()> {
        let mut frame = Frame::read(frame)?;
        frame.push(value);
        self.tx
            .prepare_cached(
                "UPDATE karta_work SET state = ?2, frame = ?3, think = NULL, action = NULL WHERE id = ?1",
            )?
            .execute(params![work, state, json(&frame)])?;
        Ok(())
    }

    /// The result of an action was lost. It will be sent again at `next`, and until then its
    /// work leaves the name free.
    pub fn lose_action(&self, id: i64, next: i64) -> Res<()> {
        let stop: bool = self
            .tx
            .prepare_cached("SELECT stop FROM karta_actions WHERE id = ?1")?
            .query_row([id], |r| r.get(0))?;
        if stop {
            return self.end_action(
                id,
                "unknown",
                Some(Value::variant("Unknown", None)),
                "the result was lost, and its work was cancelled, so it is not sent again",
            );
        }
        self.tx
            .prepare_cached(
                "UPDATE karta_actions SET state = 'recovering', next = ?2 WHERE id = ?1",
            )?
            .execute(params![id, next])?;
        let row: Option<(i64, i64, String)> = self
            .tx
            .prepare_cached(
                "SELECT id, agent, name FROM karta_work WHERE action = ?1 AND state = 'acting'",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        if let Some((work, agent, name)) = row {
            self.tx
                .prepare_cached("UPDATE karta_work SET state = 'recovering' WHERE id = ?1")?
                .execute([work])?;
            self.settle(agent, &name)?;
        }
        Ok(())
    }
}
