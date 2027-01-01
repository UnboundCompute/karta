//! Questions to people, from the moment they are asked until an answer is there.

use rusqlite::{OptionalExtension, Row, params};

use super::{Desk, Entry, Res};
use crate::ai::Shape;
use crate::store::{json, unjson};
use crate::turn::Frame;
use crate::value::Value;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS karta_questions (
  id INTEGER PRIMARY KEY AUTOINCREMENT, agent INTEGER NOT NULL, work INTEGER NOT NULL,
  -- the place in a case, by name, if it was asked by one
  flow INTEGER, step TEXT, n INTEGER,
  -- what the code wants to know, and what the person was sent
  purpose TEXT NOT NULL, text TEXT NOT NULL,
  -- the form of the answer, and how many numbered things are asked about
  shape TEXT NOT NULL, items INTEGER,
  -- is the text of the code sent as it is
  exact INTEGER NOT NULL,
  -- the inputs of `send`, if it is an action of the program
  send TEXT,
  -- answers to some of the numbered things, as pairs of a number and a value
  parts TEXT NOT NULL DEFAULT '[]',
  -- how many more times it may be asked
  tries INTEGER,
  -- how many changes its case had made before
  changes INTEGER NOT NULL DEFAULT 0,
  -- open, answered, failed or closed
  state TEXT NOT NULL DEFAULT 'open',
  answer TEXT, who TEXT, at INTEGER NOT NULL, ended INTEGER);
CREATE INDEX IF NOT EXISTS karta_questions_open ON karta_questions(work) WHERE state = 'open';
CREATE INDEX IF NOT EXISTS karta_questions_flow ON karta_questions(flow, step, n)
  WHERE flow IS NOT NULL;
-- To whom it was sent, and with which action.
CREATE TABLE IF NOT EXISTS karta_asked (
  question INTEGER NOT NULL, person TEXT NOT NULL, action INTEGER NOT NULL,
  lost INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (question, person)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS karta_asked_person ON karta_asked(person, question);
CREATE INDEX IF NOT EXISTS karta_asked_action ON karta_asked(action);
";

/// A question as it is saved.
#[derive(Clone, Debug)]
pub struct Asked {
    pub id: i64,
    pub agent: i64,
    pub work: i64,
    /// The flow, the step, and the place among the questions of that step.
    pub place: Option<(i64, String, u32)>,
    pub purpose: String,
    pub text: String,
    pub shape: Shape,
    /// How many numbered things it is about.
    pub items: Option<usize>,
    pub exact: bool,
    /// The names and the last values of the inputs of `send`.
    pub send: Option<(Vec<String>, Vec<Value>)>,
    pub parts: Vec<(usize, Value)>,
    pub tries: Option<i64>,
    /// How many changes its case had made before it was asked.
    pub changes: i64,
    pub at: i64,
}

/// A question that was answered, as the place that a case can go back to.
pub struct Before {
    pub question: i64,
    pub step: String,
    pub n: u32,
    pub changes: i64,
    /// Where its answer stands among all that the flow has saved.
    answer: i64,
}

impl Asked {
    /// The answer, if it takes no AI to read it.
    pub fn read_plain(&self, text: &str) -> Option<Value> {
        match self.items {
            None => self.shape.read_plain(text),
            Some(_) => None,
        }
    }
}

const ALL: &str = "SELECT q.id, q.agent, q.work, q.flow, q.step, q.n, q.purpose, q.text, q.shape,
                          q.items, q.exact, q.send, q.parts, q.tries, q.at, q.changes
                   FROM karta_questions q";

fn read(r: &Row) -> rusqlite::Result<(Asked, String, Option<String>, String)> {
    let flow: Option<i64> = r.get(3)?;
    let asked = Asked {
        id: r.get(0)?,
        agent: r.get(1)?,
        work: r.get(2)?,
        place: match flow {
            Some(flow) => Some((flow, r.get(4)?, r.get(5)?)),
            None => None,
        },
        purpose: r.get(6)?,
        text: r.get(7)?,
        shape: Shape::Text,
        items: r.get(9)?,
        exact: r.get(10)?,
        send: None,
        parts: Vec::new(),
        tries: r.get(13)?,
        at: r.get(14)?,
        changes: r.get(15)?,
    };
    Ok((asked, r.get(8)?, r.get(11)?, r.get(12)?))
}

impl Desk<'_> {
    fn questions(&self, which: &str, with: impl rusqlite::Params) -> Res<Vec<Asked>> {
        let rows: Vec<_> = self
            .tx
            .prepare_cached(&format!("{ALL} {which}"))?
            .query_map(with, read)?
            .collect::<Result<_, _>>()?;
        let all = rows.into_iter().map(|(mut q, shape, send, parts)| {
            q.shape = unjson(&shape)?;
            q.send = send.as_deref().map(unjson).transpose()?;
            q.parts = unjson(&parts)?;
            Ok(q)
        });
        all.collect()
    }

    pub fn question(&self, id: i64) -> Res<Option<Asked>> {
        Ok(self.questions("WHERE q.id = ?1", [id])?.pop())
    }

    /// What this person was asked and has not answered, the latest first. Karta itself needs
    /// this to find out what a message answers. No code of a program can see it.
    pub fn open_questions(&self, person: &str) -> Res<Vec<Asked>> {
        self.questions(
            "JOIN karta_asked a ON a.question = q.id
             WHERE a.person = ?1 AND NOT a.lost AND q.state = 'open' ORDER BY q.id DESC LIMIT 20",
            [person],
        )
    }

    /// The question of a flow that still waits at this place.
    pub(crate) fn question_at(&self, (flow, step, n): &(i64, String, u32)) -> Res<Option<Asked>> {
        let sql = "WHERE q.flow = ?1 AND q.step = ?2 AND q.n = ?3 AND q.state = 'open'";
        Ok(self.questions(sql, params![flow, step, n])?.pop())
    }

    /// The last thing that this person has answered to a flow, if it still counts.
    pub(crate) fn last_answer(&self, flow: i64, person: &str) -> Res<Option<Before>> {
        Ok(self
            .tx
            .prepare_cached(
                r#"SELECT q.id, q.step, q.n, q.changes, w.id FROM karta_questions q
                   JOIN karta_asked a ON a.question = q.id AND a.person = ?2
                   JOIN karta_answers w ON w.flow = q.flow AND w.step = q.step AND w.kind = 'ask'
                     AND w.n = q.n
                   WHERE q.flow = ?1 AND q.state = 'answered'
                     AND w.value LIKE '{"Variant":["Done"%' ORDER BY q.id DESC LIMIT 1"#,
            )?
            .query_row(params![flow, person], |r| {
                Ok(Before {
                    question: r.get(0)?,
                    step: r.get(1)?,
                    n: r.get(2)?,
                    changes: r.get(3)?,
                    answer: r.get(4)?,
                })
            })
            .optional()?)
    }

    /// Forgets this answer and what came after it, in all steps or only in one. An action
    /// that could not be undone stays, so that it is never done twice.
    pub(crate) fn clear_from(&self, flow: i64, q: &Before, only: Option<&str>) -> Res<()> {
        self.tx
            .prepare_cached(&format!(
                "DELETE FROM karta_answers WHERE flow = ?1 AND {} AND (
                   (id >= ?2 AND (?3 IS NULL OR step = ?3))
                   -- It will need new words, too
                   OR id = (SELECT MAX(id) FROM karta_answers WHERE flow = ?1 AND step = ?4
                            AND kind LIKE 'words for %' AND id < ?2))",
                super::flows::TAKEN_BACK
            ))?
            .execute(params![flow, q.answer, only, q.step])?;
        Ok(())
    }

    pub(crate) fn people_of(&self, question: i64) -> Res<Vec<String>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT person FROM karta_asked WHERE question = ?1 AND NOT lost ORDER BY person",
        )?;
        let all = stmt.query_map([question], |r| r.get(0))?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// What came back when the question was sent to this person.
    pub(crate) fn sent_as(&self, question: i64, person: &str) -> Res<Option<Value>> {
        let result: Option<Option<String>> = self
            .tx
            .prepare_cached(
                "SELECT a.result FROM karta_asked q JOIN karta_actions a ON a.id = q.action
                 WHERE q.question = ?1 AND q.person = ?2",
            )?
            .query_row(params![question, person], |r| r.get(0))
            .optional()?;
        result.flatten().map(|r| unjson(&r)).transpose()
    }

    pub(crate) fn save_question(&self, q: &Asked) -> Res<i64> {
        let (flow, step, n) = match &q.place {
            Some((flow, step, n)) => (Some(flow), Some(step), Some(n)),
            None => (None, None, None),
        };
        self.tx
            .prepare_cached(
                "INSERT INTO karta_questions (agent, work, flow, step, n, purpose, text, shape,
                                              items, exact, send, tries, at, changes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?
            .execute(params![
                q.agent,
                q.work,
                flow,
                step,
                n,
                q.purpose,
                q.text,
                json(&q.shape),
                q.items,
                q.exact,
                q.send.as_ref().map(json),
                q.tries,
                self.now,
                q.changes
            ])?;
        Ok(self.tx.last_insert_rowid())
    }

    pub(crate) fn sent_question(&self, id: i64, person: &str, action: i64, lost: bool) -> Res<()> {
        self.tx
            .prepare_cached(
                "INSERT OR REPLACE INTO karta_asked (question, person, action, lost)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![id, person, action, lost])?;
        Ok(())
    }

    /// Nobody waits for the questions of this work any more, except for one.
    pub fn close_questions(&self, work: i64, except: Option<i64>) -> Res<()> {
        self.tx
            .prepare_cached(
                "UPDATE karta_questions SET state = 'closed', ended = ?3
                 WHERE work = ?1 AND state = 'open' AND id IS NOT ?2",
            )?
            .execute(params![work, except, self.now])?;
        Ok(())
    }

    /// Ends a question with `Done(answer)` or `Failed(why)`, and lets its work go on.
    pub fn end_question(&self, q: &Asked, who: Option<&str>, result: Value) -> Res<()> {
        let good = matches!(&result, Value::Variant(name, _) if name == "Done");
        let changed = self
            .tx
            .prepare_cached(
                "UPDATE karta_questions SET state = ?2, answer = ?3, who = ?4, ended = ?5
                 WHERE id = ?1 AND state = 'open'",
            )?
            .execute(params![
                q.id,
                if good { "answered" } else { "failed" },
                json(&result),
                who,
                self.now
            ])?;
        if changed == 0 {
            return Ok(());
        }
        let row: Option<(String, String, Option<String>)> = self
            .tx
            .prepare_cached("SELECT name, state, frame FROM karta_work WHERE id = ?1")?
            .query_row([q.work], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((name, state, Some(saved))) = row else {
            return Ok(());
        };
        if let Some((flow, step, n)) = &q.place {
            // The case finds it under its step, whatever the case looks like by then.
            self.keep(
                *flow,
                &Entry {
                    step: step.clone(),
                    kind: "ask".into(),
                    n: *n,
                    value: result,
                },
            )?;
            if state == "asking" {
                let mut frame = Frame::read(&saved)?;
                frame.look_again();
                self.tx
                    .prepare_cached(
                        "UPDATE karta_work SET state = 'woken', frame = ?2 WHERE id = ?1",
                    )?
                    .execute(params![q.work, json(&frame)])?;
            }
        } else if state == "asking" {
            self.resume(q.work, &saved, result, "woken")?;
        }
        self.settle(q.agent, &name)
    }

    pub(crate) fn save_parts(&self, id: i64, parts: &[(usize, Value)]) -> Res<()> {
        self.tx
            .prepare_cached("UPDATE karta_questions SET parts = ?2 WHERE id = ?1")?
            .execute(params![id, json(&parts)])?;
        Ok(())
    }

    /// Counts one more time that it is asked. Gives false if it may not be asked again.
    pub(crate) fn may_ask_again(&self, q: &Asked) -> Res<bool> {
        let Some(left) = q.tries else { return Ok(true) };
        if left > 1 {
            self.tx
                .prepare_cached("UPDATE karta_questions SET tries = ?2 WHERE id = ?1")?
                .execute([q.id, left - 1])?;
        }
        Ok(left > 1)
    }

    /// A question did not reach the person. If it has reached nobody, no answer can come.
    pub(super) fn lose_question(&self, action: i64, why: &str) -> Res<bool> {
        let id: Option<i64> = self
            .tx
            .prepare_cached("SELECT question FROM karta_asked WHERE action = ?1 AND NOT lost")?
            .query_row([action], |r| r.get(0))
            .optional()?;
        let Some(q) = id.map(|id| self.question(id)).transpose()?.flatten() else {
            return Ok(false);
        };
        self.tx
            .prepare_cached("UPDATE karta_asked SET lost = 1 WHERE action = ?1")?
            .execute([action])?;
        if self.people_of(q.id)?.is_empty() {
            let why = Value::text(format!("The question could not be sent: {why}"));
            self.end_question(&q, None, Value::variant("Failed", Some(why)))?;
        }
        Ok(true)
    }
}
