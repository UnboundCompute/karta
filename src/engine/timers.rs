//! Everything that happens because time has passed, and how long there is to wait.

use rusqlite::OptionalExtension;

use super::events::end_event;
use super::{Engine, HOLD_FOR, Res};
use crate::adapters::ModelResult;
use crate::outside::Ran;
use crate::store::write_report;

impl Engine {
    pub(super) fn step_timers(&self) -> Res<bool> {
        let now = self.now();
        let mut busy = false;
        let due: Option<(i64, i64, String)> = self
            .conn
            .prepare_cached(
                "SELECT id, agent, name FROM work WHERE state = 'waiting' AND until <= ?1
                 ORDER BY until, id LIMIT 1",
            )?
            .query_row([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        if let Some((id, agent, name)) = due {
            busy = true;
            self.write("the end of a wait", |desk| {
                desk.tx
                    .prepare_cached("UPDATE work SET state = 'woken', until = NULL WHERE id = ?1")?
                    .execute([id])?;
                desk.settle(agent, &name)
            })?;
        }
        let held: Option<(i64, String, String)> = self
            .conn
            .prepare_cached(
                "SELECT seq, id, sender FROM events WHERE stage = 'held' AND at <= ?1
                 ORDER BY seq LIMIT 1",
            )?
            .query_row([now.saturating_sub(HOLD_FOR)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if let Some((seq, id, from)) = held {
            busy = true;
            self.write("an event nobody takes", |desk| {
                let text = format!("No agent took the event {id} from {from}");
                write_report(desk.tx, desk.now, "", false, &text)?;
                end_event(desk, seq, "no agent")
            })?;
        }
        let late: Vec<(i64, i64)> = {
            let sends = self.sends.borrow();
            let late = sends.iter().filter(|(_, until)| **until <= now);
            late.map(|(k, _)| *k).collect()
        };
        for (id, attempt) in late {
            busy = true;
            self.sends.borrow_mut().remove(&(id, attempt));
            self.finish(id, attempt, Ran::Lost("no result came in time".into()))?;
        }
        let late: Vec<i64> = {
            let thinks = self.thinks.borrow();
            let late = thinks.iter().filter(|(_, until)| **until <= now);
            late.map(|(k, _)| *k).collect()
        };
        for id in late {
            busy = true;
            self.thinks.borrow_mut().remove(&id);
            self.finish_think(
                id,
                &ModelResult::Failed("The AI took too long".into()).into(),
            )?;
        }
        Ok(busy)
    }

    pub(super) fn next_time(&self) -> Res<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT MIN(t) FROM (
               SELECT MIN(until) AS t FROM work WHERE state = 'waiting'
               UNION ALL SELECT MIN(next) FROM actions WHERE state = 'recovering'
               UNION ALL SELECT MIN(undo_next) FROM outside WHERE undo = 'recovering'
               UNION ALL SELECT MIN(at) + ?1 FROM events WHERE stage = 'held')",
            [HOLD_FOR],
            |r| r.get(0),
        )?)
    }

    /// Is something out whose result still matters?
    pub(super) fn is_out(&self) -> Res<bool> {
        if !self.sends.borrow().is_empty() {
            return Ok(true);
        }
        // AI calls of cancelled work may hang for minutes. Nobody waits for those.
        Ok(self
            .conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM thinks WHERE state = 'asked')")?
            .query_row([], |r| r.get(0))?)
    }
}
