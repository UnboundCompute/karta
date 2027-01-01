//! The loop in which the AI uses tools.
//!
//! Every step is saved before the next one begins. An answer that asks for tools becomes one
//! row for each call, and the calls run one after the other, in the order of the answer. Once
//! all have a result, the AI is asked again with everything that happened. So a crash at any
//! point repeats at most an AI call, never a tool that has finished.
//!
//! A tool runs as a small piece of work with a name of its own, which holds nobody up.
//! `begin_call` and `end_call` are the only places that know this. To run tools as calls of
//! functions instead, only these two have to change.

use rusqlite::{OptionalExtension, params};

use super::{Shape, give};
use crate::adapters::{Call, Calls, ModelResult, Round};
use crate::gate;
use crate::program::{AgentDef, Code, Program};
use crate::store::{EngineError, json, unjson};
use crate::value::Value;
use crate::work::Desk;

type Res<T> = Result<T, EngineError>;

/// The code of a tool, by its place behind the agent's work.
pub fn tool_code(agent: &AgentDef, place: usize) -> Option<&Code> {
    let place = place.checked_sub(agent.works.len())?;
    agent.tools.get(place).map(|t| &t.code)
}

struct Open {
    id: i64,
    state: String,
    tool: String,
    input: String,
}

/// The work that asked.
struct Parent {
    agent: i64,
    kind: String,
    program: String,
    event: Option<i64>,
    turn: i64,
    by_case: bool,
}

impl Desk<'_> {
    /// Takes one answer of the AI: gives it to the work, runs the tools it asks for, or asks
    /// again when its form is wrong. An answer for cancelled work is thrown away.
    pub fn take_answer(&self, newest: &Program, think: i64, result: &ModelResult) -> Res<()> {
        let (state, request, agent, kind): (String, String, i64, String) = self
            .tx
            .prepare_cached(
                "SELECT t.state, t.request, a.id, a.kind FROM thinks t
                 LEFT JOIN work w ON w.id = t.work
                 JOIN agents a ON a.id = COALESCE(t.agent, w.agent) WHERE t.id = ?1",
            )?
            .query_row([think], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
        if state != "asked" {
            return self.log(agent, "A late AI answer was thrown away");
        }
        let question = super::Question::read(&request)?;
        let failed = |why: String| Value::variant("Failed", Some(Value::Text(why)));
        let value = match result {
            ModelResult::Answer(text) => match question.answer.read_answer(text) {
                Ok(v) => Value::variant("Answer", Some(v)),
                Err(why) => {
                    let rounds = self.rounds(think)?;
                    let wrong = rounds.iter().filter(|r| matches!(r, Round::Wrong { .. }));
                    let tries = self.settings.limits(&kind).ai_tries as usize;
                    if wrong.count() + 1 < tries {
                        let answer = text.clone();
                        return self.add_round(think, &Round::Wrong { answer, why });
                    }
                    self.log(
                        agent,
                        &format!("The AI gave an answer of the wrong form: {why}"),
                    )?;
                    Value::variant("Invalid", None)
                }
            },
            ModelResult::Calls(calls) => {
                let rounds = self.rounds(think)?;
                let turns = rounds
                    .iter()
                    .filter(|r| matches!(r, Round::Calls(_)))
                    .count() as i64;
                match question.turns {
                    Some(most) if turns + 1 >= most => {
                        failed(format!("The AI was not done after {most} turns"))
                    }
                    _ => return self.take_calls(newest, think, calls),
                }
            }
            ModelResult::Refused => Value::variant("Refused", None),
            ModelResult::Cut => Value::variant("Cut", None),
            ModelResult::Invalid => Value::variant("Invalid", None),
            ModelResult::Failed(why) => failed(why.clone()),
        };
        self.end_think(think, value)
    }

    /// What happened in this AI call so far.
    pub fn rounds(&self, think: i64) -> Res<Vec<Round>> {
        rounds(self.tx, think)
    }

    fn add_round(&self, think: i64, round: &Round) -> Res<()> {
        self.tx
            .prepare_cached(
                "INSERT INTO karta_rounds (think, seq, round)
                 SELECT ?1, COALESCE(MAX(seq), 0) + 1, ?2 FROM karta_rounds WHERE think = ?1",
            )?
            .execute(params![think, json(round)])?;
        Ok(())
    }

    fn take_calls(&self, newest: &Program, think: i64, calls: &Calls) -> Res<()> {
        self.add_round(think, &Round::Calls(calls.clone()))?;
        for Call { id, name, input } in &calls.calls {
            self.tx
                .prepare_cached(
                    "INSERT INTO karta_calls (think, call, tool, input, state)
                     VALUES (?1, ?2, ?3, ?4, 'asked')",
                )?
                .execute(params![think, id, name, input.to_string()])?;
        }
        self.tx
            .prepare_cached("UPDATE thinks SET state = 'tools' WHERE id = ?1")?
            .execute([think])?;
        self.next_call(newest, think)
    }

    /// Starts the next tool. When none is left, the AI gets all results.
    fn next_call(&self, newest: &Program, think: i64) -> Res<()> {
        loop {
            let open: Option<Open> = self
                .tx
                .prepare_cached(
                    "SELECT id, state, tool, input FROM karta_calls
                     WHERE think = ?1 AND state IN ('asked','running') ORDER BY id LIMIT 1",
                )?
                .query_row([think], |r| {
                    Ok(Open {
                        id: r.get(0)?,
                        state: r.get(1)?,
                        tool: r.get(2)?,
                        input: r.get(3)?,
                    })
                })
                .optional()?;
            let Some(call) = open else {
                return self.give_results(think);
            };
            if call.state == "running" {
                return Ok(());
            }
            match self.begin_call(newest, think, &call)? {
                Ok(()) => return Ok(()),
                Err(why) => self.save_result(call.id, Err(why))?,
            }
        }
    }

    fn give_results(&self, think: i64) -> Res<()> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT call, result, state = 'failed' FROM karta_calls
             WHERE think = ?1 AND state IN ('done','failed') ORDER BY id",
        )?;
        let results = stmt
            .query_map([think], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        self.add_round(think, &Round::Results(results))?;
        self.tx
            .prepare_cached(
                "UPDATE karta_calls SET state = 'given', result = NULL
                 WHERE think = ?1 AND state IN ('done','failed')",
            )?
            .execute([think])?;
        self.tx
            .prepare_cached("UPDATE thinks SET state = 'asked' WHERE id = ?1")?
            .execute([think])?;
        Ok(())
    }

    fn save_result(&self, call: i64, result: Result<String, String>) -> Res<()> {
        let (state, text) = match result {
            Ok(text) => ("done", text),
            Err(why) => ("failed", why),
        };
        self.tx
            .prepare_cached("UPDATE karta_calls SET state = ?2, result = ?3 WHERE id = ?1")?
            .execute(params![call, state, text])?;
        Ok(())
    }

    /// Starts one tool, or says to the AI why it does not run.
    fn begin_call(&self, newest: &Program, think: i64, call: &Open) -> Res<Result<(), String>> {
        let parent = self
            .tx
            .prepare_cached(
                "SELECT w.agent, a.kind, w.program, w.event, w.turn, w.by_case
                 FROM thinks t JOIN work w ON w.id = t.work JOIN agents a ON a.id = w.agent
                 WHERE t.id = ?1",
            )?
            .query_row([think], |r| {
                Ok(Parent {
                    agent: r.get(0)?,
                    kind: r.get(1)?,
                    program: r.get(2)?,
                    event: r.get(3)?,
                    turn: r.get(4)?,
                    by_case: r.get(5)?,
                })
            })
            .optional()?;
        let Some(parent) = parent else {
            return Ok(Err("There are no tools here".into()));
        };
        let program = self.programs.get(self.tx, &parent.program)?;
        let found = program.agent(&parent.kind).and_then(|a| {
            let place = a.tools.iter().position(|t| t.name == call.tool)?;
            Some((&a.tools[place], a.works.len() + place))
        });
        let Some((tool, place)) = found else {
            return Ok(Err(format!("There is no tool called `{}`", call.tool)));
        };
        let given = match Shape::inputs(&tool.inputs).read(&unjson(&call.input)?, "input") {
            Ok(Value::Record(fields)) => fields,
            Ok(_) => Vec::new(),
            Err(why) => return Ok(Err(format!("The inputs are wrong. {why}"))),
        };
        let why = gate::check(
            self,
            newest,
            parent.agent,
            &parent.kind,
            &call.tool,
            &given,
            None,
        )?;
        if why.is_some() {
            let text = format!("The tool `{}` was blocked by the rules", call.tool);
            self.log(parent.agent, &text)?;
            return Ok(Err("The rules do not allow this call".into()));
        }
        let name = format!("tool {} #{}", call.tool, call.id);
        let inputs: Vec<Value> = given.into_iter().map(|(_, v)| v).collect();
        self.tx
            .prepare_cached(
                "INSERT INTO work (agent, name, base, is_on, place, policy, program, state, event,
                                   turn, by_case, inputs)
                 VALUES (?1, ?2, ?2, 0, ?3, 'Queue', ?4, 'queued', ?5, ?6, ?7, ?8)",
            )?
            .execute(params![
                parent.agent,
                name,
                place,
                parent.program,
                parent.event,
                parent.turn,
                parent.by_case,
                json(&inputs)
            ])?;
        let work = self.tx.last_insert_rowid();
        self.tx
            .prepare_cached("UPDATE karta_calls SET state = 'running', work = ?2 WHERE id = ?1")?
            .execute(params![call.id, work])?;
        self.settle(parent.agent, &name)?;
        Ok(Ok(()))
    }

    /// Takes the end of a piece of work. Gives false if it was no tool.
    pub fn end_call(
        &self,
        newest: &Program,
        work: i64,
        result: Result<Value, String>,
    ) -> Res<bool> {
        let found: Option<(i64, i64, String)> = self
            .tx
            .prepare_cached(
                "SELECT c.id, t.id, t.state FROM karta_calls c JOIN thinks t ON t.id = c.think
                 WHERE c.work = ?1 AND c.state = 'running'",
            )?
            .query_row([work], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((call, think, state)) = found else {
            return Ok(false);
        };
        self.save_result(call, result.map(|v| give(&v)))?;
        if state == "tools" {
            self.next_call(newest, think)?;
        }
        Ok(true)
    }

    /// The tools that run for this work right now.
    pub(crate) fn tools_of(&self, work: i64) -> Res<Vec<i64>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT c.work FROM karta_calls c JOIN thinks t ON t.id = c.think
             WHERE t.work = ?1 AND c.state = 'running'",
        )?;
        let all = stmt.query_map([work], |r| r.get(0))?;
        Ok(all.collect::<Result<_, _>>()?)
    }
}

pub(crate) fn rounds(conn: &rusqlite::Connection, think: i64) -> Res<Vec<Round>> {
    let mut stmt =
        conn.prepare_cached("SELECT round FROM karta_rounds WHERE think = ?1 ORDER BY seq")?;
    let all: Vec<String> = stmt
        .query_map([think], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    all.iter().map(|r| unjson(r)).collect()
}
