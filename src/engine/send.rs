//! Sends actions, and sends them again when their result was lost.

use rusqlite::{OptionalExtension, params};

use super::group::After;
use super::{Engine, MAX_OUT, MINUTE, Msg, Res, SECOND};
use crate::adapters::{Letter, SendRequest, SendResult};
use crate::gate;
use crate::store::unjson;
use crate::value::Value;

impl Engine {
    /// Sends that are out, and those that go out when the group is saved.
    fn sends_out(&self) -> usize {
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
            .prepare_cached(
                "SELECT id FROM actions a WHERE state = 'asked' AND NOT EXISTS (
                   SELECT 1 FROM actions b WHERE b.state = 'sending' AND b.agent = a.agent)
                 -- That case may still cancel it.
                 AND agent NOT IN (SELECT agent FROM events WHERE stage = 'moved')
                 ORDER BY id LIMIT 1",
            )?
            .query_row([], |r| r.get(0))
            .optional()?;
        match next {
            Some(id) => self.send(id, false).map(|()| true),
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
                "SELECT id FROM actions WHERE state = 'recovering' AND next <= ?1
                 ORDER BY next, id LIMIT 1",
            )?
            .query_row([self.now()], |r| r.get(0))
            .optional()?;
        match next {
            Some(id) => self.send(id, true).map(|()| true),
            None => Ok(false),
        }
    }

    /// Checks the rules once more, saves that the action is being sent, and only then sends.
    fn send(&self, id: i64, again: bool) -> Res<()> {
        let newest = self.newest();
        let what = if again { "a resend" } else { "a send" };
        let out = self.write(what, |desk| -> Res<Option<(i64, i64, SendRequest)>> {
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
                     FROM actions WHERE id = ?1",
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
                .prepare_cached("SELECT kind FROM agents WHERE id = ?1")?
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
            let attempt = attempts + 1;
            desk.tx
                .prepare_cached(
                    "UPDATE actions SET state = ?2, attempts = ?3, until = COALESCE(until, ?4),
                                        next = ?5 WHERE id = ?1",
                )?
                .execute(params![
                    id,
                    if again { "recovering" } else { "sending" },
                    attempt,
                    desk.now.saturating_add(limits.send_retry_for),
                    again.then_some(desk.now + limits.send_timeout + backoff(attempt))
                ])?;
            // A place in `count` with a time lasts from the latest attempt, because that may
            // be the one that arrived.
            desk.tx
                .prepare_cached("UPDATE places SET at = ?2 WHERE action = ?1")?
                .execute(params![id, desk.now])?;
            Ok(Some((
                attempt,
                limits.send_timeout,
                SendRequest { key, bytes },
            )))
        })?;
        if let Some((attempt, within, request)) = out {
            self.after(After::Send(id, attempt, within, request));
        }
        Ok(())
    }

    /// Only for a send that is saved.
    pub(super) fn start_send(&self, id: i64, attempt: i64, within: i64, request: SendRequest) {
        self.sends
            .borrow_mut()
            .insert((id, attempt), self.now() + within);
        let (chat, back, hook) = (
            self.options.chat.clone(),
            self.back.clone(),
            self.options.hook.clone(),
        );
        self.launch(Msg::Sent(id, attempt, SendResult::Lost), move || {
            let hook = |what: &str| hook.iter().for_each(|h| h(what));
            hook("before sending");
            let result = chat.send(&request);
            hook("after sending");
            let _ = back.send(Msg::Sent(id, attempt, result));
        });
    }

    pub(super) fn finish_send(&self, id: i64, attempt: i64, result: SendResult) -> Res<()> {
        self.write("the result of a send", |desk| {
            let (agent, state, attempts): (i64, String, i64) = desk
                .tx
                .prepare_cached("SELECT agent, state, attempts FROM actions WHERE id = ?1")?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            let open = matches!(&*state, "sending" | "recovering");
            match result {
                SendResult::Done if open || state == "unknown" => {
                    let done = Value::variant("Done", Some(Value::variant("Sent", None)));
                    if !open {
                        desk.log(agent, "A send whose result was unknown did happen")?;
                    }
                    if let Some(letter) = self.letter(id)? {
                        crate::ai::said(desk, agent, &letter.to, &letter.text)?;
                    }
                    desk.end_action(id, "done", Some(done), "")
                }
                // Once a result was lost, one failure says nothing about the other attempts.
                SendResult::Failed { why, every_attempt }
                    if open && (every_attempt || (state == "sending" && attempts == 1)) =>
                {
                    let failed = Value::variant("Failed", Some(Value::Text(why)));
                    desk.end_action(id, "failed", Some(failed), "")
                }
                SendResult::Failed { .. } | SendResult::Lost if open && attempt == attempts => {
                    desk.lose_action(id, desk.now + backoff(attempt))
                }
                _ => Ok(()),
            }
        })
    }
}

impl Engine {
    fn letter(&self, id: i64) -> Res<Option<Letter>> {
        let sql = "SELECT bytes FROM actions WHERE id = ?1 AND action = 'send'";
        let bytes: Option<Vec<u8>> = self
            .conn
            .prepare_cached(sql)?
            .query_row([id], |r| r.get(0))
            .optional()?;
        Ok(bytes.and_then(|b| serde_json::from_slice(&b).ok()))
    }
}

/// 1, 2, 4 seconds and so on, up to ten minutes.
fn backoff(attempt: i64) -> i64 {
    (SECOND << attempt.clamp(1, 20).saturating_sub(1)).min(10 * MINUTE)
}
