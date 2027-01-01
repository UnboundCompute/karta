//! The loop in which the AI uses tools.
//!
//! Every step is saved before the next one begins. An answer that asks for tools becomes one
//! row for each call, and the calls run one after the other, in the order of the answer. Once
//! all have a result, the AI is asked again with everything that happened. So a crash at any
//! point repeats at most an AI call, never a tool that has finished.
//!
//! A tool is a function that runs on top of the work that waits for the answer. So it can
//! pause like any other code, and ends with the work if that is cancelled.

use rusqlite::{OptionalExtension, params};

use super::served::offered;
use super::{Shape, give};
use crate::adapters::{Call, Calls, ModelResult, Round};
use crate::gate;
use crate::program::{Program, SERVED};
use crate::records::private::Pairs;
use crate::store::{EngineError, Fault, json, unjson};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::Desk;

type Res<T> = Result<T, EngineError>;

struct Open {
    id: i64,
    state: String,
    tool: String,
    input: String,
}

/// The work that asked.
struct Waiting {
    work: i64,
    agent: i64,
    kind: String,
    program: String,
    event: Option<i64>,
    frame: String,
    question: String,
}

impl Desk<'_> {
    /// Takes one answer of the AI: gives it to the work, runs the tools it asks for, or asks
    /// again when its form is wrong. An answer for cancelled work is thrown away.
    pub fn take_answer(&self, newest: &Program, think: i64, result: &ModelResult) -> Res<()> {
        let (state, request, work, event, agent, kind) = self
            .tx
            .prepare_cached(
                "SELECT t.state, t.request, w.id, COALESCE(w.event, t.event), a.id, a.kind FROM karta_thinks t
                 LEFT JOIN karta_work w ON w.id = t.work
                 JOIN karta_agents a ON a.id = COALESCE(t.agent, w.agent) WHERE t.id = ?1",
            )?
            .query_row([think], |r| {
                let (state, request): (String, String) = (r.get(0)?, r.get(1)?);
                let (work, event): (Option<i64>, Option<i64>) = (r.get(2)?, r.get(3)?);
                let (agent, kind): (i64, String) = (r.get(4)?, r.get(5)?);
                Ok((state, request, work, event, agent, kind))
            })?;
        if state != "asked" {
            return self.log(agent, "A late AI answer was thrown away");
        }
        let question = super::Question::read(&request)?;
        let who = Who {
            agent,
            kind: &kind,
            work,
            event,
            turn: 0,
        };
        let failed = |why: String| Value::variant("Failed", Some(Value::Text(why)));
        let value = match result {
            ModelResult::Answer(text) => match self.read_answer(newest, &question, &who, text)? {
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

    /// The answer as a value, or what is wrong with it.
    fn read_answer(
        &self,
        newest: &Program,
        question: &super::Question,
        who: &Who,
        text: &str,
    ) -> Res<Result<Value, String>> {
        let pairs = self.pairs(who)?;
        let v = match question.answer.read_answer(text, &pairs) {
            Ok(v) => v,
            Err(why) => return Ok(Err(why)),
        };
        match Turn::new(self, newest, newest, Some(*who)).check_refs(&v) {
            Ok(()) => Ok(Ok(v)),
            Err(Fault::Error(why)) => Ok(Err(why)),
            Err(Fault::Engine(e)) => Err(e),
        }
    }

    /// The private values of this work, or of the cases of this event.
    fn pairs(&self, who: &Who) -> Res<Pairs> {
        Ok(match who.work.or(who.event.map(|e| -e)) {
            Some(keeper) => Pairs::of(self.tx, keeper)?,
            None => Pairs::default(),
        })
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
            .prepare_cached("UPDATE karta_thinks SET state = 'tools' WHERE id = ?1")?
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
        let work: i64 = self
            .tx
            .prepare_cached("SELECT work FROM karta_thinks WHERE id = ?1")?
            .query_row([think], |r| r.get(0))?;
        let pairs = Pairs::of(self.tx, work)?;
        let results = stmt
            .query_map([think], |r| {
                let result: String = r.get(1)?;
                Ok((r.get(0)?, pairs.hide(&result), r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        self.add_round(think, &Round::Results(results))?;
        self.tx
            .prepare_cached(
                "UPDATE karta_calls SET state = 'given', result = NULL
                 WHERE think = ?1 AND state IN ('done','failed')",
            )?
            .execute([think])?;
        self.tx
            .prepare_cached("UPDATE karta_thinks SET state = 'asked' WHERE id = ?1")?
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
        let row: Option<Waiting> = self
            .tx
            .prepare_cached(
                "SELECT w.id, w.agent, a.kind, w.program, w.event, w.frame, t.request
                 FROM karta_thinks t JOIN karta_work w ON w.id = t.work JOIN karta_agents a ON a.id = w.agent
                 WHERE t.id = ?1 AND w.frame IS NOT NULL",
            )?
            .query_row([think], |r| {
                Ok(Waiting {
                    work: r.get(0)?,
                    agent: r.get(1)?,
                    kind: r.get(2)?,
                    program: r.get(3)?,
                    event: r.get(4)?,
                    frame: r.get(5)?,
                    question: r.get(6)?,
                })
            })
            .optional()?;
        let Some(w) = row else {
            return Ok(Err("There are no tools here".into()));
        };
        let program = self.programs.get(self.tx, &w.program)?;
        let who = Who {
            agent: w.agent,
            kind: &w.kind,
            work: Some(w.work),
            event: w.event,
            turn: 0,
        };
        let mut input = unjson(&call.input)?;
        self.pairs(&who)?.restore_json(&mut input);
        let (func, inputs) = if call.tool.contains('.') {
            let q = super::Question::read(&w.question)?;
            let served = program.fns.iter().position(|f| f.name == SERVED);
            match served.filter(|_| offered(&q.served, &q.hidden, &call.tool)) {
                // The action that it becomes meets the rules itself.
                Some(f) => (f, vec![Value::text(&call.tool), Value::Json(input)]),
                None => return Ok(Err(no_tool(&call.tool))),
            }
        } else {
            match self.own_call(&program, newest, &who, call, &input)? {
                Ok(own) => own,
                Err(why) => return Ok(Err(why)),
            }
        };
        let mut frame = Frame::read(&w.frame)?;
        let mut turn = Turn::new(self, &program, newest, Some(who));
        match turn.call_guarded(&mut frame, func, inputs) {
            Ok(()) => {}
            Err(Fault::Engine(e)) => return Err(e),
            Err(Fault::Error(why)) => return Ok(Err(why)),
        }
        self.tx
            .prepare_cached("UPDATE karta_calls SET state = 'running' WHERE id = ?1")?
            .execute([call.id])?;
        self.tx
            .prepare_cached(
                "UPDATE karta_work SET state = 'ready', think = NULL, frame = ?2 WHERE id = ?1",
            )?
            .execute(params![w.work, json(&frame)])?;
        Ok(Ok(()))
    }

    /// The function of a tool that the program has, and its inputs, or why it may not run.
    fn own_call(
        &self,
        program: &Program,
        newest: &Program,
        who: &Who,
        call: &Open,
        input: &serde_json::Value,
    ) -> Res<Result<(usize, Vec<Value>), String>> {
        let tools = program.agent(who.kind).map_or(&[][..], |a| &a.tools);
        let Some(tool) = tools.iter().find(|t| t.name == call.tool) else {
            return Ok(Err(no_tool(&call.tool)));
        };
        let given = Shape::inputs(&tool.inputs, &program.data).read(input, "input");
        if let Ok(v) = &given {
            match Turn::new(self, program, newest, Some(*who)).check_refs(v) {
                Ok(()) => {}
                Err(Fault::Error(why)) => return Ok(Err(why)),
                Err(Fault::Engine(e)) => return Err(e),
            }
        }
        let given = match given {
            Ok(Value::Record(fields)) => fields,
            Ok(_) => Vec::new(),
            Err(why) => return Ok(Err(format!("The inputs are wrong. {why}"))),
        };
        if gate::check(self, newest, who.agent, who.kind, &call.tool, &given, None)?.is_some() {
            let text = format!("The tool `{}` was blocked by the rules", call.tool);
            self.log(who.agent, &text)?;
            return Ok(Err("The rules do not allow this call".into()));
        }
        let inputs = given.into_iter().map(|(_, v)| v).collect();
        Ok(Ok((tool.func, inputs)))
    }

    /// Takes what a tool gave. The work waits for the AI again.
    pub fn end_call(&self, newest: &Program, work: i64, result: Value) -> Res<()> {
        // A tool can ask the AI itself, so the newest call is the one that has ended.
        let (call, think, agent, tool): (i64, i64, i64, String) = self
            .tx
            .prepare_cached(
                "SELECT c.id, c.think, w.agent, c.tool FROM karta_calls c
                 JOIN karta_thinks t ON t.id = c.think JOIN karta_work w ON w.id = t.work
                 WHERE t.work = ?1 AND c.state = 'running' ORDER BY c.id DESC LIMIT 1",
            )?
            .query_row([work], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        let result = match result {
            Value::Variant(name, Some(why)) if name == "Failed" => {
                self.log(agent, &format!("The tool `{tool}` failed: {}", why.show()))?;
                Err(why.show())
            }
            Value::Variant(_, Some(v)) => Ok(give(&v)),
            _ => Ok(String::new()),
        };
        self.save_result(call, result)?;
        self.tx
            .prepare_cached("UPDATE karta_work SET think = ?2 WHERE id = ?1")?
            .execute([work, think])?;
        self.next_call(newest, think)
    }
}

fn no_tool(name: &str) -> String {
    format!("There is no tool called `{name}`")
}

pub(crate) fn rounds(conn: &rusqlite::Connection, think: i64) -> Res<Vec<Round>> {
    let mut stmt =
        conn.prepare_cached("SELECT round FROM karta_rounds WHERE think = ?1 ORDER BY seq")?;
    let all: Vec<String> = stmt
        .query_map([think], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    all.iter().map(|r| unjson(r)).collect()
}
