//! What an open case waits for: how long it does, whom it reminds, and the cases inside it.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{Desk, Flow, Res};
use crate::store::{json, next_turn, unjson};
use crate::value::Value;

/// How an open case was told to remind people.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reminders {
    /// How long after the last thing that happened, the shortest first.
    pub after: Vec<i64>,
    pub text: String,
}

/// What is due for an open case.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Due {
    Close,
    Remind,
}

/// A case of this kind only reminds of another one.
const REMINDER: &str = "%> reminder";

impl Desk<'_> {
    /// Something has happened in this case, and so in those around it. All times begin anew.
    pub(crate) fn touch_flow(&self, flow: i64) -> Res<()> {
        let mut next = Some(flow);
        while let Some(id) = next {
            self.tx
                .prepare_cached("UPDATE karta_flows SET since = ?2, reminded = 0 WHERE id = ?1")?
                .execute([id, self.now])?;
            self.plan_due(id)?;
            next = self.outer_of(id)?;
        }
        Ok(())
    }

    /// Makes it the case in use, and the cases around it the next ones after it.
    pub(crate) fn use_flow(&self, flow: i64) -> Res<()> {
        let mut all = vec![flow];
        while let Some(outer) = self.outer_of(all[all.len() - 1])? {
            all.push(outer);
        }
        for id in all.into_iter().rev() {
            let now = next_turn(self.tx)?;
            self.tx
                .prepare_cached("UPDATE karta_flows SET used = ?2 WHERE id = ?1")?
                .execute([id, now])?;
        }
        Ok(())
    }

    pub(crate) fn outer_of(&self, flow: i64) -> Res<Option<i64>> {
        let found = self
            .tx
            .prepare_cached("SELECT outer FROM karta_flows WHERE id = ?1")?
            .query_row([flow], |r| r.get(0))
            .optional()?;
        Ok(found.flatten())
    }

    /// The cases inside others that had this message and ended with `continue`, each with the
    /// case around it.
    pub(crate) fn passed_inside(&self, event: i64) -> Res<Vec<(i64, String)>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT outer, name FROM karta_flows
             WHERE event = ?1 AND outer IS NOT NULL AND state = 'passed'",
        )?;
        let all = stmt.query_map([event], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    pub(crate) fn remember(&self, flow: i64, ms: i64) -> Res<()> {
        self.tx
            .prepare_cached("UPDATE karta_flows SET remember = ?2 WHERE id = ?1")?
            .execute([flow, ms])?;
        self.plan_due(flow)
    }

    pub(crate) fn remind(&self, flow: i64, all: &Reminders) -> Res<()> {
        self.tx
            .prepare_cached("UPDATE karta_flows SET remind = ?2 WHERE id = ?1")?
            .execute(params![flow, json(all)])?;
        self.plan_due(flow)
    }

    pub(crate) fn reminders(&self, flow: i64) -> Res<Option<Reminders>> {
        let saved: Option<String> = self
            .tx
            .prepare_cached("SELECT remind FROM karta_flows WHERE id = ?1")?
            .query_row([flow], |r| r.get(0))?;
        saved.as_deref().map(unjson).transpose()
    }

    /// When this case must be looked at next.
    fn plan_due(&self, flow: i64) -> Res<()> {
        let (close, remind) = self.times(flow)?;
        let due = [close, remind].into_iter().flatten().min();
        self.tx
            .prepare_cached("UPDATE karta_flows SET due = ?2 WHERE id = ?1")?
            .execute(params![flow, due])?;
        Ok(())
    }

    /// When it closes, and when it reminds somebody.
    fn times(&self, flow: i64) -> Res<(Option<i64>, Option<i64>)> {
        let (since, remember, done): (i64, Option<i64>, usize) = self
            .tx
            .prepare_cached(
                "SELECT COALESCE(since, started), remember, reminded FROM karta_flows
                 WHERE id = ?1",
            )?
            .query_row([flow], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let remind = self.reminders(flow)?;
        let next = remind.and_then(|r| r.after.get(done).copied());
        let at = |ms: i64| since.saturating_add(ms);
        Ok((remember.map(at), next.map(at)))
    }

    /// One open case for which a time has come.
    pub(crate) fn due_flow(&self) -> Res<Option<(Flow, Due)>> {
        let flow = self
            .tx
            .prepare_cached(&format!(
                "{} WHERE state = 'open' AND due <= ?1
                   AND (?2 IS NULL OR agent NOT IN (SELECT value FROM json_each(?2)))
                 ORDER BY due, id LIMIT 1",
                Flow::ALL
            ))?
            .query_row(params![self.now, self.outside.resting_agents()], Flow::read)
            .optional()?;
        let Some(flow) = flow else { return Ok(None) };
        let (close, _) = self.times(flow.id)?;
        let due = match close.is_some_and(|t| t <= self.now) {
            true => Due::Close,
            false => Due::Remind,
        };
        Ok(Some((flow, due)))
    }

    /// Counts all whose time is over, so that nobody gets two at once after a long stop.
    pub(crate) fn count_reminder(&self, flow: i64) -> Res<()> {
        let since: i64 = self
            .tx
            .prepare_cached("SELECT COALESCE(since, started) FROM karta_flows WHERE id = ?1")?
            .query_row([flow], |r| r.get(0))?;
        let all = self.reminders(flow)?.map_or(Vec::new(), |r| r.after);
        let is_over = |ms: &&i64| since.saturating_add(**ms) <= self.now;
        let over = all.iter().filter(is_over).count();
        self.tx
            .prepare_cached("UPDATE karta_flows SET reminded = ?2 WHERE id = ?1")?
            .execute(params![flow, over])?;
        self.plan_due(flow)
    }

    /// Those who have not answered this case yet.
    pub(crate) fn awaited(&self, flow: i64) -> Res<Vec<String>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT DISTINCT a.person FROM karta_questions q JOIN karta_asked a ON a.question = q.id
             WHERE q.flow = ?1 AND q.state = 'open' AND NOT a.lost
               -- While a case inside it is open, that one waits for the person.
               AND (q.talk <> ?2 OR NOT EXISTS (SELECT 1 FROM karta_flows f
                 WHERE f.outer = q.flow AND f.state = 'open' AND f.name NOT LIKE ?3))
             ORDER BY a.person",
        )?;
        let all = stmt.query_map(params![flow, super::TALK_INNER, REMINDER], |r| r.get(0))?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// Puts a case into the one that it stands in, and says whom it is with.
    pub(crate) fn put_inside(&self, flow: i64, outer: i64, person: &str) -> Res<()> {
        self.tx
            .prepare_cached("UPDATE karta_flows SET outer = ?2, person = ?3 WHERE id = ?1")?
            .execute(params![flow, outer, person])?;
        Ok(())
    }

    /// A case that only waits for one of those inside it goes on when that is done.
    pub(crate) fn inner_done(&self, flow: &Flow) -> Res<()> {
        let Some(outer) = self.outer_of(flow.id)? else {
            return Ok(());
        };
        let waits = super::asked::open_of(self.tx, outer)?;
        for (q, _) in waits {
            if q.talk == super::TALK_INNER {
                let done = Value::variant("Done", Some(Value::text("")));
                self.end_question(&q, Some(&flow.person), done)?;
            }
        }
        Ok(())
    }

    /// Was one of the cases inside it done already.
    pub(crate) fn has_done_inner(&self, flow: i64) -> Res<bool> {
        Ok(self
            .tx
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM karta_flows
                 WHERE outer = ?1 AND state = 'done' AND name NOT LIKE ?2)",
            )?
            .query_row(params![flow, REMINDER], |r| r.get(0))?)
    }

    /// The open cases of an agent with this person. The first one is the one in use.
    pub(crate) fn open_flows(&self, agent: i64, person: &str) -> Res<Vec<Flow>> {
        let sql = format!(
            "{} WHERE agent = ?1 AND person = ?2 AND state = 'open' AND name NOT LIKE ?3
             ORDER BY used DESC, id DESC LIMIT 20",
            Flow::ALL
        );
        let mut stmt = self.tx.prepare_cached(&sql)?;
        let all = stmt.query_map(params![agent, person, REMINDER], Flow::read)?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// The message that a case began with.
    pub(crate) fn first_words(&self, flow: &Flow) -> Res<String> {
        let payload: Option<String> = self
            .tx
            .prepare_cached("SELECT payload FROM karta_events WHERE seq = ?1")?
            .query_row([flow.event], |r| r.get(0))
            .optional()?;
        let payload: Option<Value> = payload.as_deref().map(unjson).transpose()?;
        let text = payload.as_ref().and_then(|p| p.field("text"));
        Ok(text.map_or(String::new(), Value::show))
    }

    /// A case that is open although the one around it was stopped.
    pub(crate) fn orphan(&self) -> Res<Option<(i64, bool)>> {
        Ok(self
            .tx
            .prepare_cached(&format!(
                "SELECT f.id, o.state = 'closed' FROM karta_flows f
                 JOIN karta_flows o ON o.id = f.outer
                 WHERE f.outer IS NOT NULL AND f.state IN {}
                   AND (?1 IS NULL OR f.agent NOT IN (SELECT value FROM json_each(?1)))
                   AND o.state IN ('closed','cancelled','reverted') LIMIT 1",
                super::LIVE
            ))?
            .query_row([self.outside.resting_agents()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?)
    }

    /// The open cases directly in this one, the newest first.
    pub(crate) fn inner_open(&self, outer: i64) -> Res<Vec<i64>> {
        let sql = format!(
            "SELECT id FROM karta_flows WHERE outer = ?1 AND state IN {} ORDER BY id DESC",
            super::LIVE
        );
        let mut stmt = self.tx.prepare_cached(&sql)?;
        let all = stmt.query_map([outer], |r| r.get(0))?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// Ends a case without a transaction whose time is over. What it has done stays.
    pub(crate) fn close_flow(&self, flow: &Flow) -> Res<()> {
        self.let_go(flow.id, None)?;
        self.forget(flow.work)?;
        // It says itself why it cannot be, which is no matter here.
        let _ended = self.cancel_flow(flow.id)?;
        self.mark_flow(flow.id, "closed", &flow.step, None)
    }
}
