//! What an incoming message belongs to. All of this is decided here, in this order:
//!
//! 1. `try_inner`: the same as the next one, for the cases inside open cases of the sender.
//! 2. `try_case`: the cases with exact words and those with only an `if`, one after another.
//! 3. `sort`: what code can tell alone, such as a quoted question.
//! 4. `sort`: one AI call about all that is left: open questions, and the offers of `offer.rs`.
//!    It is built in `choose.rs`. There is never a
//!    second one for the same message. Its number is saved with the event.
//!    An agent without a model has `pick.rs` instead, and so has a message whose call failed.
//! 5. `deliver` of the events: `on Message` and the work that it starts.
//!
//! An event comes back to `sort` with `think` set once the call has ended, also after a crash.

mod answer;
mod choose;
mod offer;
mod pick;
mod which;

use rusqlite::params;

use self::choose::choice;
use self::offer::{Found, On};
use self::which::is_bare;
use super::events::{Event, end_event};
use super::{Engine, Res};
use crate::program::{Case, FIRST_SLOT, Plan, Program, Takes};
use crate::store::{Fault, next_turn};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::{Asked, Desk, QUOTES};

impl Engine {
    /// Looks if one case that can wait takes the message, without an AI. If it does, the
    /// message has found its place, and no other case or `on` sees it.
    pub(super) fn try_case(
        &self,
        e: &Event,
        (program, kind, agent): (&Program, &str, i64),
        (place, case, plan): (usize, &Case, &Plan),
    ) -> Res<()> {
        let newest = self.newest();
        let hash = e.program.clone().unwrap_or_default();
        let result = self.write("a case", |desk| -> Result<(), Fault> {
            let who = Who {
                agent,
                kind,
                work: None,
                event: Some(e.seq),
                turn: next_turn(desk.tx)?,
            };
            let frame = |slots| self.frame(desk, agent, slots, &e.payload);
            let mut turn = Turn::new(desk, program, &newest, Some(who));
            if !says(plan, &e.payload) || !holds(&mut turn, plan, frame)? {
                return Ok(next_case(desk, e.seq, place + 1)?);
            }
            if plan.only_cases {
                let open = desk.open_flows(agent, &e.sender)?;
                let on = On {
                    e,
                    program,
                    kind,
                    agent,
                };
                // Those in it have had the message already, and passed it on.
                let inside = format!("{} > ", plan.name);
                let passed = desk.passed_inside(e.seq)?;
                if passed.iter().any(|(_, name)| name.starts_with(&inside)) {
                    return Ok(next_case(desk, e.seq, place + 1)?);
                }
                // The message is for one of the cases in it, if they fit.
                if open.iter().any(|f| f.name == plan.name) || !self.open_door(desk, &on, plan)? {
                    next_case(desk, e.seq, usize::from(u16::MAX))?;
                }
                return Ok(());
            }
            desk.begin_flow(agent, &plan.name, (e.seq, who.turn), &hash, None)?;
            desk.tx
                .prepare_cached("UPDATE karta_events SET handled = 1 WHERE seq = ?1")?
                .execute([e.seq])?;
            Ok(end_event(desk, e.seq, "case")?)
        });
        match result {
            Ok(()) => Ok(()),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => self.write("a failed case", |desk| {
                let at = desk.place();
                desk.report(
                    agent,
                    &format!(
                        "The `if` of the case on line {} failed: {why}{at}",
                        case.line
                    ),
                )?;
                next_case(desk, e.seq, place + 1)
            }),
        }
    }
}

impl Engine {
    /// Does a message from the page quote an open question, and can it be read as the answer?
    /// The person has then said what it belongs to, and no case is asked first.
    pub(super) fn names_its_question(&self, e: &Event) -> Res<bool> {
        let (Some(Value::Text(text)), Some(_)) = (e.payload.field("text"), e.payload.field(QUOTES))
        else {
            return Ok(false);
        };
        let open = self.write("the open questions", |desk| desk.open_questions(&e.sender))?;
        let named = self.write("a quoted question", |desk| quoted(desk, e, &open))?;
        Ok(e.target.is_none() && named.is_some_and(|q| q.read_plain(text).is_some()))
    }

    /// The message fits no case that needs no AI. Looks what else it belongs to. Without an
    /// agent, it can only be the answer to a question.
    pub(super) fn sort(&self, e: &Event) -> Res<()> {
        let text = match e.payload.field("text") {
            Some(Value::Text(text)) if !e.sender.is_empty() && !e.handled && !e.failed => text,
            _ => return self.belongs_nowhere(e),
        };
        // What another agent says is not the answer of the person it works for.
        let all = match e.target {
            Some(_) => Vec::new(),
            None => self.write("the open questions", |desk| desk.open_questions(&e.sender))?,
        };
        let (mut open, heard): (Vec<_>, Vec<_>) = all.into_iter().partition(|q| q.talk == 0);
        if let Some(think) = e.think {
            let answer = self.write("a sorted message", |desk| desk.answer(think))?;
            if let Some(Value::Variant(name, Some(chosen))) = answer
                && name == "Answer"
            {
                return self.take_chosen(e, text, (&open, &heard), &chosen);
            }
            // What was asked while the call ran is not what the message answers.
            let choice = self.write("the choices of a message", |desk| choice(desk, e.seq))?;
            open.retain(|q| choice.questions.contains(&q.id));
        }
        let named = self.write("a quoted question", |desk| quoted(desk, e, &open))?;
        if self.write("an old quote", |desk| {
            desk.quotes_ended(&e.payload, &e.sender)
        })? {
            return self.belongs_nowhere(e);
        }
        let about = match named {
            Some(q) => std::slice::from_ref(q),
            None => open.as_slice(),
        };
        if named.is_some()
            && let Some(v) = about[0].read_plain(text)
        {
            return self.take_answer(e, text, &about[0], v);
        }
        let thinker = match e.think {
            Some(_) => None,
            None => self.thinker(e, about)?,
        };
        if let Some(agent) = thinker {
            // The AI could not tell either, and the person would get the same list again.
            let bare = is_bare(text, &about.iter().collect::<Vec<_>>());
            if bare
                && self.write("a list just sent", |desk| {
                    desk.just_listed(e.seq, &e.sender)
                })?
            {
                return self.pick(e, text, about);
            }
            let offers = match named {
                Some(_) => Vec::new(),
                None => self.offers_for(e, &heard)?,
            };
            if about.is_empty() && offers.is_empty() {
                return self.belongs_nowhere(e);
            }
            return self.choose(e, agent, text, about, offers);
        }
        match about {
            [] => self.belongs_nowhere(e),
            [q] if named.is_some() => self.take_unclear(e, text, q),
            open => self.pick(e, text, open),
        }
    }

    fn offers_for(&self, e: &Event, heard: &[Asked]) -> Res<Vec<Found>> {
        // Cases look at messages, and only those that have found their agent.
        if e.kind != "Message" || e.agent.is_none() || e.program.is_none() {
            return Ok(Vec::new());
        }
        let (program, agent) = self.bound(e)?;
        let kind = self.kind(agent)?;
        let on = On {
            e,
            program: &program,
            kind: &kind,
            agent,
        };
        self.write("what a message could belong to", |desk| {
            self.offers(desk, &on, heard)
        })
    }

    fn belongs_nowhere(&self, e: &Event) -> Res<()> {
        // Its agent may still come to life.
        let stage = match e.agent {
            Some(_) => "deliver",
            None => "held",
        };
        self.write("a message for nobody here", |desk| {
            desk.tx
                .prepare_cached("UPDATE karta_events SET stage = ?2 WHERE seq = ?1")?
                .execute(params![e.seq, stage])?;
            Ok(())
        })
    }

    /// The agent whose model reads the message: its own, or one that has asked.
    fn thinker(&self, e: &Event, open: &[Asked]) -> Res<Option<i64>> {
        let newest = self.newest();
        for agent in e.agent.into_iter().chain(open.iter().map(|q| q.agent)) {
            let kind = self.kind(agent)?;
            if newest.agent(&kind).is_some_and(|a| a.model.is_some()) {
                return Ok(Some(agent));
            }
        }
        Ok(None)
    }
}

/// The question that the message itself names: one of its ids is the one that the message with
/// the question got when it was sent. A pressed button and a quote look like this.
fn quoted<'q>(desk: &Desk, e: &Event, open: &'q [Asked]) -> Res<Option<&'q Asked>> {
    let Value::Record(fields) = &e.payload else {
        return Ok(None);
    };
    let ids: Vec<&str> = fields
        .iter()
        .filter(|(n, _)| n != "id")
        .filter_map(|(_, v)| id_in(v))
        .collect();
    if ids.is_empty() {
        return Ok(None);
    }
    for q in open {
        let sent = desk.sent_as(q.id, &e.sender)?;
        if sent
            .as_ref()
            .and_then(id_in)
            .is_some_and(|id| ids.contains(&id))
        {
            return Ok(Some(q));
        }
    }
    Ok(None)
}

fn id_in(v: &Value) -> Option<&str> {
    match v {
        Value::Id(id) => Some(id),
        Value::Variant(_, Some(v)) => match &**v {
            // What an action gives may be a plain text too.
            Value::Text(id) => Some(id),
            v => id_in(v),
        },
        Value::Record(all) => all
            .iter()
            .find(|(n, _)| n == "id")
            .and_then(|(_, v)| id_in(v)),
        _ => None,
    }
}

/// Is this a message that the case names word by word.
fn says(plan: &Plan, message: &Value) -> bool {
    let Takes::Exact(words) = &plan.when else {
        return plan.when == Takes::If;
    };
    let Some(Value::Text(text)) = message.field("text") else {
        return false;
    };
    let text = text.trim().to_lowercase();
    words.iter().any(|w| w.to_lowercase() == text)
}

fn holds(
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

fn next_case(desk: &Desk, event: i64, place: usize) -> Res<()> {
    desk.tx
        .prepare_cached("UPDATE karta_events SET step = ?2, tries = 0 WHERE seq = ?1")?
        .execute(params![event, place])?;
    Ok(())
}
