//! What is saved of each AI call, and how one begins and ends.

use rusqlite::{Connection, OptionalExtension, params};

use super::Question;
use crate::store::{EngineError, json};
use crate::value::Value;
use crate::work::Desk;

type Res<T> = Result<T, EngineError>;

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
  -- the work that runs the tool
  work INTEGER);
CREATE INDEX IF NOT EXISTS karta_calls_think ON karta_calls(think, id);
CREATE INDEX IF NOT EXISTS karta_calls_work ON karta_calls(work);
CREATE TABLE IF NOT EXISTS karta_chat (
  id INTEGER PRIMARY KEY AUTOINCREMENT, agent INTEGER NOT NULL, person TEXT NOT NULL,
  -- was it written by the agent
  mine INTEGER NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL,
  event INTEGER);
CREATE INDEX IF NOT EXISTS karta_chat_person ON karta_chat(agent, person, id);
CREATE TABLE IF NOT EXISTS karta_files (
  hash TEXT PRIMARY KEY, bytes BLOB NOT NULL) WITHOUT ROWID;
";

/// Columns that older files do not have.
pub fn add_columns(tx: &Connection) -> Res<()> {
    for (table, column) in [("usage", "cost"), ("thinks", "agent")] {
        let sql = "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)";
        let there: bool = tx.query_row(sql, [table, column], |r| r.get(0))?;
        if !there {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} INTEGER"))?;
        }
    }
    Ok(())
}

/// What AI calls have cost since then: of every agent, or of one kind.
pub fn spent(conn: &Connection, since: i64, kind: Option<&str>) -> Res<i64> {
    let sql = "SELECT COALESCE(SUM(u.cost), 0) FROM usage u WHERE u.at >= ?1 AND
                 (?2 IS NULL OR u.think IN (SELECT t.id FROM thinks t
                    LEFT JOIN work w ON w.id = t.work
                    JOIN agents a ON a.id = COALESCE(t.agent, w.agent) WHERE a.kind = ?2))";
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
}

impl Desk<'_> {
    /// Saves one AI call. It is made once the transaction is saved.
    pub fn ask(&self, asker: Asker, question: &Question) -> Res<i64> {
        self.tx
            .prepare_cached(
                "INSERT INTO thinks (work, agent, model, request, state)
                 VALUES (?1, ?2, '', ?3, 'asked')",
            )?
            .execute(params![
                asker.work.unwrap_or(0),
                asker.agent,
                json(question)
            ])?;
        Ok(self.tx.last_insert_rowid())
    }

    /// How an AI call ended, or `None` while it goes on: `Answer(value)`, `Refused`, `Cut`,
    /// `Invalid` or `Failed(why)`.
    pub fn answer(&self, think: i64) -> Res<Option<Value>> {
        let saved: Option<Option<String>> = self
            .tx
            .prepare_cached("SELECT answer FROM thinks WHERE id = ?1 AND state = 'answered'")?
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
            .prepare_cached("UPDATE thinks SET state = 'answered', answer = ?2 WHERE id = ?1")?
            .execute(params![think, json(&value)])?;
        let (agent, work, frame): (i64, Option<i64>, Option<String>) = self
            .tx
            .prepare_cached(
                "SELECT COALESCE(t.agent, w.agent), w.id, w.frame FROM thinks t
                 LEFT JOIN work w ON w.id = t.work WHERE t.id = ?1",
            )?
            .query_row([think], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        // The program may pass over a bad result in silence, so there is always a trace.
        if !matches!(&value, Value::Variant(name, _) if name == "Answer") {
            self.log(agent, &format!("An AI call {}", value.ending()))?;
        }
        match (work, frame) {
            (Some(work), Some(frame)) => self.resume(work, &frame, value, "ready"),
            _ => Ok(()),
        }
    }
}
