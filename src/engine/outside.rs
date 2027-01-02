//! Runs the code of actions and of their `undo`, with the same saved states as every send.

use std::sync::Arc;
use std::time::Duration;

use rusqlite::{OptionalExtension, params};

use super::gone::Piece;
use super::group::After;
use super::send::backoff;
use super::{Engine, MAX_OUT, Msg, Res, SECOND};
use crate::adapters::{SendRequest, SendResult};
use crate::outside::{Job, Part, Ran};
use crate::program::{Program, Retry, WITHIN};
use crate::records::outside::Key;
use crate::store::{json, unjson};
use crate::value::Value;
use crate::work::{Desk, Programs};

/// After its time an action ends by itself. This much later nobody waits for it any more.
const GRACE: i64 = 2 * SECOND;

/// What goes out once it is saved.
pub(super) enum Order {
    /// How long it may take.
    Chat(SendRequest, i64),
    Code(Box<Job>),
}

impl Order {
    /// After this time the result counts as lost.
    pub(super) fn within(&self) -> i64 {
        match self {
            Order::Chat(_, within) => *within,
            Order::Code(job) => {
                i64::try_from(job.within.as_millis()).unwrap_or(i64::MAX / 2) + GRACE
            }
        }
    }
}

impl From<SendResult> for Ran {
    fn from(r: SendResult) -> Ran {
        match r {
            SendResult::Done => Ran::Done(Value::variant("Sent", None)),
            SendResult::Failed { why, every_attempt } => Ran::Failed {
                why,
                every: every_attempt,
            },
            SendResult::Lost => Ran::Lost(String::new()),
        }
    }
}

impl Engine {
    /// The version whose code an action runs. `None` for the built-in chat.
    fn program_of(&self, desk: &Desk, id: i64) -> Res<Option<Arc<Program>>> {
        let hash: Option<String> = desk
            .tx
            .prepare_cached("SELECT program FROM karta_action_code WHERE action = ?1")?
            .query_row([id], |r| r.get(0))
            .optional()?;
        hash.map(|h| self.library.get(desk.tx, &h)).transpose()
    }

    /// One attempt of an action, if it runs code.
    pub(super) fn job(
        &self,
        desk: &Desk,
        id: i64,
        action: &str,
        inputs: &[(String, Value)],
        key: &str,
        again: bool,
    ) -> Res<Option<Job>> {
        let Some(program) = self.program_of(desk, id)? else {
            return Ok(None);
        };
        // `run` has its time as an input.
        let timeout = inputs
            .iter()
            .find(|(n, _)| action == "run" && n == "timeout");
        let within = match (timeout, program.outside.action(action)) {
            (Some((_, Value::Duration(ms))), _) => *ms,
            (_, Some(def)) => def.within,
            _ => WITHIN,
        };
        Ok(Some(Job {
            program,
            servers: self.servers.clone(),
            part: if again { Part::Again } else { Part::Code },
            action: action.into(),
            inputs: inputs.to_vec(),
            key: key.into(),
            result: None,
            within: Duration::from_millis(within.max(0).unsigned_abs()),
        }))
    }

    /// Only for an order that is saved.
    pub(super) fn start_send(&self, id: i64, attempt: i64, order: Order) {
        self.sends
            .borrow_mut()
            .insert((id, attempt), self.now().saturating_add(order.within()));
        let (chat, back, hook) = (
            self.options.chat.clone(),
            self.back.clone(),
            self.options.hook.clone(),
        );
        let lost = Ran::Lost("there was no thread to run it on".into());
        self.launch(Msg::Sent(id, attempt, lost, Vec::new()), move || {
            let hook = |what: &str| hook.iter().for_each(|h| h(what));
            hook("before sending");
            let (result, files) = match order {
                Order::Chat(request, _) => (chat.send(&request).into(), Vec::new()),
                Order::Code(job) => crate::outside::run(*job),
            };
            hook("after sending");
            let _ = back.send(Msg::Sent(id, attempt, result, files));
        });
    }

    pub(super) fn finish(&self, id: i64, attempt: i64, result: Ran) -> Res<()> {
        if id < 0 {
            return self.or_end(self.finish_undo(-id, attempt, result), Piece::Undo(-id));
        }
        match self.finish_send(id, attempt, result) {
            Ok(false) => self.nobody_waits(Piece::Action(id)),
            done => self.or_end(done.map(|_| ()), Piece::Action(id)),
        }
    }

    /// The result of an action was lost. Only the writer knows if it may run again.
    pub(super) fn lose(&self, desk: &Desk, id: i64, next: i64, why: &str) -> Res<()> {
        if let Some(program) = self.program_of(desk, id)? {
            let action: String = desk
                .tx
                .prepare_cached("SELECT action FROM karta_actions WHERE id = ?1")?
                .query_row([id], |r| r.get(0))?;
            let again = match program.outside.action(&action) {
                Some(def) => !matches!(def.retry, Retry::Never),
                // Reading a file or writing the same text twice changes nothing. Nobody can
                // know that of a command or of a tool.
                None => action.starts_with("File."),
            };
            if !again {
                let unknown = Value::variant("Unknown", None);
                return desk.end_action(id, "unknown", Some(unknown), why);
            }
        }
        desk.lose_action(id, next)
    }

    /// From here on a finished action can be undone, if the writer said how.
    pub(super) fn can_undo(&self, desk: &Desk, id: i64) -> Res<()> {
        let Some(program) = self.program_of(desk, id)? else {
            return Ok(());
        };
        let after: bool = desk
            .tx
            .prepare_cached(
                "SELECT COALESCE(undo = 'after', 0) FROM karta_action_code WHERE action = ?1",
            )?
            .query_row([id], |r| r.get(0))
            .optional()?
            .unwrap_or(false);
        let names = program.outside.actions.iter().filter(|a| a.undo.is_some());
        let names: Vec<&str> = names.map(|a| a.name.as_str()).collect();
        desk.tx
            .prepare_cached(
                "UPDATE karta_action_code SET undo = 'ready', done_order =
                   (SELECT COALESCE(MAX(done_order), 0) + 1 FROM karta_action_code
                    WHERE done_order IS NOT NULL)
                 WHERE action = ?1
                   AND (undo IS NULL OR undo = 'after')
                   AND (SELECT action FROM karta_actions WHERE id = ?1)
                       IN (SELECT value FROM json_each(?2))",
            )?
            .execute(params![id, json(&names)])?;
        if after && let Err(why) = desk.undo_action(id, desk.undo_batch(None)?)? {
            let agent = "SELECT agent FROM karta_actions WHERE id = ?1";
            desk.report(desk.tx.query_row(agent, [id], |r| r.get(0))?, &why)?;
        }
        Ok(())
    }

    /// Runs the next `undo`, one at a time for each agent. Of what is taken back together, the
    /// action that was done last goes first. So the others wait while one of them is still out.
    pub(super) fn step_undo(&self) -> Res<bool> {
        if self.sends_out() >= MAX_OUT {
            return Ok(false);
        }
        let next: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT o.action FROM karta_action_code o JOIN karta_actions a ON a.id = o.action
                 WHERE (?2 IS NULL OR a.agent NOT IN (SELECT value FROM json_each(?2)))
                   AND ((o.undo = 'recovering' AND o.undo_next <= ?1)
                    OR (o.undo = 'asked' AND NOT EXISTS (
                         SELECT 1 FROM karta_action_code p JOIN karta_actions b ON b.id = p.action
                         WHERE p.undo IN ('sending','recovering') AND b.agent = a.agent)
                      AND NOT EXISTS (
                         SELECT 1 FROM karta_action_code p JOIN karta_actions b ON b.id = p.action
                         WHERE p.undo_order <= o.undo_order AND p.undo = 'after' AND b.agent = a.agent
                           AND (b.state = 'sending' OR (b.state = 'recovering'
                             AND (b.stop OR p.undo_order = o.undo_order))))))
                 ORDER BY o.undo_order, o.done_order DESC, o.action DESC LIMIT 1",
            )?
            .query_row(params![self.now(), self.outside.resting_agents()], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(id) = next else { return Ok(false) };
        let whose = || self.whose_row("karta_actions", id);
        self.apart(&Key::new("undo", id), whose, || {
            let out = self.write("an undo", |desk| self.undo(desk, id));
            let done = out.map(|out| {
                if let Some((attempt, job)) = out {
                    self.after(After::Send(-id, attempt, Order::Code(Box::new(job))));
                }
            });
            self.or_end(done, Piece::Undo(id))
        })?;
        Ok(true)
    }

    fn undo(&self, desk: &Desk, id: i64) -> Res<Option<(i64, Job)>> {
        type Row = (
            String,
            String,
            Option<String>,
            String,
            i64,
            Option<i64>,
            String,
        );
        let row: Row = desk
            .tx
            .prepare_cached(
                "SELECT a.action, a.inputs, a.result, o.undo_key, o.undo_tries, o.undo_until, g.kind
                 FROM karta_actions a JOIN karta_action_code o ON o.action = a.id JOIN karta_agents g ON g.id = a.agent
                 WHERE a.id = ?1",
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
                ))
            })?;
        let (action, inputs, result, key, tries, until, kind) = row;
        if until.is_some_and(|u| desk.now >= u) {
            self.end_undo(
                desk,
                id,
                "unknown",
                "every result was lost until the time for trying again was over",
            )?;
            return Ok(None);
        }
        let inputs: Vec<(String, Value)> = unjson(&inputs)?;
        let Some(mut job) = self.job(desk, id, &action, &inputs, &key, false)? else {
            return Ok(None);
        };
        job.part = Part::Undo;
        job.result = match result.map(|r| unjson(&r)).transpose()? {
            Some(Value::Variant(_, v)) => v.map(|v| *v),
            _ => None,
        };
        let attempt = tries + 1;
        let within = i64::try_from(job.within.as_millis()).unwrap_or(i64::MAX / 2);
        desk.tx
            .prepare_cached(
                "UPDATE karta_action_code SET undo = CASE undo WHEN 'asked' THEN 'sending' ELSE undo END,
                   undo_tries = ?2, undo_until = COALESCE(undo_until, ?3), undo_next = ?4
                 WHERE action = ?1",
            )?
            .execute(params![
                id,
                attempt,
                desk.now
                    .saturating_add(desk.settings.limits(&kind).send_retry_for),
                desk.now.saturating_add(within + GRACE + backoff(attempt))
            ])?;
        Ok(Some((attempt, job)))
    }

    fn finish_undo(&self, id: i64, attempt: i64, result: Ran) -> Res<()> {
        self.write("the result of an undo", |desk| {
            let found: Option<(Option<String>, i64)> = desk
                .tx
                .prepare_cached("SELECT undo, undo_tries FROM karta_action_code WHERE action = ?1")?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((Some(state), tries)) = found else {
                return Ok(());
            };
            if !matches!(&*state, "sending" | "recovering") {
                return Ok(());
            }
            match result {
                Ran::Done(_) => self.end_undo(desk, id, "done", ""),
                Ran::Failed { why, .. } => self.end_undo(desk, id, "failed", &why),
                Ran::Unsure(why) => self.end_undo(desk, id, "unknown", &why),
                Ran::Lost(_) if attempt == tries => {
                    desk.tx
                        .prepare_cached(
                            "UPDATE karta_action_code SET undo = 'recovering', undo_next = ?2
                             WHERE action = ?1",
                        )?
                        .execute(params![id, desk.now + backoff(attempt)])?;
                    Ok(())
                }
                Ran::Lost(_) => Ok(()),
            }
        })
    }

    /// An action that could not be taken back needs a person, so that is reported.
    fn end_undo(&self, desk: &Desk, id: i64, state: &str, why: &str) -> Res<()> {
        desk.tx
            .prepare_cached(
                "UPDATE karta_action_code SET undo = ?2, undo_next = NULL WHERE action = ?1",
            )?
            .execute(params![id, state])?;
        let (agent, action): (i64, String) = desk
            .tx
            .prepare_cached("SELECT agent, action FROM karta_actions WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        match state {
            "done" => desk.log(agent, &format!("`{action}` was undone")),
            "failed" => desk.report(agent, &format!("`{action}` could not be undone: {why}")),
            _ => desk.report(
                agent,
                &format!("It is unknown if `{action}` was undone: {why}"),
            ),
        }
    }
}
