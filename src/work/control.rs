//! What a person who looks after the program can see of a flow and do with it.

use rusqlite::{Connection, OptionalExtension, params};

use super::{Asked, Desk, Entry, Flow, Res, Spare};
use crate::store::{Fault, json, unjson};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;

/// A change that somebody makes by hand.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// It takes no step until it is resumed. Answers still arrive and are saved.
    Pause,
    Resume,
    /// Runs a flow again that has failed. What people answered is not asked again.
    Retry,
    /// Takes back what it has done, and tells those who had a message from it.
    Cancel,
}

/// The flows, newest first. Only those that can still go on, or all.
pub fn flows(conn: &Connection, all: bool) -> Res<Vec<Flow>> {
    let sql = format!(
        "{} WHERE ?1 OR state IN {} ORDER BY id DESC",
        Flow::ALL,
        super::LIVE
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([all], Flow::read)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// What the steps of a flow have given so far, in order.
pub fn entries(conn: &Connection, flow: i64) -> Res<Vec<Entry>> {
    let mut stmt =
        conn.prepare("SELECT step, kind, n, value FROM karta_answers WHERE flow = ?1 ORDER BY id")?;
    let rows: Vec<(String, String, u32, String)> = stmt
        .query_map([flow], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    let entry = |(step, kind, n, value): (String, String, u32, String)| -> Res<Entry> {
        let value = unjson(&value)?;
        Ok(Entry {
            step,
            kind,
            n,
            value,
        })
    };
    rows.into_iter().map(entry).collect()
}

/// The questions that a flow waits for, and whom they were sent to.
pub fn waiting_for(conn: &Connection, flow: i64) -> Res<Vec<(Asked, Vec<String>)>> {
    super::asked::open_of(conn, flow)
}

impl Desk<'_> {
    /// Pauses, resumes or runs a flow again. The inner error says why that cannot be.
    pub fn change_flow(&self, id: i64, change: &Change) -> Res<Result<(), String>> {
        let Some(flow) = self.flow(id)? else {
            return Ok(Err(format!("There is no flow {id}")));
        };
        let state = flow.state.as_str();
        let new = match (change, state) {
            (Change::Pause, "open") => "paused",
            (Change::Resume, "paused") => "open",
            (Change::Retry, "failed" | "reverted") => {
                if !self.runs_again(&flow)? {
                    return Ok(Err(format!(
                        "Flow {id} still tells people that it failed. Try it again in a moment"
                    )));
                }
                "open"
            }
            (Change::Pause, _) => return Ok(Err(cannot(&flow, "paused", "open"))),
            (Change::Resume, _) => return Ok(Err(cannot(&flow, "resumed", "paused"))),
            (Change::Retry, _) => return Ok(Err(cannot(&flow, "run again", "failed or reverted"))),
            (Change::Cancel, _) => return Ok(Err("A cancel needs the engine".into())),
        };
        self.mark_flow(id, new, &flow.step, None)?;
        Ok(Ok(()))
    }

    fn runs_again(&self, flow: &Flow) -> Res<bool> {
        let changed = self
            .tx
            .prepare_cached(
                "UPDATE karta_work SET state = 'woken', cleanup = NULL
                 WHERE id = ?1 AND state = 'failed' AND frame IS NOT NULL",
            )?
            .execute([flow.work])?;
        let sql = "SELECT name FROM karta_work WHERE id = ?1";
        let name: String = (self.tx.prepare_cached(sql)?).query_row([flow.work], |r| r.get(0))?;
        self.settle(flow.agent, &name)?;
        Ok(changed > 0)
    }

    /// Cancels a flow, and gives it with a frame in which it can still tell people.
    pub fn cancel_flow(&self, id: i64) -> Res<Result<(Flow, Frame), String>> {
        let Some(flow) = self.flow(id)? else {
            return Ok(Err(format!("There is no flow {id}")));
        };
        if !matches!(flow.state.as_str(), "open" | "paused" | "gone") {
            return Ok(Err(cannot(&flow, "cancelled", "open, paused or gone")));
        }
        let (name, saved): (String, Option<String>) = self
            .tx
            .prepare_cached("SELECT name, frame FROM karta_work WHERE id = ?1")?
            .query_row([flow.work], |r| Ok((r.get(0)?, r.get(1)?)))?;
        for other in self.cancel_work(flow.work, Spare::default())? {
            self.settle(flow.agent, &other)?;
        }
        self.settle(flow.agent, &name)?;
        let mut frame = match saved {
            Some(f) => Frame::read(&f)?,
            None => Frame::default(),
        };
        frame.start_over();
        Ok(Ok((flow, frame)))
    }

    /// Answers a question in the place of the person, with words that need no AI.
    pub fn answer_question(&self, id: i64, text: &str) -> Res<Result<(), String>> {
        let open: Option<i64> = self
            .tx
            .prepare_cached("SELECT id FROM karta_questions WHERE id = ?1 AND state = 'open'")?
            .query_row([id], |r| r.get(0))
            .optional()?;
        let Some(q) = open.map(|id| self.question(id)).transpose()?.flatten() else {
            return Ok(Err(format!("There is no open question {id}")));
        };
        let Some(v) = q.read_by_hand(text, &self.zone()) else {
            return Ok(Err(format!(
                "This is not an answer to question {id}. It needs {}",
                q.form()
            )));
        };
        if let Err(why) = self.can_be_chosen(&q, &v)? {
            return Ok(Err(why));
        }
        self.end_question(&q, None, Value::variant("Done", Some(v)))?;
        Ok(Ok(()))
    }

    fn can_be_chosen(&self, q: &Asked, v: &Value) -> Res<Result<(), String>> {
        if q.shape.rows().is_empty() {
            return Ok(Ok(()));
        }
        let who = Who {
            agent: q.agent,
            kind: "",
            work: None,
            event: None,
            turn: 0,
        };
        let mut turn = Turn::new(self, self.newest, self.newest, Some(who));
        let mut why = format!(
            "The one who was asked in question {} can see no such record",
            q.id
        );
        for person in super::asked::people(self.tx, q.id)? {
            match turn.may_choose(v, &person, None) {
                Ok(false) => {}
                // Such as another database that cannot be reached from here.
                Err(Fault::Error(e)) => why = e,
                Ok(true) => return Ok(Ok(())),
                Err(Fault::Engine(e)) => return Err(e),
            }
        }
        Ok(Err(why))
    }
}

fn cannot(flow: &Flow, what: &str, needs: &str) -> String {
    format!(
        "Flow {} is {} and cannot be {what}. Only one that is {needs} can be",
        flow.id, flow.state
    )
}

/// Deletes the flows of a person that have ended, or those of an event.
pub fn forget(tx: &Connection, which: &str, with: impl rusqlite::Params + Copy) -> Res<()> {
    let flows = format!("(SELECT id FROM karta_flows WHERE {which})");
    for sql in [
        format!(
            "DELETE FROM karta_asked WHERE question IN
               (SELECT id FROM karta_questions WHERE flow IN {flows})"
        ),
        format!("DELETE FROM karta_questions WHERE flow IN {flows}"),
        format!("DELETE FROM karta_answers WHERE flow IN {flows}"),
        format!("DELETE FROM karta_flows WHERE {which}"),
    ] {
        tx.prepare_cached(&sql)?.execute(with)?;
    }
    Ok(())
}

/// The questions that this person was asked, once they have ended.
pub fn forget_asked(tx: &Connection, person: &str) -> Res<()> {
    let me = json(&Value::Person(person.into()));
    tx.execute(
        "DELETE FROM karta_answers WHERE kind = 'ask' AND EXISTS (
           SELECT 1 FROM karta_questions q JOIN karta_asked a ON a.question = q.id
           WHERE a.person = ?1 AND q.state <> 'open' AND q.flow = karta_answers.flow
             AND q.step = karta_answers.step AND q.n = karta_answers.n)
           AND flow NOT IN (SELECT id FROM karta_flows WHERE state IN ('open','paused','gone'))",
        [person],
    )?;
    tx.execute(
        "DELETE FROM karta_questions WHERE state <> 'open' AND (
           id IN (SELECT question FROM karta_asked WHERE person = ?1) OR instr(answer, ?2) > 0)
         AND (flow IS NULL OR flow NOT IN
           (SELECT id FROM karta_flows WHERE state IN ('open','paused','gone')))",
        params![person, me],
    )?;
    tx.execute(
        "DELETE FROM karta_asked WHERE question NOT IN (SELECT id FROM karta_questions)",
        [],
    )?;
    Ok(())
}
