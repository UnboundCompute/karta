//! When a case takes a message, and how it begins.

use super::Message;
use crate::program::{FIRST_SLOT, Plan, Takes};
use crate::store::{EngineError, Fault, next_turn, unjson};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::{Desk, Given, Start};

type Res<T> = Result<T, EngineError>;

/// Is this a message that the case names word by word.
pub(crate) fn says(plan: &Plan, message: &Value) -> bool {
    let Takes::Exact(words) = &plan.when else {
        return plan.when == Takes::If;
    };
    let Some(Value::Text(text)) = message.field("text") else {
        return false;
    };
    let text = text.trim().to_lowercase();
    words.iter().any(|w| w.to_lowercase() == text)
}

pub(crate) fn holds(
    turn: &mut Turn,
    plan: &Plan,
    frame: impl FnOnce(usize) -> Res<Frame>,
) -> Result<bool, Fault> {
    match &plan.cond {
        Some(cond) => {
            let mut frame = frame(cond.slots.max(FIRST_SLOT + 1))?;
            turn.test(cond, &mut frame)
        }
        None => Ok(true),
    }
}

impl Desk<'_> {
    /// The frame in which code of an agent looks at an event.
    pub(crate) fn event_frame(&self, agent: i64, slots: usize, event: &Value) -> Res<Frame> {
        let (key, start): (String, String) = self
            .tx
            .prepare_cached("SELECT key, start FROM karta_agents WHERE id = ?1")?
            .query_row([agent], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut frame = Frame::new(slots, unjson(&key)?, unjson(&start)?);
        frame.set(FIRST_SLOT, event.clone());
        Ok(frame)
    }

    /// Does all hold that a case needs besides the words of the message. An `if` that fails is
    /// reported, and its case is no choice.
    pub(crate) fn case_fits(&self, m: &Message, plan: &Plan, outer: Option<i64>) -> Res<bool> {
        for step in &plan.needs {
            let Some(outer) = outer else { return Ok(false) };
            if self.kept(outer, step, "value", 0)?.is_none() {
                let text = format!(
                    "The case `{}` was not looked at for a message, because the step `{step}` \
                     has no value yet in the open case {outer}",
                    plan.name
                );
                // Every message asks for this, and one report of it is enough.
                let told: bool = self
                    .tx
                    .prepare_cached("SELECT EXISTS (SELECT 1 FROM karta_reports WHERE text = ?1)")?
                    .query_row([&text], |r| r.get(0))?;
                if !told {
                    self.report(m.agent, &text)?;
                }
                return Ok(false);
            }
        }
        if plan.cond.is_none() {
            return Ok(true);
        }
        let who = Who {
            agent: m.agent,
            kind: &m.kind,
            work: None,
            event: Some(m.event),
            turn: next_turn(self.tx)?,
        };
        let mut turn = Turn::new(self, &m.program, self.newest, Some(who));
        let held = holds(&mut turn, plan, |slots| {
            let mut frame = self.event_frame(m.agent, slots, &m.payload)?;
            frame.outer = outer;
            Ok(frame)
        });
        match held {
            Ok(holds) => Ok(holds),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => {
                let text = format!(
                    "The `for` or `if` of the case `{}` failed: {why}{}",
                    plan.name,
                    self.place()
                );
                self.report(m.agent, &text)?;
                Ok(false)
            }
        }
    }

    /// Begins a case inside one of these open ones that takes the message without an AI, if
    /// there is one. Says if that is only a door, as `begin_cases` does.
    pub(crate) fn inner_by_code(
        &self,
        m: &Message,
        flows: &[(i64, String)],
    ) -> Result<Option<bool>, Fault> {
        let passed = self.passed_inside(m.event)?;
        for (flow, name) in flows {
            for plan in m.plans().filter(|p| p.within.as_ref() == Some(name)) {
                let by_code = matches!(plan.when, Takes::Exact(_) | Takes::If)
                    && !passed.iter().any(|(f, n)| f == flow && *n == plan.name);
                if by_code && says(plan, &m.payload) && self.case_fits(m, plan, Some(*flow))? {
                    return Ok(Some(
                        self.begin_cases(m, Some(*flow), (&[plan], &Vec::new()))?.1,
                    ));
                }
            }
        }
        Ok(None)
    }

    /// Begins cases for the message, each inside the one before it. Gives the last one, and
    /// says if it is only a door to the cases in it and none of those took the message. The
    /// details are those of the last one.
    pub(crate) fn begin_cases(
        &self,
        m: &Message,
        outer: Option<i64>,
        (plans, details): (&[&Plan], &Given),
    ) -> Result<(i64, bool), Fault> {
        if let Some(outer) = outer {
            self.touch_flow(outer)?;
        }
        let mut last = outer;
        let none = Given::new();
        for (i, plan) in plans.iter().enumerate() {
            let turn = next_turn(self.tx)?;
            let within = last.map(|o| (o, m.person.as_str()));
            let start = Start {
                agent: m.agent,
                plan,
                event: m.event,
                turn,
                program: &m.program,
                hash: &m.hash,
                outer: within,
            };
            let is_last = i + 1 == plans.len();
            let given = if is_last { details } else { &none };
            last = Some(self.start_case(start, given)?.map_err(Fault::Error)?);
        }
        let (Some(flow), Some(plan)) = (last, plans.last()) else {
            return Err(Fault::Error("There is no case to begin".into()));
        };
        let is_shut = match plan.only_cases {
            true => self
                .inner_by_code(m, &[(flow, plan.name.clone())])?
                .unwrap_or(true),
            false => false,
        };
        Ok((flow, is_shut))
    }
}
