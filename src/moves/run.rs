//! Makes one move that the AI has chosen. What was open may have ended since it was offered, so
//! all is checked again here. Whoever calls this undoes everything if it fails.

use rusqlite::{OptionalExtension, params};
use serde_json::Value as Json;

use super::{Act, Message};
use crate::ai::Shape;
use crate::program::Plan;
use crate::store::{EngineError, Fault};
use crate::value::Value;
use crate::work::{Asked, Desk, TALK_TEXT};

/// A move that was accepted.
#[derive(Debug)]
pub struct Ran {
    /// What the AI is told if it is asked again.
    pub text: String,
    /// It changed nothing but what the AI can see, so it must be asked again.
    pub is_look: bool,
    /// The message has found its place, and the word for that.
    pub outcome: Option<&'static str>,
}

fn refuse<T>(why: impl Into<String>) -> Result<T, Fault> {
    Err(Fault::Error(why.into()))
}

fn number(input: &Json, name: &str) -> Result<i64, Fault> {
    let v = &input[name];
    let text = || v.as_str()?.trim().trim_start_matches('#').parse().ok();
    match v.as_i64().or_else(text) {
        Some(n) => Ok(n),
        None => refuse(format!("`{name}` must be a number from \"Open now\"")),
    }
}

impl Desk<'_> {
    /// Does one move, or says to the AI why it cannot be done.
    pub(crate) fn run_move(&self, m: &Message, act: &Act, input: &Json) -> Result<Ran, Fault> {
        match act {
            Act::Answer => self.answer_move(m, input),
            Act::Open => self.open_move(m, input),
            Act::Start(flow, path) => self.start_move(m, *flow, path),
            Act::Tool(_) => refuse("A tool does not run here"),
        }
    }

    fn answer_move(&self, m: &Message, input: &Json) -> Result<Ran, Fault> {
        let id = number(input, "question")?;
        let open = self.questions_for(m)?;
        let Some(q) = open.iter().find(|q| q.id == id) else {
            return refuse(match self.question(id)? {
                Some(_) => format!("Question {id} is not open for this person"),
                None => format!("There is no question {id}"),
            });
        };
        let outcome = Some("answer");
        if q.talk == TALK_TEXT {
            self.answered(m, q, &Value::text(m.text()))?;
            let text = format!("The case of question {id} got the message");
            return Ok(Ran {
                text,
                is_look: false,
                outcome,
            });
        }
        if super::is_bare(m.text(), &open) {
            return refuse(
                "The message fits more than one open question, and nothing in it tells which. \
                 Ask the person which one is meant",
            );
        }
        let value = &input["value"];
        if value.is_null()
            && let Some(words) = input["unclear"].as_str()
        {
            let text = match self.ask_anew(m, q, Some(words))? {
                true => format!("Question {id} was sent to the person again"),
                false => format!("Question {id} is closed: it was asked as often as it may be"),
            };
            return Ok(Ran {
                text,
                is_look: false,
                outcome,
            });
        }
        let v = match self.read_value(q, value) {
            Ok(v) => v,
            Err(why) => return refuse(format!("The value does not fit question {id}. {why}")),
        };
        if !self.may_answer(m, q, &v)? {
            return refuse(format!(
                "The value for question {id} is no record that this person can choose"
            ));
        }
        self.answered(m, q, &v)?;
        Ok(Ran {
            text: format!("Question {id} is answered"),
            is_look: false,
            outcome,
        })
    }

    /// The form of a question with many things is a list of those that the message answers.
    fn read_value(&self, q: &Asked, value: &Json) -> Result<Value, String> {
        let shape = match (&q.shape, q.items) {
            (Shape::List(of), Some(_)) => Shape::List(Box::new(Shape::Record(vec![
                ("number".into(), Shape::Int),
                ("answer".into(), (**of).clone()),
            ]))),
            (shape, _) => shape.clone(),
        };
        shape.read(value, "value", &self.zone()).or_else(|why| {
            // "yes" for true, or a number as a text.
            let plain = value.as_str().filter(|_| q.items.is_none());
            plain.and_then(|t| q.read_plain(t)).ok_or(why)
        })
    }

    fn open_move(&self, m: &Message, input: &Json) -> Result<Ran, Fault> {
        let id = number(input, "case")?;
        if !self.flows_for(m)?.iter().any(|f| f.id == id) {
            return refuse(format!("There is no open case {id} of this person"));
        }
        self.touch_flow(id)?;
        self.use_flow(id)?;
        Ok(Ran {
            text: format!("Case #{id} is the one in use now"),
            is_look: true,
            outcome: None,
        })
    }

    fn start_move(&self, m: &Message, flow: Option<i64>, path: &[String]) -> Result<Ran, Fault> {
        let Some(case) = path.last() else {
            return refuse("There is no such case");
        };
        // Two starts that are the same are one: nothing would tell the cases apart.
        if let Some(there) = self.started(m, flow, case)? {
            return Ok(Ran {
                text: format!("It is case #{there}, which this message has started already"),
                is_look: false,
                outcome: Some("case"),
            });
        }
        let is_open = match flow {
            Some(flow) => self.flows_for(m)?.iter().any(|f| f.id == flow),
            None => true,
        };
        let plans: Option<Vec<&Plan>> = path.iter().map(|name| m.plan(name)).collect();
        let Some(plans) = plans.filter(|_| is_open) else {
            return refuse("This case cannot start any more: the case around it is closed");
        };
        for (i, plan) in plans.iter().enumerate() {
            if !self.case_fits(m, plan, flow.filter(|_| i == 0))? {
                return refuse("This case is not open to this person now");
            }
        }
        let (id, is_shut) = self.begin_cases(m, flow, &plans)?;
        Ok(Ran {
            text: format!("Started as case #{id}"),
            is_look: is_shut,
            outcome: (!is_shut).then_some("case"),
        })
    }

    fn started(
        &self,
        m: &Message,
        outer: Option<i64>,
        case: &str,
    ) -> Result<Option<i64>, EngineError> {
        Ok(self
            .tx
            .prepare_cached(
                "SELECT id FROM karta_flows WHERE event = ?1 AND agent = ?2 AND name = ?3
                   AND (?4 IS NULL OR outer = ?4) ORDER BY id DESC LIMIT 1",
            )?
            .query_row(params![m.event, m.agent, case, outer], |r| r.get(0))
            .optional()?)
    }
}
