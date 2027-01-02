//! The moves that are open to one person now. Code finds all that is possible, so the AI can
//! choose nothing else.

use std::sync::Arc;

use rusqlite::OptionalExtension;

use super::{Act, Move, Offered, Place, Run, all};
use crate::program::{Plan, Program};
use crate::store::{EngineError, unjson};
use crate::value::Value;
use crate::work::{Asked, Desk, Flow, TALK_TEXT};

type Res<T> = Result<T, EngineError>;

/// A message, and the agent that looks at it.
pub struct Message {
    pub event: i64,
    pub agent: i64,
    pub kind: String,
    pub person: String,
    pub payload: Value,
    /// Another agent said it, for the one it works for.
    pub is_told: bool,
    /// The program that the message found its agent with. All its cases come from that one.
    pub program: Arc<Program>,
    pub hash: String,
    /// It has found this agent, whose cases look at it. Otherwise it can only be an answer.
    pub is_own: bool,
}

impl Message {
    pub(crate) fn plans(&self) -> impl Iterator<Item = &Plan> {
        let cases = self.program.agent(&self.kind).map_or(&[][..], |a| &a.cases);
        cases.iter().filter_map(|c| c.plan.as_ref())
    }

    pub(crate) fn plan(&self, name: &str) -> Option<&Plan> {
        self.plans().find(|p| p.name == name)
    }

    pub(super) fn text(&self) -> &str {
        match self.payload.field("text") {
            Some(Value::Text(text)) => text,
            _ => "",
        }
    }
}

/// What one answer of the AI may hold.
#[derive(Clone, Copy, PartialEq)]
enum May {
    All,
    /// The message quotes a question, so it is about that and begins nothing.
    Answer,
    /// It quotes a question that is closed, so it must not answer another one.
    NotAnswer,
}

impl Desk<'_> {
    /// The message of an event as this agent sees it.
    pub(crate) fn message(&self, event: i64, agent: i64) -> Res<Option<Message>> {
        type Row = (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<i64>,
            bool,
        );
        let row: Option<Row> = self
            .tx
            .prepare_cached(
                "SELECT sender, payload, target, program, agent, kind = 'Message' FROM karta_events
                 WHERE seq = ?1",
            )?
            .query_row([event], |r| {
                let (person, payload, target) = (r.get(0)?, r.get(1)?, r.get(2)?);
                Ok((person, payload, target, r.get(3)?, r.get(4)?, r.get(5)?))
            })
            .optional()?;
        let Some((person, payload, target, hash, own, is_message)) = row else {
            return Ok(None);
        };
        let kind = self
            .tx
            .prepare_cached("SELECT kind FROM karta_agents WHERE id = ?1")?
            .query_row([agent], |r| r.get(0))?;
        let program = match &hash {
            Some(hash) => self.programs.get(self.tx, hash)?,
            None => Arc::new(self.newest.clone()),
        };
        Ok(Some(Message {
            event,
            agent,
            kind,
            person,
            payload: unjson(&payload)?,
            is_told: target.is_some(),
            program,
            is_own: is_message && own == Some(agent) && hash.is_some(),
            hash: hash.unwrap_or_default(),
        }))
    }

    /// The open cases that count for a message. Another agent goes on with none of the person
    /// it works for.
    pub(super) fn flows_for(&self, m: &Message) -> Res<Vec<Flow>> {
        match m.is_told || !m.is_own {
            true => Ok(Vec::new()),
            false => self.open_flows(m.agent, &m.person),
        }
    }

    /// The questions that the message may answer, the newest first. What another agent says is
    /// never the answer of the person it works for, and a quoted question is the only one.
    pub(crate) fn questions_for(&self, m: &Message) -> Res<Vec<Asked>> {
        if m.is_told {
            return Ok(Vec::new());
        }
        let mut open = self.open_questions(&m.person)?;
        open.retain(|q| q.talk == 0 || q.talk == TALK_TEXT && q.agent == m.agent);
        if let Some(id) = self.quoted(&m.payload, &m.person, &open)?.map(|q| q.id) {
            open.retain(|q| q.id == id);
        }
        Ok(open)
    }

    /// The moves for this message, in an order that stays the same: what is always there, then
    /// new cases, then what belongs to the case in use.
    pub(crate) fn offer(&self, m: &Message) -> Res<Vec<Offered>> {
        let flows = self.flows_for(m)?;
        let may = self.may(m)?;
        let asks = !self.questions_for(m)?.is_empty();
        let has_cases = m.is_own && m.plans().next().is_some();
        let mut offered = Vec::new();
        for one in all(&m.program, &m.kind) {
            let act = match &one.run {
                // These two stand there also when nothing is open, so that the start of a
                // request stays the same.
                Run::Answer if may != May::NotAnswer && !m.is_told && (asks || has_cases) => {
                    Some(Act::Answer)
                }
                Run::Open if may != May::Answer && !m.is_told && has_cases => Some(Act::Open),
                Run::Start(case) if may != May::Answer && m.is_own => {
                    self.way_to(m, case, &flows)?
                }
                Run::Tool(_) if may != May::Answer => is_here(&one, &flows).map(Act::Tool),
                _ => None,
            };
            let info = |act| Offered {
                info: one.info(&m.program.data),
                act,
            };
            offered.extend(act.map(info));
        }
        offered.sort_by_key(|o| o.act.is_late());
        Ok(offered)
    }

    fn may(&self, m: &Message) -> Res<May> {
        if self.quotes_ended(&m.payload, &m.person)? {
            return Ok(May::NotAnswer);
        }
        let open = self.questions_for(m)?;
        let quoted = self.quoted(&m.payload, &m.person, &open)?;
        Ok(if quoted.is_some() {
            May::Answer
        } else {
            May::All
        })
    }

    /// How the case of this name can start now, if it can. A case inside another one
    /// starts inside the case in use, or inside a case that holds nothing but others, which
    /// then starts with it or is open already.
    pub(super) fn way_to(&self, m: &Message, case: &str, flows: &[Flow]) -> Res<Option<Act>> {
        let mut path: Vec<&Plan> = Vec::new();
        let mut next = Some(case);
        let mut base = None;
        while let Some(name) = next {
            let Some(plan) = m.plan(name) else {
                return Ok(None);
            };
            if !path.is_empty() {
                let used = flows.first().filter(|f| f.name == name);
                let open = flows.iter().find(|f| plan.only_cases && f.name == name);
                if let Some(flow) = used.or(open) {
                    base = Some(flow.id);
                    break;
                }
                if !plan.only_cases {
                    return Ok(None);
                }
            } else if plan.only_cases && flows.iter().any(|f| f.name == name) {
                // One that only holds others goes on with those in it.
                return Ok(None);
            }
            path.push(plan);
            next = plan.within.as_deref();
        }
        path.reverse();
        for (i, plan) in path.iter().enumerate() {
            let outer = base.filter(|_| i == 0);
            if !self.case_fits(m, plan, outer)? {
                return Ok(None);
            }
        }
        if self.has_passed(m, case)? {
            return Ok(None);
        }
        let path = path.iter().map(|p| p.name.clone()).collect();
        Ok(Some(Act::Start(base, path)))
    }

    /// Has the case had this message already, and passed it on with `continue`.
    fn has_passed(&self, m: &Message, case: &str) -> Res<bool> {
        Ok(self
            .tx
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM karta_flows
                 WHERE event = ?1 AND agent = ?2 AND name = ?3 AND state = 'passed')",
            )?
            .query_row(rusqlite::params![m.event, m.agent, case], |r| r.get(0))?)
    }
}

/// The open case that a move belongs to, if that is the one in use and stands where the move
/// needs it.
fn is_here(one: &Move, flows: &[Flow]) -> Option<i64> {
    let (Place::In { case, step }, Some(flow)) = (&one.place, flows.first()) else {
        return None;
    };
    let is_there = step.as_ref().is_none_or(|s| *s == flow.step);
    (flow.name == *case && is_there).then_some(flow.id)
}
