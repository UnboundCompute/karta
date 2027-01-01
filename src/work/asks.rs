//! Work that waits for the answer of another agent.

use rusqlite::{OptionalExtension, params};

use super::{ACTIVE, Desk, Res};
use crate::program::HIDDEN;
use crate::records::private;
use crate::store::{json, unjson};
use crate::value::Value;

pub const SCHEMA: &str = "
-- Questions from one agent to another. The work that asked is `waiting`.
CREATE TABLE IF NOT EXISTS karta_asks (
  work INTEGER PRIMARY KEY,
  -- the question as an event, and the work that took it in a `wait`
  event INTEGER NOT NULL, taken INTEGER,
  -- the name to which the answer goes
  asker TEXT NOT NULL,
  to_agent INTEGER,
  -- something has ended, so maybe no answer can come any more
  look INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS karta_asks_event ON karta_asks(event);
CREATE INDEX IF NOT EXISTS karta_asks_to ON karta_asks(to_agent);
CREATE INDEX IF NOT EXISTS karta_asks_look ON karta_asks(work) WHERE look = 1;
";

/// What asks from the top of a program has no agent to name.
const TOP: &str = "the program";

/// What an answer came from.
pub struct Answer<'a> {
    pub event: Option<i64>,
    pub work: Option<i64>,
    pub to: &'a str,
    pub text: &'a str,
}

impl Desk<'_> {
    /// Under which name an agent asks, and is sent its answer.
    pub fn address(&self, agent: i64) -> Res<String> {
        let name = self.agent_name(agent)?;
        Ok(if name.is_empty() { TOP.into() } else { name })
    }

    /// Is this the name of an agent, and not one of a person?
    pub fn is_agent(&self, name: &str) -> bool {
        let kind = name.split_once('(').map(|(kind, _)| kind);
        let known = |k: &str| k != HIDDEN && self.newest.agent(k).is_some();
        name == TOP || (name.ends_with(')') && kind.is_some_and(known))
    }

    pub fn add_ask(&self, work: i64, event: i64, asker: &str) -> Res<()> {
        self.tx
            .prepare_cached(
                "INSERT OR REPLACE INTO karta_asks (work, event, asker) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![work, event, asker])?;
        Ok(())
    }

    /// Gives an answer to the work that waits for it. Says if there was any.
    pub fn answer_ask(&self, a: &Answer) -> Res<bool> {
        let found: Option<i64> = self
            .tx
            .prepare_cached(
                "SELECT work FROM karta_asks WHERE asker = ?1 AND (event = ?2 OR taken = ?3)
                 ORDER BY event LIMIT 1",
            )?
            .query_row(params![a.to, a.event, a.work], |r| r.get(0))
            .optional()?;
        let Some(asker) = found else { return Ok(false) };
        if let Some(from) = a.work.or(a.event.map(|e| -e)) {
            private::hand_on(self.tx, from, asker, &json(&a.text))?;
        }
        self.end_ask(asker, Value::variant("Done", Some(Value::text(a.text))))?;
        Ok(true)
    }

    fn end_ask(&self, work: i64, result: Value) -> Res<()> {
        self.tx
            .prepare_cached("DELETE FROM karta_asks WHERE work = ?1")?
            .execute([work])?;
        let row: Option<(i64, String, String)> = self
            .tx
            .prepare_cached(
                "SELECT agent, name, frame FROM karta_work WHERE id = ?1 AND state = 'waiting'",
            )?
            .query_row([work], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        if let Some((agent, name, frame)) = row {
            self.resume(work, &frame, result, "woken")?;
            self.settle(agent, &name)?;
        }
        Ok(())
    }

    pub fn is_ask(&self, event: i64) -> Res<bool> {
        let sql = "SELECT EXISTS (SELECT 1 FROM karta_asks WHERE event = ?1)";
        let mut stmt = self.tx.prepare_cached(sql)?;
        Ok(stmt.query_row([event], |r| r.get(0))?)
    }

    /// The question of this event can have no answer. Says if the event was one.
    pub fn fail_ask(&self, event: i64, why: &str) -> Res<bool> {
        let work: Option<i64> = self
            .tx
            .prepare_cached("SELECT work FROM karta_asks WHERE event = ?1")?
            .query_row([event], |r| r.get(0))
            .optional()?;
        if let Some(work) = work {
            self.end_ask(work, Value::variant("Failed", Some(Value::text(why))))?;
        }
        Ok(work.is_some())
    }

    /// The work that asked has ended. A question that nobody has seen yet goes with it.
    pub(super) fn drop_ask(&self, work: i64) -> Res<()> {
        for sql in [
            "DELETE FROM karta_events WHERE stage IN ('new','told')
               AND seq = (SELECT event FROM karta_asks WHERE work = ?1)",
            "DELETE FROM karta_asks WHERE work = ?1",
        ] {
            self.tx.prepare_cached(sql)?.execute([work])?;
        }
        Ok(())
    }

    /// The agent that a question went to.
    pub fn ask_reached(&self, event: i64, agent: i64) -> Res<()> {
        self.tx
            .prepare_cached("UPDATE karta_asks SET to_agent = ?2 WHERE event = ?1")?
            .execute([event, agent])?;
        Ok(())
    }

    /// Work that was waiting has taken the question, and answers for an event of its own.
    pub fn ask_taken(&self, event: i64, work: i64) -> Res<()> {
        self.tx
            .prepare_cached("UPDATE karta_asks SET taken = ?2 WHERE event = ?1")?
            .execute([event, work])?;
        Ok(())
    }

    /// Questions that were taken together are answered by one piece of work.
    pub(super) fn ask_merged(&self, from: Option<i64>, to: Option<i64>) -> Res<()> {
        if from != to {
            self.tx
                .prepare_cached("UPDATE karta_asks SET event = ?2 WHERE event = ?1")?
                .execute([from, to])?;
        }
        Ok(())
    }

    /// Something of this agent has ended, maybe the last thing that could have answered.
    pub fn look_at_asks(&self, agent: i64) -> Res<()> {
        self.tx
            .prepare_cached("UPDATE karta_asks SET look = 1 WHERE to_agent = ?1 AND look = 0")?
            .execute([agent])?;
        Ok(())
    }

    /// Ends one question that can have no answer any more. Says if there was one to look at.
    pub fn check_ask(&self) -> Res<bool> {
        type Row = (i64, i64, Option<i64>, String, i64);
        let row: Option<Row> = self
            .tx
            .prepare_cached(
                "SELECT work, event, taken, asker, to_agent FROM karta_asks WHERE look = 1
                 ORDER BY work LIMIT 1",
            )?
            .query_row([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()?;
        let Some((work, event, taken, asker, to)) = row else {
            return Ok(false);
        };
        let open: bool = self
            .tx
            .prepare_cached(&format!(
                "SELECT EXISTS (SELECT 1 FROM karta_events WHERE seq = ?1 AND stage <> 'done')
                   OR EXISTS (SELECT 1 FROM karta_work WHERE (event = ?1 OR id = ?2)
                        AND (state IN {ACTIVE} OR state IN ('queued','held')))
                   OR EXISTS (SELECT 1 FROM karta_thinks WHERE event = ?1
                        AND state IN ('asked','tools'))
                   OR EXISTS (SELECT 1 FROM karta_actions WHERE (event = ?1 OR work = ?2)
                        AND state IN ('held','kept','asked','sending','recovering'))"
            ))?
            .query_row(params![event, taken], |r| r.get(0))?;
        if open {
            self.tx
                .prepare_cached("UPDATE karta_asks SET look = 0 WHERE work = ?1")?
                .execute([work])?;
            return Ok(true);
        }
        let name = self.agent_name(to)?;
        let why = match self.stopped_answer(event, taken, &asker)? {
            Some(why) => format!("The answer of `{name}` {why}"),
            None => format!("`{name}` has ended this without an answer"),
        };
        self.end_ask(work, Value::variant("Failed", Some(Value::Text(why))))?;
        Ok(true)
    }

    /// Why a message to the asker did not go out, if there was one.
    fn stopped_answer(&self, event: i64, taken: Option<i64>, asker: &str) -> Res<Option<String>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT inputs, result FROM karta_actions WHERE (event = ?1 OR work = ?2)
               AND action = 'send' AND result IS NOT NULL ORDER BY id DESC",
        )?;
        let rows = stmt.query_map(params![event, taken], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (inputs, result) = row?;
            let inputs: Vec<(String, Value)> = unjson(&inputs)?;
            let to = |(_, v): &(String, Value)| matches!(v, Value::Person(p) if p == asker);
            if inputs.iter().any(to) {
                return Ok(Some(unjson::<Value>(&result)?.ending()));
            }
        }
        Ok(None)
    }
}
