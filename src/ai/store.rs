//! What is saved of each AI call, and how one begins and ends.

use rusqlite::{Connection, OptionalExtension, params};

use super::Question;
use crate::records::private::Pairs;
use crate::store::{EngineError, json};
use crate::value::Value;
use crate::work::Desk;

type Res<T> = Result<T, EngineError>;

/// The result of a call in which the AI did what there was to do and wrote no text.
pub const NOTHING: &str = "Nothing";

pub const SCHEMA: &str = "
-- What happened in an AI call since its question: calls of tools, their results, and answers
-- of the wrong form.
CREATE TABLE IF NOT EXISTS karta_rounds (
  think INTEGER NOT NULL, seq INTEGER NOT NULL, round TEXT NOT NULL,
  PRIMARY KEY (think, seq)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS karta_calls (
  id INTEGER PRIMARY KEY AUTOINCREMENT, think INTEGER NOT NULL,
  -- the ID that the service gave the call
  call TEXT NOT NULL, tool TEXT NOT NULL, input TEXT NOT NULL,
  -- asked, running, done or failed, and given once the AI has the result
  state TEXT NOT NULL, result TEXT,
  -- is it a move, and was it accepted so that the AI need not hear of it
  is_move INTEGER NOT NULL DEFAULT 0, is_quiet INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS karta_calls_think ON karta_calls(think, id);
CREATE TABLE IF NOT EXISTS karta_chat (
  id INTEGER PRIMARY KEY AUTOINCREMENT, agent INTEGER NOT NULL, person TEXT NOT NULL,
  -- was it written by the agent
  mine INTEGER NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL,
  event INTEGER,
  -- private values in it, as pairs of a field and a value
  private TEXT);
CREATE INDEX IF NOT EXISTS karta_chat_person ON karta_chat(agent, person, id);
CREATE INDEX IF NOT EXISTS karta_chat_at ON karta_chat(at);
CREATE INDEX IF NOT EXISTS karta_chat_event ON karta_chat(event) WHERE event IS NOT NULL;
CREATE TABLE IF NOT EXISTS karta_files (
  hash TEXT PRIMARY KEY, bytes BLOB NOT NULL) WITHOUT ROWID;
";

/// What AI calls have cost since then: of every agent, or of one kind.
pub fn spent(conn: &Connection, since: i64, kind: Option<&str>) -> Res<i64> {
    let sql = "SELECT COALESCE(SUM(u.cost), 0) FROM karta_usage u WHERE u.at >= ?1 AND
                 (?2 IS NULL OR u.think IN (SELECT t.id FROM karta_thinks t
                    LEFT JOIN karta_work w ON w.id = t.work
                    JOIN karta_agents a ON a.id = COALESCE(t.agent, w.agent) WHERE a.kind = ?2))";
    Ok(conn
        .prepare_cached(sql)?
        .query_row(params![since, kind], |r| r.get(0))?)
}

/// Who waits for an answer.
#[derive(Clone, Copy, Debug)]
pub struct Asker {
    pub agent: i64,
    /// The work that goes on with the answer. Without one the answer is only kept, and
    /// `Desk::answer` gives it.
    pub work: Option<i64>,
    /// The event for which it is asked. Together with the work it says which private values
    /// must not reach the AI.
    pub event: Option<i64>,
}

impl Desk<'_> {
    /// Saves one AI call. It is made once the transaction is saved.
    pub fn ask(&self, asker: Asker, question: &Question) -> Res<i64> {
        let keeper = asker.work.or(asker.event.map(|e| -e));
        let question = match keeper {
            Some(keeper) => question.hidden(&Pairs::of(self.tx, keeper)?),
            None => question.clone(),
        };
        self.tx
            .prepare_cached(
                "INSERT INTO karta_thinks (work, agent, event, model, request, state)
                 VALUES (?1, ?2, ?3, '', ?4, 'asked')",
            )?
            .execute(params![
                asker.work.unwrap_or(0),
                asker.agent,
                asker.event,
                json(&question)
            ])?;
        Ok(self.tx.last_insert_rowid())
    }

    /// How an AI call ended, or `None` while it goes on: `Answer(value)`, `Refused`, `Cut`,
    /// `Invalid` or `Failed(why)`.
    pub fn answer(&self, think: i64) -> Res<Option<Value>> {
        let saved: Option<Option<String>> = self
            .tx
            .prepare_cached("SELECT answer FROM karta_thinks WHERE id = ?1 AND state = 'answered'")?
            .query_row([think], |r| r.get(0))
            .optional()?;
        saved
            .flatten()
            .map(|a| crate::store::unjson(&a))
            .transpose()
    }

    /// Ends an AI call and lets its work go on.
    pub(super) fn end_think(&self, think: i64, value: Value) -> Res<()> {
        self.tx
            .prepare_cached(
                "UPDATE karta_thinks SET state = 'answered', answer = ?2 WHERE id = ?1",
            )?
            .execute(params![think, json(&value)])?;
        let (agent, work, frame): (i64, Option<i64>, Option<String>) = self
            .tx
            .prepare_cached(
                "SELECT COALESCE(t.agent, w.agent), w.id, w.frame FROM karta_thinks t
                 LEFT JOIN karta_work w ON w.id = t.work WHERE t.id = ?1",
            )?
            .query_row([think], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        // The program may pass over a bad result in silence, so there is always a trace.
        if !matches!(&value, Value::Variant(name, _) if name == "Answer" || name == NOTHING) {
            self.log(agent, &format!("An AI call {}", self.ending(&value)))?;
        }
        match (work, frame) {
            (Some(work), Some(frame)) => self.resume(work, &frame, value, "ready"),
            _ => Ok(()),
        }
    }
}
