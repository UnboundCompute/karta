//! How a tool starts that the AI asked for.

use super::Shape;
use super::calls::{Open, Waiting};
use super::served::offered;
use crate::gate;
use crate::moves::Act;
use crate::program::{Program, SERVED};
use crate::store::{EngineError, Fault, json, unjson};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::Desk;
use rusqlite::{OptionalExtension, params};

type Res<T> = Result<T, EngineError>;

impl Desk<'_> {
    /// Starts one tool, or says to the AI why it does not run.
    pub(super) fn begin_call(
        &self,
        newest: &Program,
        think: i64,
        call: &Open,
    ) -> Res<Result<(), String>> {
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
        let question = super::Question::read(&w.question)?;
        let (func, inputs) = if call.tool.contains('.') {
            let q = &question;
            let served = program.fns.iter().position(|f| f.name == SERVED);
            match served.filter(|_| offered(&q.served, &q.hidden, &call.tool)) {
                // The action that it becomes meets the rules itself.
                Some(f) => (f, vec![Value::text(&call.tool), Value::Json(input)]),
                None => return Ok(Err(no_tool(&call.tool))),
            }
        } else {
            let flow = match question.act(&call.tool) {
                Some(Act::Tool(flow)) => Some(*flow),
                _ => Frame::read(&w.frame)?.flow_id(),
            };
            let own = match self.own_call((&program, newest), &who, call, &input, flow)? {
                Ok(own) => own,
                Err(why) => return Ok(Err(why)),
            };
            // A tool of a case is not there at all times.
            match question.act(&call.tool) {
                Some(Act::Tool(flow)) => {
                    if !self.still_open(&program, w.kind.as_str(), (*flow, &call.tool))? {
                        return Ok(Err(format!(
                            "`{}` cannot be used any more: case #{flow} has ended or gone on",
                            call.tool
                        )));
                    }
                    self.touch_flow(*flow)?;
                    self.use_flow(*flow)?;
                }
                _ if question.tools.iter().any(|t| t.name == call.tool) => {}
                _ => return Ok(Err(no_tool(&call.tool))),
            }
            own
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
    pub(super) fn own_call(
        &self,
        (program, newest): (&Program, &Program),
        who: &Who,
        call: &Open,
        input: &serde_json::Value,
        flow: Option<i64>,
    ) -> Res<Result<(usize, Vec<Value>), String>> {
        let tools = program.agent(who.kind).map_or(&[][..], |a| &a.tools);
        let of_case = match flow {
            Some(flow) => self.case_tool(program, who.kind, (flow, &call.tool))?,
            None => None,
        };
        let own = tools.iter().find(|t| t.name == call.tool);
        let Some(tool) = of_case.map(|(tool, _)| tool).or(own) else {
            return Ok(Err(no_tool(&call.tool)));
        };
        let seen = match of_case {
            Some((tool, flow)) => match self.seen_by(tool, flow, program)? {
                Ok(seen) => seen,
                Err(why) => return Ok(Err(why)),
            },
            None => Vec::new(),
        };
        let given = Shape::of_inputs(&tool.inputs, program).read(input, "input", &self.zone());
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
        let inputs = given.into_iter().map(|(_, v)| v).chain(seen).collect();
        Ok(Ok((tool.func, inputs)))
    }
}

fn no_tool(name: &str) -> String {
    format!("There is no tool called `{name}`")
}
