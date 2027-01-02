//! The moves among the calls of the AI, and the end of a round.
//!
//! A text that came with moves is held while they are made. If all were accepted it is the
//! answer, and the AI is not asked again. If one was not, or if a tool gave something, the
//! text is dropped and the AI hears what really happened.

use rusqlite::{Connection, OptionalExtension, params};

use super::{NOTHING, Question};
use crate::adapters::Round;
use crate::moves::{Act, Message, Ran, Seen};
use crate::program::Program;
use crate::records::private::Pairs;
use crate::store::{EngineError, json, unjson};
use crate::turn::Who;
use crate::value::Value;
use crate::work::Desk;

type Res<T> = Result<T, EngineError>;

/// A move that the AI has chosen and that is still to be made.
pub(crate) struct Chosen {
    pub(crate) id: i64,
    pub(crate) think: i64,
    pub(crate) agent: i64,
    /// The work that waits for the AI, if there is one.
    pub(crate) work: Option<i64>,
}

/// The same with all that it takes to make it.
pub(crate) struct Ready {
    pub(crate) message: Message,
    pub(crate) act: Act,
    pub(crate) input: serde_json::Value,
    pub(crate) seen: Seen,
}

struct Done {
    call: String,
    result: String,
    failed: bool,
    is_move: bool,
    is_quiet: bool,
}

/// The oldest move that is still to be made.
pub(crate) fn next_move(conn: &Connection, resting: Option<String>) -> Res<Option<Chosen>> {
    Ok(conn
        .prepare_cached(
            "SELECT c.id, t.id, t.agent, t.work FROM karta_calls c
             JOIN karta_thinks t ON t.id = c.think
             WHERE c.state = 'asked' AND c.is_move AND t.state = 'tools'
               AND (?1 IS NULL OR t.agent NOT IN (SELECT value FROM json_each(?1)))
             ORDER BY c.id LIMIT 1",
        )?
        .query_row([resting], |r| {
            let work: i64 = r.get(3)?;
            Ok(Chosen {
                id: r.get(0)?,
                think: r.get(1)?,
                agent: r.get(2)?,
                work: (work != 0).then_some(work),
            })
        })
        .optional()?)
}

impl Desk<'_> {
    /// Reads a saved move. `None` if its message or its offer is gone.
    pub(crate) fn ready_move(&self, c: &Chosen) -> Res<Option<Ready>> {
        let (request, event, tool, input): (String, Option<i64>, String, String) = self
            .tx
            .prepare_cached(
                "SELECT t.request, t.event, c.tool, c.input FROM karta_calls c
                 JOIN karta_thinks t ON t.id = c.think WHERE c.id = ?1",
            )?
            .query_row([c.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        let question = Question::read(&request)?;
        let act = question.act(&tool).cloned();
        let message = event.map(|e| self.message(e, c.agent)).transpose()?;
        let (Some(act), Some(message)) = (act, message.flatten()) else {
            return Ok(None);
        };
        let mut input = unjson(&input)?;
        let keeper = c.work.unwrap_or(-message.event);
        Pairs::of(self.tx, keeper)?.restore_json(&mut input);
        let seen = Seen::of(&question, &self.rounds(c.think)?);
        Ok(Some(Ready {
            message,
            act,
            input,
            seen,
        }))
    }

    /// Saves what became of a move, and goes on with the next call.
    pub(crate) fn end_move(
        &self,
        newest: &Program,
        c: &Chosen,
        result: Result<Ran, String>,
    ) -> Res<()> {
        let result = match result {
            Ok(ran) => {
                self.tx
                    .prepare_cached("UPDATE karta_calls SET is_quiet = ?2 WHERE id = ?1")?
                    .execute(params![c.id, !ran.is_look])?;
                Ok(ran.text)
            }
            Err(why) => {
                self.log(c.agent, &format!("A move of the AI was refused: {why}"))?;
                Err(why)
            }
        };
        self.save_result(c.id, result)?;
        self.next_call(newest, c.think)
    }

    /// All calls of an answer have a result.
    pub(super) fn end_round(&self, newest: &Program, think: i64) -> Res<()> {
        type Row = (String, Option<i64>, i64, Option<i64>, i64);
        let (request, work, agent, event, refused): Row = self
            .tx
            .prepare_cached(
                "SELECT t.request, w.id, COALESCE(t.agent, w.agent), t.event, t.refused
                 FROM karta_thinks t LEFT JOIN karta_work w ON w.id = t.work WHERE t.id = ?1",
            )?
            .query_row([think], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
        let mut question = Question::read(&request)?;
        let mut done = self.results(think)?;
        let was_refused = done.iter().any(|d| d.is_move && d.failed);
        // To look at one case after the other leads nowhere either, nor does a tool that is not
        // there.
        let leads_nowhere = |d: &Done| d.failed || (d.is_move && !d.is_quiet);
        let is_stuck =
            was_refused || (!question.moves.is_empty() && done.iter().all(leads_nowhere));
        let refused = if is_stuck { refused + 1 } else { 0 };
        let message = match (question.moves.is_empty(), event) {
            (false, Some(event)) => self.message(event, agent)?,
            _ => None,
        };
        let is_over = message.is_some() && done.iter().all(|d| d.is_quiet);
        let keeper = work.unwrap_or_else(|| -event.unwrap_or(0));
        if let Some(m) = message.filter(|_| !is_over) {
            question.moves = self.offer(&m, work.is_some())?;
            let now = self.open_now(&m, keeper)?;
            if let Some(last) = done.last_mut() {
                last.result.push_str(&format!("\n\n{now}"));
            }
        }
        let pairs = Pairs::of(self.tx, keeper)?;
        let results = done.into_iter();
        let results = results.map(|d| (d.call, pairs.hide(&d.result), d.failed));
        self.add_round(think, &Round::Results(results.collect()))?;
        self.tx
            .prepare_cached(
                "UPDATE karta_calls SET state = 'given', result = NULL
                 WHERE think = ?1 AND state IN ('done','failed')",
            )?
            .execute([think])?;
        if is_over {
            let kind = self.kind_of(agent)?;
            let who = Who {
                agent,
                kind: &kind,
                work,
                event,
                turn: 0,
            };
            let text = self.held_text(think)?;
            let value = match text.trim().is_empty() {
                true => Value::variant(NOTHING, None),
                false => match self.read_answer(newest, &question, &who, &text)? {
                    Ok(v) => Value::variant("Answer", Some(v)),
                    Err(_) => Value::variant("Invalid", None),
                },
            };
            return self.end_think(think, value);
        }
        let most = self.settings.limits(&self.kind_of(agent)?).ai_tries;
        if refused >= i64::from(most) {
            let why = format!(
                "The AI got nowhere {refused} times in a row, with moves that were refused or changed nothing"
            );
            // Nobody else can tell if no work waits.
            if work.is_none() {
                self.report(agent, &why)?;
            }
            return self.end_think(think, Value::variant("Failed", Some(Value::Text(why))));
        }
        self.tx
            .prepare_cached(
                "UPDATE karta_thinks SET state = 'asked', refused = ?2, request = ?3 WHERE id = ?1",
            )?
            .execute(params![think, refused, json(&question)])?;
        Ok(())
    }

    fn results(&self, think: i64) -> Res<Vec<Done>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT call, result, state = 'failed', is_move, is_quiet FROM karta_calls
             WHERE think = ?1 AND state IN ('done','failed') ORDER BY id",
        )?;
        let all = stmt.query_map([think], |r| {
            Ok(Done {
                call: r.get(0)?,
                result: r.get(1)?,
                failed: r.get(2)?,
                is_move: r.get(3)?,
                is_quiet: r.get(4)?,
            })
        })?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// The text that the AI wrote with its last calls.
    fn held_text(&self, think: i64) -> Res<String> {
        let rounds = self.rounds(think)?;
        let last = rounds.into_iter().rev().find_map(|r| match r {
            Round::Calls(calls) => Some(calls.text),
            _ => None,
        });
        Ok(last.unwrap_or_default())
    }

    /// Without the AI, code can still read a plain answer to an open question. The message
    /// goes back to where that is done, if nothing was done with it yet.
    pub(super) fn can_read_plainly(&self, think: i64, q: &Question, who: &Who) -> Res<bool> {
        let (Some(event), Some(_), false) = (who.event, who.work, q.moves.is_empty()) else {
            return Ok(false);
        };
        let Some(m) = self.message(event, who.agent)? else {
            return Ok(false);
        };
        if m.is_told || !self.rounds(think)?.is_empty() || !self.is_asked(&m.person)? {
            return Ok(false);
        }
        self.tx
            .prepare_cached(
                "UPDATE karta_events SET stage = 'cases', step = ?2, outcome = NULL WHERE seq = ?1",
            )?
            .execute(params![event, u16::MAX])?;
        self.log(
            who.agent,
            "An AI call failed, so the message is read without one",
        )?;
        Ok(true)
    }

    fn is_asked(&self, person: &str) -> Res<bool> {
        Ok(self.open_questions(person)?.iter().any(|q| q.talk == 0))
    }
}
