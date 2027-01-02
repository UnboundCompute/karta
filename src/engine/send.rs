//! Sends actions, and sends them again when their result was lost.

use std::time::Duration;

use rusqlite::{OptionalExtension, params};

use super::gone::Piece;
use super::group::After;
use super::outside::Order;
use super::{Engine, MAX_OUT, MINUTE, Res, SECOND};
use crate::adapters::{Letter, SendRequest};
use crate::gate;
use crate::outside::Ran;
use crate::records::outside::Key;
use crate::store::unjson;
use crate::value::Value;

/// Code after a `try` goes on at once, but an action `a` with code waits until the same work has
/// taken back what it did before. Otherwise a late `undo` could hit what was just done again.
/// Messages do not wait.
const UNDO_FIRST: &str = "
  EXISTS (SELECT 1 FROM karta_action_code c WHERE c.action = a.id) AND (
    EXISTS (SELECT 1 FROM karta_action_code p JOIN karta_actions u ON u.id = p.action
            WHERE p.undo IN ('asked','sending','recovering') AND u.agent = a.agent
              AND (COALESCE(u.work, -u.event) = COALESCE(a.work, -a.event)
                   -- A branch belongs to the work that waits for it.
                   OR a.work = (SELECT w.parent FROM karta_work w WHERE w.id = u.work)))
    -- Its result was lost, and if it was done, it is undone.
    OR EXISTS (SELECT 1 FROM karta_actions u JOIN karta_action_code p ON p.action = u.id
               WHERE u.state = 'recovering' AND p.undo = 'after' AND u.agent = a.agent
                 AND (COALESCE(u.work, -u.event) = COALESCE(a.work, -a.event)
                      OR a.work = (SELECT w.parent FROM karta_work w WHERE w.id = u.work))))";

impl Engine {
    /// Sends that are out, and those that go out when the group is saved.
    pub(super) fn sends_out(&self) -> usize {
        let group = self.group.borrow();
        let new = group.after.iter().filter(|a| matches!(a, After::Send(..)));
        self.sends.borrow().len() + new.count()
    }

    pub(super) fn step_send(&self) -> Res<bool> {
        if self.sends_out() >= MAX_OUT {
            return Ok(false);
        }
        // One at a time for each agent, so that a person reads messages in the right order.
        let next: Option<i64> = self
            .conn
            .prepare_cached(&format!(
                "SELECT id FROM karta_actions a WHERE state = 'asked' AND NOT EXISTS (
                   SELECT 1 FROM karta_actions b WHERE b.state = 'sending' AND b.agent = a.agent)
                 -- That case may still cancel it.
                 AND agent NOT IN (SELECT agent FROM karta_events WHERE stage = 'moved')
                 AND (?1 IS NULL OR agent NOT IN (SELECT value FROM json_each(?1)))
                 AND NOT ({UNDO_FIRST})
                 ORDER BY id LIMIT 1"
            ))?
            .query_row([self.outside.resting_agents()], |r| r.get(0))
            .optional()?;
        match next {
            Some(id) => self.send_apart(id, false),
            None => Ok(false),
        }
    }

    pub(super) fn step_resend(&self) -> Res<bool> {
        if self.sends_out() >= MAX_OUT {
            return Ok(false);
        }
        let next: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT id FROM karta_actions WHERE state = 'recovering' AND next <= ?1
                   AND (?2 IS NULL OR agent NOT IN (SELECT value FROM json_each(?2)))
                 ORDER BY next, id LIMIT 1",
            )?
            .query_row(params![self.now(), self.outside.resting_agents()], |r| {
                r.get(0)
            })
            .optional()?;
        match next {
            Some(id) => self.send_apart(id, true),
            None => Ok(false),
        }
    }

    fn send_apart(&self, id: i64, again: bool) -> Res<bool> {
        let key = Key::new(if again { "resend" } else { "send" }, id);
        let whose = || self.whose_row("karta_actions", id);
        self.apart(&key, whose, || {
            self.or_end(self.send(id, again), Piece::Action(id))
        })?;
        Ok(true)
    }

    /// Checks the rules once more, saves that the action is being sent, and only then sends.
    fn send(&self, id: i64, again: bool) -> Res<()> {
        let newest = self.newest();
        let what = if again { "a resend" } else { "a send" };
        let out = self.write(what, |desk| -> Res<Option<(i64, Order)>> {
            let (agent, action, inputs, key, bytes, attempts, until, stop): (
                i64,
                String,
                String,
                String,
                Vec<u8>,
                i64,
                Option<i64>,
                bool,
            ) = desk
                .tx
                .prepare_cached(
                    "SELECT agent, action, inputs, key, bytes, attempts, until, stop
                     FROM karta_actions WHERE id = ?1",
                )?
                .query_row([id], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                })?;
            let give_up = |why: &str| {
                let unknown = Value::variant("Unknown", None);
                desk.end_action(id, "unknown", Some(unknown), why)?;
                Ok(None)
            };
            if again && until.is_some_and(|u| desk.now >= u) {
                return give_up("every result was lost until the time for trying again was over");
            }
            if again && stop {
                return give_up("its work was cancelled, so it is not sent again");
            }
            let kind: String = desk
                .tx
                .prepare_cached("SELECT kind FROM karta_agents WHERE id = ?1")?
                .query_row([agent], |r| r.get(0))?;
            let limits = desk.settings.limits(&kind);
            let inputs: Vec<(String, Value)> = unjson(&inputs)?;
            let why = gate::check(desk, &newest, agent, &kind, &action, &inputs, Some(id))?;
            match why {
                None => {}
                // It may have happened already, so it must not be called blocked.
                Some(why) if again => {
                    return give_up(&format!(
                        "the result was lost, and the rules no longer allow sending it again ({})",
                        why.show()
                    ));
                }
                Some(why) => {
                    let blocked = Value::variant("Blocked", Some(why));
                    desk.end_action(id, "blocked", Some(blocked), "")?;
                    return Ok(None);
                }
            }
            if self.send_to_agent(desk, id, agent, &action, &inputs)? {
                return Ok(None);
            }
            let attempt = attempts + 1;
            let timeout = limits.send_timeout.filter(|_| action == "send");
            let order = match self.job(desk, id, &action, &inputs, &key, again)? {
                Some(mut job) => {
                    if let Some(ms) = timeout {
                        job.within = Duration::from_millis(ms.unsigned_abs());
                    }
                    Order::Code(Box::new(job))
                }
                None => Order::Chat(SendRequest { key, bytes }, timeout.unwrap_or(10 * SECOND)),
            };
            desk.tx
                .prepare_cached(
                    "UPDATE karta_actions SET state = ?2, attempts = ?3, until = COALESCE(until, ?4),
                                        next = ?5 WHERE id = ?1",
                )?
                .execute(params![
                    id,
                    if again { "recovering" } else { "sending" },
                    attempt,
                    desk.now.saturating_add(limits.send_retry_for),
                    again.then_some(desk.now.saturating_add(order.within() + backoff(attempt)))
                ])?;
            // A place in `count` with a time lasts from the latest attempt, because that may
            // be the one that arrived.
            desk.tx
                .prepare_cached("UPDATE karta_places SET at = ?2 WHERE action = ?1")?
                .execute(params![id, desk.now])?;
            Ok(Some((attempt, order)))
        })?;
        if let Some((attempt, order)) = out {
            self.after(After::Send(id, attempt, order));
        }
        Ok(())
    }

    /// Says if the action is still there.
    pub(super) fn finish_send(&self, id: i64, attempt: i64, result: Ran) -> Res<bool> {
        self.write("the result of a send", |desk| {
            let found: Option<(i64, String, i64, Option<i64>)> = desk
                .tx
                .prepare_cached(
                    "SELECT agent, state, attempts, COALESCE(work, -event) FROM karta_actions
                     WHERE id = ?1",
                )?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()?;
            // Deleted while it was out, with the person whom it was for.
            let Some((agent, state, attempts, by)) = found else {
                return Ok(false);
            };
            let open = matches!(&*state, "sending" | "recovering");
            match result {
                Ran::Done(v) if open || state == "unknown" => {
                    let done = Value::variant("Done", Some(v));
                    if !open {
                        desk.log(agent, "A send whose result was unknown did happen")?;
                    }
                    if let Some(letter) = self.letter(id)? {
                        crate::ai::said(desk, agent, &letter.to, &letter.text, by)?;
                    }
                    desk.end_action(id, "done", Some(done), "")?;
                    self.can_undo(desk, id)
                }
                // Once a result was lost, one failure says nothing about the other attempts.
                Ran::Failed { why, every }
                    if open && (every || (state == "sending" && attempts == 1)) =>
                {
                    let failed = Value::variant("Failed", Some(Value::Text(why)));
                    desk.end_action(id, "failed", Some(failed), "")
                }
                Ran::Unsure(why) if open => {
                    let unknown = Value::variant("Unknown", None);
                    desk.end_action(id, "unknown", Some(unknown), &why)
                }
                Ran::Failed { why, .. } | Ran::Lost(why) if open && attempt == attempts => {
                    self.lose(desk, id, desk.now + backoff(attempt), &why)
                }
                _ => Ok(()),
            }?;
            Ok(true)
        })
    }
}

impl Engine {
    fn letter(&self, id: i64) -> Res<Option<Letter>> {
        let sql = "SELECT bytes FROM karta_actions WHERE id = ?1 AND action = 'send'";
        let bytes: Option<Vec<u8>> = self
            .conn
            .prepare_cached(sql)?
            .query_row([id], |r| r.get(0))
            .optional()?;
        Ok(bytes.and_then(|b| serde_json::from_slice(&b).ok()))
    }
}

/// 1, 2, 4 seconds and so on, up to ten minutes.
pub(super) fn backoff(attempt: i64) -> i64 {
    (SECOND << attempt.clamp(1, 20).saturating_sub(1)).min(10 * MINUTE)
}
