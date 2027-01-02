//! Cancels work, with the actions that it has not sent yet.

use rusqlite::{OptionalExtension, Params, params};

use super::{ACTIVE, ActionRow, Desk, Res, Spare, action_row};
use crate::store::json;
use crate::turn::Frame;

impl Desk<'_> {
    /// Stops one piece of work: its AI call, and the actions it left waiting. Does not settle
    /// its name. Gives the names of other work that was stopped with it, to be settled too.
    pub fn cancel_work(&self, id: i64, spare: Spare) -> Res<Vec<String>> {
        let paused = self.paused(id)?;
        // Code that cancels others leaves one alone that only tells people of its end.
        let ending = paused.as_ref().is_some_and(|(_, f)| f.is_ending());
        if ending && spare.turn.is_some() {
            return Ok(Vec::new());
        }
        self.close_questions(id, None)?;
        let mut names = self.stop_flow(id)?;
        let mut telling = Vec::new();
        if let Some((agent, frame)) = paused.filter(|_| spare.running != Some(id)) {
            if frame.whole {
                names.extend(self.take_back_whole(agent, id)?);
                // A newer event or a deleted person needs no word about it.
                if spare.turn.is_some() {
                    telling = self.told(-id)?;
                }
            } else if let Some(from) = frame.undo_from() {
                names.extend(self.take_back(agent, id, from)?);
            }
        }
        // Those of an open `try` are stopped already.
        let children: Vec<i64> = self
            .tx
            .prepare_cached(&format!(
                "SELECT id FROM karta_work WHERE parent = ?1 AND state IN {ACTIVE}"
            ))?
            .query_map([id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for child in children {
            names.extend(self.cancel_work(child, spare)?);
        }
        // Work that never began has nothing to clean up.
        let begun: Option<bool> = self
            .tx
            .prepare_cached("SELECT frame IS NOT NULL FROM karta_work WHERE id = ?1")?
            .query_row([id], |r| r.get(0))
            .optional()?;
        if begun == Some(true) && !ending {
            self.clean_up(id)?;
        }
        // What it belongs to may still take back what it has done.
        if spare.running != Some(id) && !self.belongs(id)? {
            self.forget(id)?;
        }
        self.tx
            .prepare_cached(
                "UPDATE karta_work SET state = 'cancelled', frame = NULL WHERE id = ?1",
            )?
            .execute([id])?;
        self.drop_thinks(id)?;
        self.drop_wait(id)?;
        self.drop_ask(id)?;
        let sql = "SELECT id, turn, by_case, event, state FROM karta_actions
                   WHERE work = ?1 AND state IN ('asked','held','kept','sending','recovering')";
        self.stop_actions(sql, [id], spare)?;
        if !telling.is_empty() {
            let frame = Frame::of_ending(id, telling);
            self.tx
                .prepare_cached("UPDATE karta_work SET state = 'woken', frame = ?2 WHERE id = ?1")?
                .execute(params![id, json(&frame)])?;
        }
        Ok(names)
    }

    /// A case that is stopped takes back what it has done. Without a transaction that is only
    /// its unfinished step, as no more is noted.
    fn stop_flow(&self, work: i64) -> Res<Vec<String>> {
        let flow: Option<(i64, i64, String)> = self
            .tx
            .prepare_cached(&format!(
                "SELECT id, agent, step FROM karta_flows WHERE work = ?1 AND state IN {}",
                super::LIVE
            ))?
            .query_row([work], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((flow, agent, step)) = flow else {
            return Ok(Vec::new());
        };
        // First, so that work that it has started and that stops it finds it stopped.
        self.mark_flow(flow, "cancelled", &step, None)?;
        let taken = self.take_back_all(agent, work)?;
        for left in taken.left {
            self.report(agent, &left)?;
        }
        Ok(taken.stopped)
    }

    /// Nobody waits for the AI calls of this work any more.
    pub fn drop_thinks(&self, work: i64) -> Res<()> {
        self.tx
            .prepare_cached(
                "UPDATE karta_thinks SET state = 'dropped' WHERE work = ?1 AND state IN ('asked','tools')",
            )?
            .execute([work])?;
        Ok(())
    }

    /// Where paused work stands, with its agent.
    fn paused(&self, id: i64) -> Res<Option<(i64, Frame)>> {
        let paused: Option<(i64, String)> = self
            .tx
            .prepare_cached(
                "SELECT agent, frame FROM karta_work WHERE id = ?1 AND frame IS NOT NULL",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        paused
            .map(|(agent, frame)| Ok((agent, Frame::read(&frame)?)))
            .transpose()
    }

    fn stop_actions(&self, sql: &str, of: impl Params, spare: Spare) -> Res<()> {
        let rows: Vec<ActionRow> = self
            .tx
            .prepare_cached(sql)?
            .query_map(of, action_row)?
            .collect::<Result<_, _>>()?;
        for a in rows {
            if spare.keeps(a.turn, a.by_case, a.event) {
                continue;
            }
            match a.state.as_str() {
                "asked" | "held" | "kept" => self.end_action(a.id, "cancelled", None, "")?,
                // It may already have happened. It is not sent again, so the truth can only
                // come from an attempt that is still out.
                _ => {
                    self.tx
                        .prepare_cached("UPDATE karta_actions SET stop = 1 WHERE id = ?1")?
                        .execute([a.id])?;
                }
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

    /// Stops all other work, and drops waiting events older than the one that caused this turn
    /// and every unsent action of the agent. The work that calls it goes on to its end.
    pub fn cancel_all(&self, agent: i64, me: Option<i64>, spare: Spare) -> Res<Vec<String>> {
        self.leave_open_case(me)?;
        let names = self.cancel_where(agent, None, me, spare)?;
        let sender: Option<String> = match spare.event {
            Some(e) => self
                .tx
                .prepare_cached("SELECT sender FROM karta_events WHERE seq = ?1")?
                .query_row([e], |r| r.get(0))
                .optional()?,
            None => None,
        };
        let dropped: Vec<(i64, String, String)> = self
            .tx
            .prepare_cached(
                "SELECT w.id, e.sender, e.id FROM karta_work w JOIN karta_events e ON e.seq = w.event
                 WHERE w.agent = ?1 AND w.state = 'queued' AND w.is_on AND w.event < ?2",
            )?
            .query_map(params![agent, spare.event.unwrap_or(0)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        for (id, from, event) in dropped {
            self.tx
                .prepare_cached("UPDATE karta_work SET state = 'dropped' WHERE id = ?1")?
                .execute([id])?;
            let text = format!("The waiting event {event} from {from} was dropped by `cancel all`");
            if Some(&from) == sender.as_ref() {
                self.log(agent, &text)?;
            } else {
                self.report(agent, &text)?;
            }
        }
        self.look_at_asks(agent)?;
        let sql = "SELECT id, turn, by_case, event, state FROM karta_actions
                   WHERE agent = ?1 AND state IN ('asked','held','kept','sending','recovering')
                     AND (work IS NULL OR work NOT IN (SELECT value FROM json_each(?2)))";
        self.stop_actions(sql, params![agent, self.beside(me)?], spare)?;
        Ok(names)
    }

    /// Stops all open work that an event of this person began, except `me`, what waits for it
    /// and the branches beside it. Gives the agents and names that must be settled.
    pub fn cancel_for(&self, person: &str, me: Option<i64>) -> Res<Vec<(i64, String)>> {
        self.leave_open_case(me)?;
        let rows: Vec<(i64, i64, String)> = self
            .tx
            .prepare_cached(&format!(
                "SELECT w.id, w.agent, w.name FROM karta_work w
                 JOIN karta_events e ON e.seq = w.event
                 WHERE e.sender = ?1 AND w.cleanup IS NOT 1
                   AND w.id NOT IN (SELECT value FROM json_each(?2))
                   AND (w.state IN {ACTIVE} OR w.state = 'queued')"
            ))?
            .query_map(params![person, self.beside(me)?], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        let mut names = Vec::new();
        for (id, agent, name) in rows {
            let others = self.cancel_work(id, Spare::default())?;
            names.extend(others.into_iter().map(|n| (agent, n)));
            names.push((agent, name));
        }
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
                "SELECT id, name, turn, by_case, event FROM karta_work
                 WHERE agent = ?1 AND (?2 IS NULL OR base = ?2) AND cleanup IS NOT 1
                   AND (state IN {ACTIVE} OR (state IN ('queued','held') AND NOT is_on))
                   -- A case may cancel others of its name, and goes on itself
                   AND (flow IS NULL OR id IS NOT ?3)
                   AND (?2 IS NOT NULL OR id NOT IN (SELECT value FROM json_each(?4)))"
            ))?
            .query_map(params![agent, base, spare.running, self.beside(me)?], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        let mut names = Vec::new();
        for (id, name, turn, by_case, event) in rows {
            if me != Some(id) && spare.keeps(turn, by_case, event) {
                continue;
            }
            names.extend(self.cancel_work(id, spare)?);
            names.push(name);
        }
        names.sort();
        names.dedup();
        Ok(names)
    }
}
