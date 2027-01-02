//! What an incoming message belongs to. All of this is decided here, in this order:
//!
//! 1. `try_inner`: the same as the next one, for the cases inside open cases of the sender.
//! 2. `try_case`: the cases with exact words and those with only an `if`, one after another.
//! 3. `sort`: what code can tell alone, such as a quoted question.
//! 4. `deliver` of the events: `on Message` and the work that it starts. If that is a `reply`,
//!    its AI call gets the moves of the message too, so there is one call for all.
//! 5. `choose.rs`, before `deliver`: where no `reply` takes the message, an AI call that only
//!    makes moves. If it makes none, the message goes on to `deliver`.
//!
//! An agent without a model has `pick.rs` instead of an AI call, and so has a message whose call
//! failed. An event comes back to `sort` with `think` set once its call has ended, also after a
//! crash.

mod answer;
mod choose;
mod pick;
mod which;

use rusqlite::params;

use super::events::{Event, end_event};
use super::{Engine, Res};
use crate::moves::{holds, is_bare, says};
use crate::program::{Case, Plan, Program};
use crate::store::{Fault, next_turn};
use crate::turn::{Turn, Who};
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
        let result = self.write("a case", |desk| -> Result<(), Fault> {
            let who = Who {
                agent,
                kind,
                work: None,
                event: Some(e.seq),
                turn: next_turn(desk.tx)?,
            };
            let frame = |slots| desk.event_frame(agent, slots, &e.payload);
            let mut turn = Turn::new(desk, program, &newest, Some(who));
            let Some(m) = desk.message(e.seq, agent)? else {
                return Ok(());
            };
            if !says(plan, &e.payload) || !holds(&mut turn, plan, frame)? {
                return Ok(next_case(desk, e.seq, place + 1)?);
            }
            if plan.only_cases {
                // Those in it have had the message already, and passed it on.
                let inside = format!("{} > ", plan.name);
                let passed = desk.passed_inside(e.seq)?;
                if passed.iter().any(|(_, name)| name.starts_with(&inside)) {
                    return Ok(next_case(desk, e.seq, place + 1)?);
                }
                let open = desk.open_flows(agent, &e.sender)?;
                if open.iter().any(|f| f.name == plan.name) {
                    return Ok(next_case(desk, e.seq, usize::from(u16::MAX))?);
                }
            }
            match desk.begin_cases(&m, None, &[plan])? {
                // The message is for one of the cases in it, if they fit.
                (_, true) => next_case(desk, e.seq, usize::from(u16::MAX))?,
                (_, false) => handled(desk, e, "case")?,
            }
            Ok(())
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

    /// Looks if a case inside an open case of the sender takes the message without an AI. They
    /// come before the cases of the agent, and those in the case in use come first.
    pub(super) fn try_inner(
        &self,
        e: &Event,
        (program, kind, agent): (&Program, &str, i64),
    ) -> Res<bool> {
        let cases = program.agent(kind).map_or(&[][..], |a| &a.cases);
        let inner = |p: &Plan| p.within.is_some();
        if e.sender.is_empty()
            || e.target.is_some()
            || !cases.iter().any(|c| c.plan.as_ref().is_some_and(inner))
        {
            return Ok(false);
        }
        self.write("the cases inside open ones", |desk| {
            // Once is enough, unless one of them has passed the message on to the others.
            if e.step > 0 && desk.passed_inside(e.seq)?.is_empty() {
                return Ok(false);
            }
            let Some(m) = desk.message(e.seq, agent)? else {
                return Ok(false);
            };
            let flows = desk.open_flows(agent, &e.sender)?;
            let flows: Vec<_> = flows.into_iter().map(|f| (f.id, f.name)).collect();
            match desk.inner_by_code(&m, &flows)? {
                None => return Ok(false),
                // It has only opened the door for the cases in it.
                Some(true) => to(desk, e, "deliver")?,
                Some(false) => handled(desk, e, "case")?,
            }
            Ok(true)
        })
    }

    /// Does a message from the page quote an open question, and can it be read as the answer?
    /// The person has then said what it belongs to, and no case is asked first.
    pub(super) fn names_its_question(&self, e: &Event) -> Res<bool> {
        let (Some(Value::Text(text)), Some(_)) = (e.payload.field("text"), e.payload.field(QUOTES))
        else {
            return Ok(false);
        };
        let named = self.write("a quoted question", |desk| {
            let open = desk.open_questions(&e.sender)?;
            Ok::<_, crate::store::EngineError>(
                desk.quoted(&e.payload, &e.sender, &open)?.cloned(),
            )
        })?;
        Ok(e.target.is_none() && named.is_some_and(|q| q.read_plain(text).is_some()))
    }

    /// The message fits no case that needs no AI. Looks what else it belongs to. Without an
    /// agent, it can only be the answer to a question.
    pub(super) fn sort(&self, e: &Event) -> Res<()> {
        if e.think.is_some() && e.handled {
            return self.write("a sorted message", |desk| {
                let outcome: Option<String> = desk
                    .tx
                    .prepare_cached("SELECT outcome FROM karta_events WHERE seq = ?1")?
                    .query_row([e.seq], |r| r.get(0))?;
                end_event(desk, e.seq, outcome.as_deref().unwrap_or("handled"))
            });
        }
        let text = match e.payload.field("text") {
            Some(Value::Text(text)) if !e.sender.is_empty() && !e.handled && !e.failed => text,
            _ => return self.belongs_nowhere(e),
        };
        // What another agent says is not the answer of the person it works for.
        let mut open = match e.target {
            Some(_) => Vec::new(),
            None => self.write("the open questions", |desk| desk.open_questions(&e.sender))?,
        };
        open.retain(|q| q.talk == 0);
        if let Some(think) = e.think {
            let (went_well, asked) =
                self.write("a sorted message", |desk| how_it_went(desk, think))?;
            if went_well {
                return self.belongs_nowhere(e);
            }
            // What was asked while the call ran is not what the message answers.
            open.retain(|q| q.at <= asked);
        }
        let (named, is_old) = self.write("a quoted question", |desk| {
            let named = desk.quoted(&e.payload, &e.sender, &open)?;
            Ok::<_, crate::store::EngineError>((named, desk.quotes_ended(&e.payload, &e.sender)?))
        })?;
        if is_old {
            return self.belongs_nowhere(e);
        }
        let about = match named {
            Some(q) => std::slice::from_ref(q),
            None => open.as_slice(),
        };
        if let Some(q) = named
            && let Some(v) = q.read_plain(text)
        {
            return self.take_answer(e, q, Some(&v));
        }
        let thinker = match e.think {
            Some(_) => None,
            None => self.thinker(e, about)?,
        };
        if let Some(agent) = thinker {
            let can_talk = e.agent == Some(agent) && self.reply_takes(e)?;
            // Only the AI call of a `reply` can ask which one is meant. And somebody who just
            // got the list picks from it.
            if is_bare(text, about)
                && (!can_talk
                    || self.write("a list just sent", |desk| {
                        desk.just_listed(e.seq, &e.sender)
                    })?)
            {
                return self.pick(e, text, about);
            }
            if can_talk || !self.choose(e, agent, text)? {
                return self.belongs_nowhere(e);
            }
            return Ok(());
        }
        match about {
            [] => self.belongs_nowhere(e),
            [q] if named.is_some() => self.take_answer(e, q, None),
            open => self.pick(e, text, open),
        }
    }

    fn belongs_nowhere(&self, e: &Event) -> Res<()> {
        // Its agent may still come to life.
        let stage = match e.agent {
            Some(_) => "deliver",
            None => "held",
        };
        self.write("a message for nobody here", |desk| to(desk, e, stage))
    }

    /// Will a `reply` get this message at once, so that its AI call can make the moves.
    fn reply_takes(&self, e: &Event) -> Res<bool> {
        if e.kind != "Message" || e.program.is_none() {
            return Ok(false);
        }
        let (program, agent) = self.bound(e)?;
        let kind = self.kind(agent)?;
        let ons = program.agent(&kind).map_or(&[][..], |a| &a.ons);
        let Some(reply) = ons.iter().find(|on| on.is_reply) else {
            return Ok(false);
        };
        let newest = self.newest();
        self.write("who takes a message", |desk| {
            // Work that waits for a message gets it before a `reply` does. And while a `reply`
            // waits for the answer of a person, no other one begins, so that answer and all
            // that comes before it must not stand in the same queue.
            let busy: bool = desk
                .tx
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM karta_waits WHERE agent = ?1 AND event = ?2)
                       OR EXISTS (SELECT 1 FROM karta_questions q JOIN karta_work w ON w.id = q.work
                                  LEFT JOIN karta_work p ON p.id = w.parent
                                  WHERE q.state = 'open' AND q.agent = ?1
                                    AND w.agent = ?1 AND ?3 IN (w.base, COALESCE(p.base, '')))",
                )?
                .query_row(params![agent, e.kind, reply.name], |r| r.get(0))?;
            if busy {
                return Ok(false);
            }
            let who = Who {
                agent,
                kind: &kind,
                work: None,
                event: Some(e.seq),
                turn: next_turn(desk.tx)?,
            };
            for on in ons.iter().filter(|on| on.event == e.kind) {
                if on.is_reply {
                    return Ok(true);
                }
                let mut frame = desk.event_frame(agent, on.cond.slots, &e.payload)?;
                match Turn::new(desk, &program, &newest, Some(who)).test(&on.cond, &mut frame) {
                    Ok(false) => {}
                    Err(Fault::Engine(e)) => return Err(e),
                    // What is wrong is reported when the message gets there.
                    Ok(true) | Err(Fault::Error(_)) => return Ok(false),
                }
            }
            Ok(false)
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

/// Did the AI read the message, and when did that come in. A call of a `reply` only leads back
/// here if it failed.
fn how_it_went(desk: &Desk, think: i64) -> Res<(bool, i64)> {
    let (work, at): (i64, i64) = desk
        .tx
        .prepare_cached(
            "SELECT t.work, e.at FROM karta_thinks t JOIN karta_events e ON e.seq = t.event
             WHERE t.id = ?1",
        )?
        .query_row([think], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let answer = desk.answer(think)?;
    let is_read = matches!(answer, Some(Value::Variant(name, _))
        if name == "Answer" || name == crate::ai::NOTHING);
    Ok((work == 0 && is_read, at))
}

fn to(desk: &Desk, e: &Event, stage: &str) -> Res<()> {
    desk.tx
        .prepare_cached("UPDATE karta_events SET stage = ?2 WHERE seq = ?1")?
        .execute(params![e.seq, stage])?;
    Ok(())
}

fn handled(desk: &Desk, e: &Event, outcome: &str) -> Res<()> {
    desk.tx
        .prepare_cached("UPDATE karta_events SET handled = 1 WHERE seq = ?1")?
        .execute([e.seq])?;
    end_event(desk, e.seq, outcome)
}

fn next_case(desk: &Desk, event: i64, place: usize) -> Res<()> {
    desk.tx
        .prepare_cached("UPDATE karta_events SET step = ?2, tries = 0 WHERE seq = ?1")?
        .execute(params![event, place])?;
    Ok(())
}
