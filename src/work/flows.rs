//! Cases that can wait: where each stands, and what its steps have given.

use rusqlite::{OptionalExtension, params};

use super::{Desk, Res};
use crate::store::{json, unjson};
use crate::turn::Frame;
use crate::value::Value;

/// No place in the code is ever saved here, only names.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS karta_flows (
  id INTEGER PRIMARY KEY AUTOINCREMENT, agent INTEGER NOT NULL,
  -- how the case matches, as it is written
  name TEXT NOT NULL,
  work INTEGER NOT NULL, event INTEGER NOT NULL, person TEXT NOT NULL,
  -- open, paused or gone (its case is not in the program), or ended: done, passed, reverted,
  -- failed, cancelled, or closed because its time was over
  state TEXT NOT NULL,
  step TEXT NOT NULL DEFAULT '', error TEXT,
  started INTEGER NOT NULL, changed INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS karta_flows_open ON karta_flows(state, agent);
CREATE INDEX IF NOT EXISTS karta_flows_work ON karta_flows(work);
CREATE TABLE IF NOT EXISTS karta_answers (
  id INTEGER PRIMARY KEY AUTOINCREMENT, flow INTEGER NOT NULL,
  step TEXT NOT NULL,
  -- value for what the step gave, or ask, think, act, now and others, with their place
  -- among the same kind in this step
  kind TEXT NOT NULL, n INTEGER NOT NULL,
  value TEXT NOT NULL, at INTEGER NOT NULL,
  -- the action that gave it
  action INTEGER,
  UNIQUE (flow, step, kind, n));
";

/// A flow can only go on, or be stopped, in these.
pub const LIVE: &str = "('open','paused','gone')";

/// A message that has gone out, or may have.
const OUT: &str = "('sending','recovering','done','unknown')";

/// What a step may do again: all but an action that was done and could not be undone.
pub(super) const TAKEN_BACK: &str = "(action IS NULL OR action IN (
    SELECT a.id FROM karta_actions a LEFT JOIN karta_action_code c ON c.action = a.id
    WHERE a.state IN ('cancelled','blocked','failed') OR a.action = 'send'
      OR c.undo IN ('after','asked','sending','recovering','done')))";

/// One thing that a step has done.
#[derive(Clone, Debug)]
pub struct Entry {
    pub step: String,
    pub kind: String,
    pub n: u32,
    pub value: Value,
}

/// The saved line of a flow.
#[derive(Clone, Debug)]
pub struct Flow {
    pub id: i64,
    pub agent: i64,
    pub name: String,
    pub work: i64,
    pub event: i64,
    pub person: String,
    pub state: String,
    pub step: String,
    pub error: Option<String>,
    pub started: i64,
    pub changed: i64,
}

impl Flow {
    pub(super) const ALL: &str = "SELECT id, agent, name, work, event, person, state, step, error,
                                         started, changed FROM karta_flows";

    pub(super) fn read(r: &rusqlite::Row) -> rusqlite::Result<Flow> {
        Ok(Flow {
            id: r.get(0)?,
            agent: r.get(1)?,
            name: r.get(2)?,
            work: r.get(3)?,
            event: r.get(4)?,
            person: r.get(5)?,
            state: r.get(6)?,
            step: r.get(7)?,
            error: r.get(8)?,
            started: r.get(9)?,
            changed: r.get(10)?,
        })
    }
}

/// The inputs of an action, by their names.
type Inputs = Vec<(String, Value)>;

impl Desk<'_> {
    /// Saves what a step has done. What is saved first stays, except for a value that no
    /// longer fits its type.
    pub fn keep(&self, flow: i64, e: &Entry) -> Res<()> {
        let action: Option<i64> = match e.kind.starts_with("act ") {
            true => self
                .tx
                .prepare_cached(
                    "SELECT MAX(a.id) FROM karta_actions a JOIN karta_flows f ON f.work = a.work
                     WHERE f.id = ?1",
                )?
                .query_row([flow], |r| r.get(0))?,
            false => None,
        };
        self.tx
            .prepare_cached(
                "INSERT INTO karta_answers (flow, step, kind, n, value, at, action)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (flow, step, kind, n)
                 DO UPDATE SET value = excluded.value, at = excluded.at, action = excluded.action",
            )?
            .execute(params![
                flow,
                e.step,
                e.kind,
                e.n,
                json(&e.value),
                self.now,
                action
            ])?;
        Ok(())
    }

    pub fn kept(&self, flow: i64, step: &str, kind: &str, n: u32) -> Res<Option<Value>> {
        let saved: Option<String> = self
            .tx
            .prepare_cached(
                "SELECT value FROM karta_answers
                 WHERE flow = ?1 AND step = ?2 AND kind = ?3 AND n = ?4",
            )?
            .query_row(params![flow, step, kind, n], |r| r.get(0))
            .optional()?;
        saved.map(|v| unjson(&v)).transpose()
    }

    pub fn flow(&self, id: i64) -> Res<Option<Flow>> {
        Ok(self
            .tx
            .prepare_cached(&format!("{} WHERE id = ?1", Flow::ALL))?
            .query_row([id], Flow::read)
            .optional()?)
    }

    /// Begins a case for a message, inside of another one if that is given with the person
    /// whom it is about. Gives the id of the flow.
    pub fn begin_flow(
        &self,
        agent: i64,
        name: &str,
        (event, turn): (i64, i64),
        program: &str,
        outer: Option<(i64, &str)>,
    ) -> Res<i64> {
        let (sender, payload): (String, String) = self
            .tx
            .prepare_cached("SELECT sender, payload FROM karta_events WHERE seq = ?1")?
            .query_row([event], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let (key, start): (String, String) = self
            .tx
            .prepare_cached("SELECT key, start FROM karta_agents WHERE id = ?1")?
            .query_row([agent], |r| Ok((r.get(0)?, r.get(1)?)))?;
        self.tx
            .prepare_cached(
                "INSERT INTO karta_flows (agent, name, work, event, person, state, started, changed)
                 VALUES (?1, ?2, 0, ?3, ?4, 'open', ?5, ?5)",
            )?
            .execute(params![agent, name, event, sender, self.now])?;
        let flow = self.tx.last_insert_rowid();
        if let Some((outer, person)) = outer {
            self.put_inside(flow, outer, person)?;
        }
        self.use_flow(flow)?;
        let mut frame = Frame::of_flow(flow, unjson(&key)?, unjson(&start)?, unjson(&payload)?);
        frame.outer = outer.map(|o| o.0);
        // Each has a name of its own, so no flow waits for another.
        let base = format!("case {name}");
        self.tx
            .prepare_cached(
                "INSERT INTO karta_work (agent, name, base, is_on, place, policy, program, state,
                                         event, turn, by_case, inputs, frame, flow)
                 VALUES (?1, ?2, ?3, 0, 0, 'queue', ?4, 'ready', ?5, ?6, 0, '[]', ?7, ?8)",
            )?
            .execute(params![
                agent,
                format!("{base} #{flow}"),
                base,
                program,
                event,
                turn,
                json(&frame),
                flow
            ])?;
        let work = self.tx.last_insert_rowid();
        self.tx
            .prepare_cached("UPDATE karta_flows SET work = ?2 WHERE id = ?1")?
            .execute([flow, work])?;
        Ok(flow)
    }

    /// Sends the messages that waited for this flow, all of them or those to one person.
    pub(crate) fn let_go(&self, flow: i64, person: Option<&str>) -> Res<()> {
        for (id, _) in self.messages(flow, person, "('kept')")? {
            self.tx
                .prepare_cached("UPDATE karta_actions SET state = 'asked' WHERE id = ?1")?
                .execute([id])?;
        }
        Ok(())
    }

    /// The messages of a flow in some states, with their inputs.
    pub(crate) fn messages(
        &self,
        flow: i64,
        person: Option<&str>,
        states: &str,
    ) -> Res<Vec<(i64, Inputs)>> {
        let rows: Vec<(i64, String)> = self
            .tx
            .prepare_cached(&format!(
                "SELECT id, inputs FROM karta_actions
                 WHERE flow = ?1 AND action = 'send' AND state IN {states} ORDER BY id"
            ))?
            .query_map([flow], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut all = Vec::new();
        for (id, inputs) in rows {
            let inputs: Vec<(String, Value)> = unjson(&inputs)?;
            let to = |v: &Value| matches!(v, Value::Person(p) if person.is_none_or(|w| w == p));
            if inputs.first().is_some_and(|(_, v)| to(v)) {
                all.push((id, inputs));
            }
        }
        Ok(all)
    }

    /// Everybody who was told something by this flow, with the last message to them. A question
    /// told nobody anything that could be wrong now.
    pub(crate) fn told(&self, flow: i64) -> Res<Vec<(String, i64)>> {
        let mut people: Vec<(String, i64)> = Vec::new();
        for (id, inputs) in self.messages(flow, None, OUT)? {
            if self.is_question(id)? {
                continue;
            }
            let Some((_, Value::Person(person))) = inputs.into_iter().next() else {
                continue;
            };
            people.retain(|(p, _)| *p != person);
            people.push((person, id));
        }
        Ok(people)
    }

    /// Did this action send a question.
    pub(crate) fn is_question(&self, action: i64) -> Res<bool> {
        Ok(self
            .tx
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM karta_asked WHERE action = ?1)")?
            .query_row([action], |r| r.get(0))?)
    }

    /// Nothing if the message was deleted.
    pub(crate) fn sent_inputs(&self, action: i64) -> Res<Vec<(String, Value)>> {
        let saved: Option<String> = self
            .tx
            .prepare_cached("SELECT inputs FROM karta_actions WHERE id = ?1")?
            .query_row([action], |r| r.get(0))
            .optional()?;
        saved.map_or(Ok(Vec::new()), |s| unjson(&s))
    }

    pub fn mark_flow(&self, id: i64, state: &str, step: &str, error: Option<&str>) -> Res<()> {
        self.tx
            .prepare_cached(
                "UPDATE karta_flows SET state = ?2, step = ?3, error = ?4, changed = ?5 WHERE id = ?1",
            )?
            .execute(params![id, state, step, error, self.now])?;
        Ok(())
    }

    /// Forgets what the steps did whose changes were taken back. What people have said stays,
    /// and so does an action that could not be undone: it is never done twice.
    pub fn clear_answers(&self, flow: i64, step: Option<&str>) -> Res<()> {
        self.tx
            .prepare_cached(&format!(
                r#"DELETE FROM karta_answers
                 WHERE flow = ?1 AND (?2 IS NULL OR step = ?2) AND {TAKEN_BACK}
                   AND NOT (kind = 'ask' AND value LIKE '{{"Variant":["Done"%')"#
            ))?
            .execute(params![flow, step])?;
        Ok(())
    }
}
