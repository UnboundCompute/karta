//! Everything that happens because time has passed, and how long there is to wait.

use rusqlite::{OptionalExtension, params};

use super::events::end_event;
use super::gone::Piece;
use super::group::After;
use super::{Engine, HOLD_FOR, Res};
use crate::adapters::ModelResult;
use crate::outside::Ran;
use crate::records::outside::{Key, Whose};
use crate::records::{forget, history, private};
use crate::store::{EngineError, Fault, write_report};

/// An error here is not one of the program, so the engine cannot go on.
fn ended(why: Fault) -> EngineError {
    match why {
        Fault::Engine(e) => e,
        Fault::Error(why) => EngineError::Other(why),
    }
}

impl Engine {
    pub(super) fn step_timers(&self) -> Res<bool> {
        let now = self.now();
        let mut busy = self.step_unseen()? | self.step_outside()? | self.step_due()?;
        let due: Option<(i64, i64, String)> = self
            .conn
            .prepare_cached(
                "SELECT id, agent, name FROM karta_work WHERE state = 'waiting' AND until <= ?1
                   AND (?2 IS NULL OR agent NOT IN (SELECT value FROM json_each(?2)))
                 ORDER BY until, id LIMIT 1",
            )?
            .query_row(params![now, self.outside.resting_agents()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if let Some((id, agent, name)) = due {
            busy = true;
            self.apart(
                &Key::new("wait", id),
                || Ok(Whose::of(agent)),
                || {
                    let done = self.write("the end of a wait", |desk| {
                        desk.end_wait(id)?;
                        desk.settle(agent, &name)
                    });
                    self.or_end(done, Piece::Work(id))
                },
            )?;
        }
        if self.next_every()?.is_some_and(|next| next <= now) {
            let (hash, program) = self.newest.borrow().clone();
            let whose = || Ok(Whose::default());
            busy |= self
                .apart(&Key::new("every", 0), whose, || {
                    self.write("an `every`", |desk| desk.run_every(&program, &hash))
                })?
                .unwrap_or(false);
        }
        let held: Option<(i64, String, String)> = self
            .conn
            .prepare_cached(
                "SELECT seq, id, sender FROM karta_events WHERE stage = 'held' AND at <= ?1
                 ORDER BY seq LIMIT 1",
            )?
            .query_row([now.saturating_sub(HOLD_FOR)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if let Some((seq, id, from)) = held {
            busy = true;
            self.write("an event nobody takes", |desk| {
                let from = match from.is_empty() {
                    true => String::new(),
                    false => format!(" from {from}"),
                };
                let text = format!("No agent took the event {id}{from}");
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
            self.ran(
                id,
                attempt,
                Ran::Lost("no result came in time".into()),
                Vec::new(),
            )?;
        }
        let late: Vec<i64> = {
            let thinks = self.thinks.borrow();
            let late = thinks.iter().filter(|(_, out)| out.until <= now);
            late.map(|(k, _)| *k).collect()
        };
        for id in late {
            busy = true;
            self.thought(
                id,
                ModelResult::Failed("The AI took too long".into()).into(),
            )?;
        }
        let whose = || Ok(Whose::default());
        let sweep = self.sweep.get();
        let deleted = self.apart(&Key::new("delete", 0), whose, || self.step_delete())?;
        if deleted.is_none() {
            self.sweep.set(sweep);
        }
        Ok(busy | deleted.unwrap_or(false))
    }

    /// Looks at tables in other databases that did not answer when the program started.
    fn step_unseen(&self) -> Res<bool> {
        let mut busy = false;
        for address in self.outside.to_look_at() {
            let key = Key::new(&format!("look at {address}"), 0);
            let whose = || Ok(Whose::default());
            let done = self.apart(&key, whose, || {
                let wrong = self.outside.look_again(&self.newest(), &address);
                for text in wrong.map_err(ended)? {
                    self.write("a report", |desk| -> Res<()> {
                        write_report(desk.tx, desk.now, "", false, &text)?;
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            busy |= done.is_some();
        }
        Ok(busy)
    }

    /// Saves changes of tables in other databases that did not get through at first.
    pub(super) fn step_outside(&self) -> Res<bool> {
        if !self.outside.is_due() {
            return Ok(false);
        }
        let (mut busy, mut all) = (false, true);
        for address in self.outside.unsettled(&self.conn).map_err(ended)? {
            if self.outside.is_resting(&address) {
                all = false;
                continue;
            }
            let key = Key::new(&format!("settle {address}"), 0);
            let done = self.apart(
                &key,
                || Ok(Whose::default()),
                || {
                    self.write("changes outside", |desk| {
                        let settled = self.outside.settle(desk.tx, desk.now, &address);
                        settled.map_err(ended)
                    })
                },
            )?;
            busy |= done.is_some();
            all &= done == Some(true);
        }
        self.outside.settled(all);
        Ok(busy)
    }

    /// Deletes records whose time is over, and what is left of people to forget.
    fn step_delete(&self) -> Res<bool> {
        let sweep = self.sweep.get();
        let keeps = sweep.is_due(self.now());
        if keeps {
            let program = self.newest();
            let next = self.write("deleted records", |desk| -> Res<_> {
                let next = sweep.step(desk, &program).map_err(ended)?;
                let more = history::step(desk.tx, desk.settings, &program, desk.now)?;
                // The records wait for their hour, but more of the history can go now.
                Ok(if more { next.soon(desk.now) } else { next })
            });
            let next = self.or_later(next, "Deleting old records")?;
            let next = next.unwrap_or_else(|| sweep.soon(self.after_a_while()));
            if !next.is_due(self.now()) {
                let done = self.write("old private values", |desk| -> Res<()> {
                    private::clear(desk.tx)?;
                    crate::ai::drop_unused(desk.tx)?;
                    // Nothing tells of deleted records, so this looks at everything.
                    let (hash, program) = self.newest.borrow().clone();
                    desk.watch_all(&program, &hash)
                });
                self.or_later(done, "Looking at each `whenever`")?;
                self.after(After::Clean);
            }
            self.sweep.set(next);
        }
        let Some(person) = forget::ready(&self.conn)? else {
            return Ok(keeps);
        };
        let kept = self.options.chat.forget(&person);
        let done = self.write("a forgotten person", |desk| -> Res<()> {
            forget::rest(desk.tx, &person)?;
            crate::ai::drop_unused(desk.tx)?;
            if let Err(why) = &kept {
                let text = format!("The chat could not forget a person: {why}");
                write_report(desk.tx, desk.now, "", false, &text)?;
            }
            Ok(())
        });
        if self.or_later(done, "Forgetting a person")?.is_none() {
            // Otherwise it would begin again at once, without an end.
            self.write_only("a person not forgotten", |desk| -> Res<()> {
                let sql = "DELETE FROM karta_forget WHERE person = ?1";
                desk.tx.execute(sql, [&person])?;
                let text = "Karta still holds something about that person. Call `forget` again";
                Ok(write_report(desk.tx, desk.now, "", false, text)?)
            })?;
        }
        self.after(After::Clean);
        Ok(true)
    }

    fn next_every(&self) -> Res<Option<i64>> {
        Ok(self
            .conn
            .prepare_cached("SELECT MIN(next) FROM karta_every")?
            .query_row([], |r| r.get(0))?)
    }

    pub(super) fn next_time(&self) -> Res<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT MIN(t) FROM (
               SELECT MIN(until) AS t FROM karta_work WHERE state = 'waiting'
               UNION ALL SELECT MIN(due) FROM karta_flows WHERE state = 'open' AND due IS NOT NULL
               UNION ALL SELECT MIN(next) FROM karta_every
               UNION ALL SELECT MIN(next) FROM karta_actions WHERE state = 'recovering'
               UNION ALL SELECT MIN(undo_next) FROM karta_action_code WHERE undo = 'recovering'
               UNION ALL SELECT MIN(at) + ?1 FROM karta_events WHERE stage = 'held')",
            [HOLD_FOR],
            |r| r.get(0),
        )?)
    }

    /// Is something out whose result still matters?
    pub(super) fn is_out(&self) -> Res<bool> {
        if !self.sends.borrow().is_empty() || self.outside.is_out() {
            return Ok(true);
        }
        // AI calls of cancelled work may hang for minutes. Nobody waits for those.
        Ok(self
            .conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM karta_thinks WHERE state = 'asked')")?
            .query_row([], |r| r.get(0))?)
    }
}
