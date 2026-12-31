//! Named work and actions as saved rows: starting, stopping and handing over results.
//!
//! Everything here runs inside a transaction that the caller commits.

use crate::program::Program;
use crate::store::{EngineError, json, unjson, write_report};
use crate::turn::{Frame, WorkRef};
use crate::value::Value;
use rusqlite::{Connection, OptionalExtension, Row, params};

type Res<T> = Result<T, EngineError>;

/// What a cancel must leave alone: things asked for in this very turn, or by a case for the
/// same event.
#[derive(Clone, Copy, Default)]
pub struct Spare {
    pub turn: Option<i64>,
    pub event: Option<i64>,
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
    pub now: i64,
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

const ACTIVE: &str = "('ready','thinking','acting','recovering','waiting','woken')";
const BUSY: &str = "('ready','thinking','acting')";

impl Desk<'_> {
    pub fn agent_name(&self, agent: i64) -> Res<String> {
        let row: Option<(String, String)> = self
            .tx
            .prepare_cached("SELECT kind, key FROM agents WHERE id = ?1")?
            .query_row([agent], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(match row {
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
        loop {
            let busy: Option<(i64, i64)> = self
                .tx
                .prepare_cached(&format!(
                    "SELECT id, turns FROM work WHERE agent = ?1 AND name = ?2 AND state IN {BUSY}"
                ))?
                .query_row(params![agent, name], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some((id, turns)) = busy {
                let interrupted: bool = turns > 0
                    && self
                        .tx
                        .prepare_cached(
                            "SELECT EXISTS (SELECT 1 FROM work WHERE agent = ?1 AND name = ?2
                               AND state = 'queued' AND policy = 'Interrupt')",
                        )?
                        .query_row(params![agent, name], |r| r.get(0))?;
                if !interrupted {
                    return Ok(());
                }
                self.log(agent, &format!("`{name}` was interrupted by a newer event"))?;
                self.cancel_work(id, Spare::default())?;
                continue;
            }
            let woken: Option<i64> = self
                .tx
                .prepare_cached(
                    "SELECT id FROM work WHERE agent = ?1 AND name = ?2 AND state = 'woken'
                     ORDER BY id LIMIT 1",
                )?
                .query_row(params![agent, name], |r| r.get(0))
                .optional()?;
            if let Some(id) = woken {
                self.tx
                    .prepare_cached("UPDATE work SET state = 'ready', turns = 0 WHERE id = ?1")?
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
            "SELECT id, is_on, place, program, policy, inputs, event FROM work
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
                event = event.max(next.event);
                self.tx
                    .prepare_cached("UPDATE work SET state = 'merged' WHERE id = ?1")?
                    .execute([next.id])?;
            }
            inputs = vec![Value::List(all)];
        }
        let program = self.programs.get(self.tx, &first.program)?;
        let (kind, key, start): (String, String, String) = self
            .tx
            .prepare_cached("SELECT kind, key, start FROM agents WHERE id = ?1")?
            .query_row([agent], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let code = WorkRef {
            is_on: first.is_on,
            place: first.place,
        }
        .code(&program, &kind)?;
        let mut frame = Frame::new(code.slots, unjson(&key)?, unjson(&start)?);
        for (i, v) in inputs.into_iter().enumerate() {
            frame.set(crate::program::FIRST_SLOT + i, v);
        }
        self.tx
            .prepare_cached(
                "UPDATE work SET state = 'ready', turns = 0, frame = ?2, event = ?3 WHERE id = ?1",
            )?
            .execute(params![first.id, json(&frame), event])?;
        Ok(())
    }

    /// Stops one piece of work: its AI call, and the actions it left waiting. Does not settle
    /// its name.
    pub fn cancel_work(&self, id: i64, spare: Spare) -> Res<()> {
        self.tx
            .prepare_cached("UPDATE work SET state = 'cancelled', frame = NULL WHERE id = ?1")?
            .execute([id])?;
        self.tx
            .prepare_cached(
                "UPDATE thinks SET state = 'dropped' WHERE work = ?1 AND state = 'asked'",
            )?
            .execute([id])?;
        let sql = "SELECT id, turn, by_case, event, state FROM actions
                   WHERE work = ?1 AND state IN ('asked','sending','recovering')";
        self.stop_actions(sql, id, spare)
    }

    fn stop_actions(&self, sql: &str, param: i64, spare: Spare) -> Res<()> {
        let rows: Vec<ActionRow> = self
            .tx
            .prepare_cached(sql)?
            .query_map([param], action_row)?
            .collect::<Result<_, _>>()?;
        for a in rows {
            if spare.keeps(a.turn, a.by_case, a.event) {
                continue;
            }
            match a.state.as_str() {
                "asked" => self.end_action(a.id, "cancelled", None, "")?,
                // It may already have happened. It is not sent again, so the truth can only
                // come from an attempt that is still out.
                "sending" => {
                    self.tx
                        .prepare_cached("UPDATE actions SET stop = 1 WHERE id = ?1")?
                        .execute([a.id])?;
                }
                _ => self.end_action(
                    a.id,
                    "unknown",
                    Some(Value::variant("Unknown", None)),
                    "its work was cancelled before the result was known",
                )?,
            }
        }
        Ok(())
    }

    /// Stops all work of a name, with any key. Events still waiting for it are kept.
    /// Gives the full names that must be settled.
    pub fn cancel_name(
        &self,
        agent: i64,
        base: &str,
        me: Option<i64>,
        spare: Spare,
    ) -> Res<Vec<String>> {
        self.cancel_where(agent, Some(base), me, spare)
    }

    /// Stops all work, drops waiting events older than the one that caused this turn, and
    /// drops every unsent action of the agent.
    pub fn cancel_all(&self, agent: i64, me: Option<i64>, spare: Spare) -> Res<Vec<String>> {
        let names = self.cancel_where(agent, None, me, spare)?;
        let sender: Option<String> = match spare.event {
            Some(e) => self
                .tx
                .prepare_cached("SELECT sender FROM events WHERE seq = ?1")?
                .query_row([e], |r| r.get(0))
                .optional()?,
            None => None,
        };
        let dropped: Vec<(i64, String, String)> = self
            .tx
            .prepare_cached(
                "SELECT w.id, e.sender, e.id FROM work w JOIN events e ON e.seq = w.event
                 WHERE w.agent = ?1 AND w.state = 'queued' AND w.is_on AND w.event < ?2",
            )?
            .query_map(params![agent, spare.event.unwrap_or(0)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        for (id, from, event) in dropped {
            self.tx
                .prepare_cached("UPDATE work SET state = 'dropped' WHERE id = ?1")?
                .execute([id])?;
            let text = format!("The waiting event {event} from {from} was dropped by `cancel all`");
            if Some(&from) == sender.as_ref() {
                self.log(agent, &text)?;
            } else {
                self.report(agent, &text)?;
            }
        }
        let sql = "SELECT id, turn, by_case, event, state FROM actions
                   WHERE agent = ?1 AND state IN ('asked','sending','recovering')";
        self.stop_actions(sql, agent, spare)?;
        Ok(names)
    }

    fn cancel_where(
        &self,
        agent: i64,
        base: Option<&str>,
        me: Option<i64>,
        spare: Spare,
    ) -> Res<Vec<String>> {
        type R = (i64, String, i64, bool, Option<i64>);
        let rows: Vec<R> = self
            .tx
            .prepare_cached(&format!(
                "SELECT id, name, turn, by_case, event FROM work
                 WHERE agent = ?1 AND (?2 IS NULL OR base = ?2)
                   AND (state IN {ACTIVE} OR (state = 'queued' AND NOT is_on))"
            ))?
            .query_map(params![agent, base], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        let mut names = Vec::new();
        for (id, name, turn, by_case, event) in rows {
            if me != Some(id) && spare.keeps(turn, by_case, event) {
                continue;
            }
            self.cancel_work(id, spare)?;
            names.push(name);
        }
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// Ends an action. Its place goes back only if it certainly did not happen. The result
    /// goes to the work that waits for it. If none does, a bad one is reported.
    pub fn end_action(&self, id: i64, state: &str, result: Option<Value>, why: &str) -> Res<()> {
        self.tx
            .prepare_cached(
                "UPDATE actions SET state = ?2, result = ?3, next = NULL WHERE id = ?1",
            )?
            .execute(params![id, state, result.as_ref().map(json)])?;
        if matches!(state, "blocked" | "failed" | "cancelled") {
            self.tx
                .prepare_cached("DELETE FROM places WHERE action = ?1")?
                .execute([id])?;
        }
        let (agent, action): (i64, String) = self
            .tx
            .prepare_cached("SELECT agent, action FROM actions WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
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
                self.log(
                    agent,
                    &format!("`{action}` ended as {}{why}", result.show()),
                )?;
            }
        } else if state != "done" {
            self.report(
                agent,
                &format!("`{action}` ended as {}{why}", result.show()),
            )?;
        }
        Ok(())
    }

    /// Gives a result to the work that is paused on this action, if there is one.
    pub fn hand_over(&self, action: i64, result: &Value) -> Res<bool> {
        let row: Option<(i64, i64, String, String, String)> = self
            .tx
            .prepare_cached(
                "SELECT id, agent, name, state, frame FROM work
                 WHERE id = (SELECT work FROM actions WHERE id = ?1) AND action = ?1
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
        let mut frame: Frame = unjson(frame)?;
        frame.push(value);
        self.tx
            .prepare_cached(
                "UPDATE work SET state = ?2, frame = ?3, think = NULL, action = NULL WHERE id = ?1",
            )?
            .execute(params![work, state, json(&frame)])?;
        Ok(())
    }

    /// The result of an action was lost. It will be sent again at `next`, and until then its
    /// work leaves the name free.
    pub fn lose_action(&self, id: i64, next: i64) -> Res<()> {
        let stop: bool = self
            .tx
            .prepare_cached("SELECT stop FROM actions WHERE id = ?1")?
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
            .prepare_cached("UPDATE actions SET state = 'recovering', next = ?2 WHERE id = ?1")?
            .execute(params![id, next])?;
        let row: Option<(i64, i64, String)> = self
            .tx
            .prepare_cached(
                "SELECT id, agent, name FROM work WHERE action = ?1 AND state = 'acting'",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        if let Some((work, agent, name)) = row {
            self.tx
                .prepare_cached("UPDATE work SET state = 'recovering' WHERE id = ?1")?
                .execute([work])?;
            self.settle(agent, &name)?;
        }
        Ok(())
    }
}
