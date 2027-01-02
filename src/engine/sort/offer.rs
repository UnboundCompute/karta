//! What a message may belong to besides an open question: an open case of its sender, a case
//! by its meaning, or a case inside an open one. Code finds all that is possible, so the AI
//! can choose nothing else.

use serde::{Deserialize, Serialize};

use super::super::events::{Event, end_event};
use super::super::{Engine, Res};
use super::{holds, says};
use crate::program::{Plan, Program, Takes};
use crate::store::{Fault, next_turn};
use crate::turn::{Turn, Who};
use crate::value::{Value, show_time};
use crate::work::{Asked, Desk, Flow, TALK_TEXT};

/// Kept by id and by name. The program may be another one when the AI has chosen.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) enum Offer {
    /// It goes on with this open case.
    Open(i64),
    /// It begins these cases, each inside the one before it, and the first one inside this
    /// open case.
    Begin(Option<i64>, Vec<String>),
}

/// An offer, and what the AI is told about it.
pub(super) type Found = (Offer, String);

/// The message and the agent that looks at it.
pub(super) struct On<'a> {
    pub(super) e: &'a Event,
    pub(super) program: &'a Program,
    pub(super) kind: &'a str,
    pub(super) agent: i64,
}

impl<'a> On<'a> {
    fn plans(&self, within: Option<&str>) -> impl Iterator<Item = &'a Plan> {
        let cases = self.program.agent(self.kind).map_or(&[][..], |a| &a.cases);
        let plans = cases.iter().filter_map(|c| c.plan.as_ref());
        plans.filter(move |p| p.within.as_deref() == within)
    }
}

impl Engine {
    /// All that this message could belong to. Empty if there is nothing that a choice could
    /// change.
    pub(super) fn offers(&self, desk: &Desk, on: &On, heard: &[Asked]) -> Res<Vec<Found>> {
        let mut all = Vec::new();
        // Another agent begins its own cases, and goes on with none of the person it works for.
        let flows = match on.e.target {
            Some(_) => Vec::new(),
            None => desk.open_flows(on.agent, &on.e.sender)?,
        };
        let mut more = heard.iter().any(|q| q.talk == TALK_TEXT);
        for flow in &flows {
            all.push((Offer::Open(flow.id), describe(desk, flow)?));
            let from = all.len();
            for plan in on.plans(Some(&flow.name)) {
                self.offer(desk, on, (Some(flow.id), &[]), plan, &mut all)?;
            }
            more |= all.len() > from;
        }
        for plan in on.plans(None) {
            // One that only holds others goes on with those in it.
            if plan.only_cases && flows.iter().any(|f| f.name == plan.name) {
                continue;
            }
            let from = all.len();
            self.offer(desk, on, (None, &[]), plan, &mut all)?;
            more |= all.len() > from;
        }
        Ok(if more { all } else { Vec::new() })
    }

    /// Adds a case by its meaning, and those in it if it holds nothing else.
    fn offer(
        &self,
        desk: &Desk,
        on: &On,
        (flow, before): (Option<i64>, &[String]),
        plan: &Plan,
        all: &mut Vec<Found>,
    ) -> Res<()> {
        let Takes::Meaning(text) = &plan.when else {
            return Ok(());
        };
        if !self.fits(desk, on, plan, flow)? {
            return Ok(());
        }
        let mut path = before.to_vec();
        path.push(plan.name.clone());
        let place = match (flow, before.last()) {
            (_, Some(outer)) => format!(", as a part of \"{outer}\""),
            (Some(flow), None) => format!(", as a part of the open case {flow}"),
            (None, None) => String::new(),
        };
        all.push((
            Offer::Begin(flow, path.clone()),
            format!("Something new{place}: \"{text}\""),
        ));
        if plan.only_cases {
            for inner in on.plans(Some(&plan.name)) {
                self.offer(desk, on, (flow, &path), inner, all)?;
            }
        }
        Ok(())
    }

    /// Does all hold that a case needs besides the words of the message. An `if` that fails is
    /// reported, and its case is no choice.
    fn fits(&self, desk: &Desk, on: &On, plan: &Plan, outer: Option<i64>) -> Res<bool> {
        for step in &plan.needs {
            let Some(outer) = outer else { return Ok(false) };
            if desk.kept(outer, step, "value", 0)?.is_none() {
                let text = format!(
                    "The case `{}` was not looked at for a message, because the step `{step}` \
                     has no value yet in the open case {outer}",
                    plan.name
                );
                // Every message asks for this, and one report of it is enough.
                let told: bool = desk
                    .tx
                    .prepare_cached("SELECT EXISTS (SELECT 1 FROM karta_reports WHERE text = ?1)")?
                    .query_row([&text], |r| r.get(0))?;
                if !told {
                    desk.report(on.agent, &text)?;
                }
                return Ok(false);
            }
        }
        if plan.cond.is_none() {
            return Ok(true);
        }
        let newest = self.newest();
        let who = Who {
            agent: on.agent,
            kind: on.kind,
            work: None,
            event: Some(on.e.seq),
            turn: next_turn(desk.tx)?,
        };
        let mut turn = Turn::new(desk, on.program, &newest, Some(who));
        let held = holds(&mut turn, plan, |slots| {
            let mut frame = self.frame(desk, on.agent, slots, &on.e.payload)?;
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
                    desk.place()
                );
                desk.report(on.agent, &text)?;
                Ok(false)
            }
        }
    }

    /// Looks if a case inside one of these open cases takes the message without an AI.
    fn inner_by_code(&self, desk: &Desk, on: &On, flows: &[(i64, String)]) -> Res<bool> {
        let passed = desk.passed_inside(on.e.seq)?;
        for (flow, name) in flows {
            for plan in on.plans(Some(name)) {
                let by_code = matches!(plan.when, Takes::Exact(_) | Takes::If)
                    && !passed.iter().any(|(f, n)| f == flow && *n == plan.name);
                if by_code && says(plan, &on.e.payload) && self.fits(desk, on, plan, Some(*flow))? {
                    self.begin(desk, on, Some(*flow), std::slice::from_ref(plan))?;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// The same for all open cases of the sender, the newest first. They come before the cases
    /// of the agent.
    pub(in crate::engine) fn try_inner(
        &self,
        e: &Event,
        (program, kind, agent): (&Program, &str, i64),
    ) -> Res<bool> {
        let on = On {
            e,
            program,
            kind,
            agent,
        };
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
            let flows = desk.open_flows(agent, &e.sender)?;
            let flows: Vec<_> = flows.into_iter().map(|f| (f.id, f.name)).collect();
            self.inner_by_code(desk, &on, &flows)
        })
    }

    /// Begins cases for the message, each inside the one before it, and ends the event.
    fn begin(&self, desk: &Desk, on: &On, outer: Option<i64>, plans: &[Plan]) -> Res<()> {
        let hash = on.e.program.clone().unwrap_or_default();
        if let Some(outer) = outer {
            desk.touch_flow(outer)?;
        }
        let mut last = outer;
        for plan in plans {
            let turn = next_turn(desk.tx)?;
            let within = last.map(|o| (o, on.e.sender.as_str()));
            last = Some(desk.begin_flow(on.agent, &plan.name, (on.e.seq, turn), &hash, within)?);
        }
        if let (Some(flow), Some(plan)) = (last, plans.last())
            && plan.only_cases
        {
            // It has only opened the door for the cases in it.
            if !self.inner_by_code(desk, on, &[(flow, plan.name.clone())])? {
                to_deliver(desk, on.e)?;
            }
            return Ok(());
        }
        handled(desk, on.e, "case")
    }

    /// Begins a case that holds nothing but others. Says if one of them took the message.
    pub(super) fn open_door(&self, desk: &Desk, on: &On, plan: &Plan) -> Res<bool> {
        let hash = on.e.program.clone().unwrap_or_default();
        let turn = next_turn(desk.tx)?;
        let flow = desk.begin_flow(on.agent, &plan.name, (on.e.seq, turn), &hash, None)?;
        self.inner_by_code(desk, on, &[(flow, plan.name.clone())])
    }

    /// The AI has chosen this. What was open may have ended since, and then the message
    /// belongs nowhere.
    pub(super) fn take_offer(
        &self,
        e: &Event,
        text: &str,
        heard: &[Asked],
        offer: &Offer,
    ) -> Res<()> {
        let (program, agent) = self.bound(e)?;
        let kind = self.kind(agent)?;
        let on = On {
            e,
            program: &program,
            kind: &kind,
            agent,
        };
        self.write("the case of a message", |desk| match offer {
            Offer::Open(flow) => {
                let here = |q: &&Asked| {
                    let place = q.place.as_ref();
                    q.talk == TALK_TEXT && place.is_some_and(|(f, ..)| f == flow)
                };
                if let Some(q) = heard.iter().find(here) {
                    let said = Value::variant("Done", Some(Value::text(text)));
                    desk.end_question(q, Some(&e.sender), said)?;
                    return handled(desk, e, "answer");
                }
                if desk.flow(*flow)?.is_some_and(|f| f.state == "open") {
                    desk.touch_flow(*flow)?;
                }
                to_deliver(desk, e)
            }
            Offer::Begin(flow, path) => {
                let open = match flow {
                    Some(flow) => desk.flow(*flow)?.is_some_and(|f| f.state == "open"),
                    None => true,
                };
                let plan = |name: &String| {
                    let found = super::super::flow::find(&program, &kind, name);
                    found.map(|(_, _, plan)| plan.clone())
                };
                let plans: Option<Vec<Plan>> = path.iter().map(plan).collect();
                match plans {
                    Some(plans) if open => self.begin(desk, &on, *flow, &plans),
                    _ => to_deliver(desk, e),
                }
            }
        })
    }
}

/// An open case in a few words: what it is, how it began, and what it waits for.
fn describe(desk: &Desk, flow: &Flow) -> Res<String> {
    let first = desk.first_words(flow)?;
    let mut text = format!(
        "Something more about the open case {} \"{}\", open since {}",
        flow.id,
        flow.name,
        show_time(flow.started)
    );
    if !first.is_empty() {
        text.push_str(&format!(". It began with the message: {first}"));
    }
    Ok(text)
}

fn to_deliver(desk: &Desk, e: &Event) -> Res<()> {
    desk.tx
        .prepare_cached("UPDATE karta_events SET stage = 'deliver' WHERE seq = ?1")?
        .execute([e.seq])?;
    Ok(())
}

pub(super) fn handled(desk: &Desk, e: &Event, outcome: &str) -> Res<()> {
    desk.tx
        .prepare_cached("UPDATE karta_events SET handled = 1 WHERE seq = ?1")?
        .execute([e.seq])?;
    end_event(desk, e.seq, outcome)
}
