//! Tells people that nothing came of a case: those who were told something by it before it was
//! taken back. `failure_message` in `config.yaml` gives other words or turns it off. The work of the case does this after its end, one person after another.

use rusqlite::params;

use super::flow::{FlowWork, find};
use super::{Engine, Res};
use crate::settings::AfterFailure;
use crate::store::{Fault, json, next_turn};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::{Change, Desk, Flow};

/// For an agent without a model, and for an AI that gives no answer.
const PLAIN: &str = "This could not be completed, so please disregard the last messages about it.";

impl Engine {
    /// Begins to tell everybody who was told something by this flow, except one who knows.
    pub(super) fn tell_all(
        &self,
        desk: &Desk,
        agent: i64,
        work: i64,
        flow: i64,
        mut frame: Frame,
        knows: Option<&str>,
    ) -> Res<()> {
        if let Some(log) = frame.log_mut() {
            log.telling = desk.told(flow)?;
            log.telling.retain(|(p, _)| Some(p.as_str()) != knows);
        }
        self.tell(desk, agent, work, frame)
    }

    /// The same for an `on`, `every` or `whenever` that was taken back, if there is anybody.
    pub(super) fn tell_of_work(&self, desk: &Desk, agent: i64, work: i64) -> Res<()> {
        let people = desk.told(-work)?;
        if people.is_empty() {
            return Ok(());
        }
        self.tell(desk, agent, work, Frame::of_ending(work, people))
    }

    /// What somebody does to a flow by hand.
    pub(super) fn change_flow(&self, id: i64, change: &Change) -> Res<Result<(), String>> {
        self.write("a change of a flow", |desk| match change {
            Change::Cancel => self.stop_flow(desk, id, (false, None)),
            _ => desk.change_flow(id, change),
        })
    }

    /// Ends a case whose time is over.
    pub(super) fn close_flow(&self, desk: &Desk, id: i64) -> Res<()> {
        let Some(flow) = desk.flow(id)? else {
            return Ok(());
        };
        match self.goes_back(&flow)? {
            // It says itself why it cannot be, which is no matter here.
            true => self.stop_flow(desk, id, (true, None)).map(|_ended| ()),
            false => {
                self.end_inner(desk, id, (true, None))?;
                desk.close_flow(&flow)
            }
        }
    }

    /// Is what a case has done taken back when it does not come to its end?
    fn goes_back(&self, flow: &Flow) -> Res<bool> {
        let (program, kind) = (self.newest(), self.kind(flow.agent)?);
        Ok(find(&program, &kind, &flow.name).is_none_or(|(_, _, plan)| plan.transaction))
    }

    /// Takes back what a case has done, and tells people, except one who knows. `closed`: its
    /// time is over.
    pub(super) fn stop_flow(
        &self,
        desk: &Desk,
        id: i64,
        (closed, knows): (bool, Option<&str>),
    ) -> Res<Result<(), String>> {
        self.end_inner(desk, id, (closed, knows))?;
        let (flow, frame) = match desk.cancel_flow(id)? {
            Ok(found) => found,
            Err(why) => return Ok(Err(why)),
        };
        if closed {
            desk.mark_flow(id, "closed", &flow.step, None)?;
        }
        // Without a transaction, what was said stays true.
        if self.goes_back(&flow)? {
            self.tell_all(desk, flow.agent, flow.work, id, frame, knows)?;
        }
        Ok(Ok(()))
    }

    /// Ends the open cases in this one before it, as they came later. Each one goes by its own
    /// `transaction`.
    pub(super) fn end_inner(
        &self,
        desk: &Desk,
        outer: i64,
        (closed, knows): (bool, Option<&str>),
    ) -> Res<()> {
        for id in desk.inner_open(outer)? {
            match closed {
                true => self.close_flow(desk, id)?,
                false => {
                    let _ended = self.stop_flow(desk, id, (false, knows))?;
                }
            }
        }
        Ok(())
    }

    /// The words for the first person are there.
    pub(super) fn tell_next(&self, w: &FlowWork, mut frame: Frame) -> Res<()> {
        let top = frame.take_top();
        if top.is_none() && frame.is_ending() {
            // Other code has cancelled it, and nobody was told yet.
            return self.write("the first word after a cancel", |desk| {
                self.tell(desk, w.agent, w.id, frame.clone())
            });
        }
        let words = match top {
            Some(Value::Variant(name, Some(v))) if name == "Answer" => v.show(),
            _ => PLAIN.to_string(),
        };
        self.write("a word after a failure", |desk| {
            let first = frame.log_mut().filter(|l| !l.telling.is_empty());
            if let Some((_, message)) = first.map(|l| l.telling.remove(0)) {
                self.tell_one(desk, w.agent, message, &words)?;
            }
            self.tell(desk, w.agent, w.id, frame.clone())
        })
    }

    /// Asks the AI for the next words, or ends.
    fn tell(&self, desk: &Desk, agent: i64, work: i64, mut frame: Frame) -> Res<()> {
        let kind = self.kind(agent)?;
        let own = match &desk.settings.of(&kind).failure_message {
            AfterFailure::Told => None,
            AfterFailure::Words(words) => Some(words.as_str()),
            AfterFailure::Nothing => {
                if let Some(log) = frame.log_mut() {
                    log.telling.clear();
                }
                None
            }
        };
        let mut think = None;
        while let Some((person, message)) = frame.log().and_then(|l| l.telling.first().cloned()) {
            if own.is_none() {
                think = self.words_after(desk, agent, work, &person, message)?;
            }
            if think.is_some() {
                break;
            }
            self.tell_one(desk, agent, message, own.unwrap_or(PLAIN))?;
            if let Some(log) = frame.log_mut() {
                log.telling.remove(0);
            }
        }
        let state = if think.is_some() {
            "thinking"
        } else {
            "failed"
        };
        desk.tx
            .prepare_cached(
                "UPDATE karta_work SET state = ?2, think = ?3, frame = ?4, turns = 0 WHERE id = ?1",
            )?
            .execute(params![work, state, think, json(&frame)])?;
        // Its `cleanup` comes after the last word.
        let sql = "SELECT name FROM karta_work WHERE id = ?1";
        let name: String = desk
            .tx
            .prepare_cached(sql)?
            .query_row([work], |r| r.get(0))?;
        desk.settle(agent, &name)
    }

    fn words_after(
        &self,
        desk: &Desk,
        agent: i64,
        work: i64,
        person: &str,
        message: i64,
    ) -> Res<Option<i64>> {
        let (program, kind) = (self.newest(), self.kind(agent)?);
        if program.agent(&kind).is_none_or(|a| a.model.is_none()) {
            return Ok(None);
        }
        let who = Who {
            agent,
            kind: &kind,
            work: Some(work),
            event: None,
            turn: next_turn(desk.tx)?,
        };
        let text = match desk.sent_inputs(message)?.get(1) {
            Some((_, v)) => v.show(),
            None => String::new(),
        };
        let mut turn = Turn::new(desk, &program, &program, Some(who));
        match turn.words_of_failure(person, &text) {
            Ok(think) => Ok(think),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => {
                desk.log(agent, &format!("No words for a failed case: {why}"))?;
                Ok(None)
            }
        }
    }

    /// Sends the words in the same way as an earlier message to the same person.
    fn tell_one(&self, desk: &Desk, agent: i64, message: i64, words: &str) -> Res<()> {
        let (program, kind) = (self.newest(), self.kind(agent)?);
        let who = Who {
            agent,
            kind: &kind,
            work: None,
            event: None,
            turn: next_turn(desk.tx)?,
        };
        let sent = desk.sent_inputs(message)?;
        if sent.is_empty() {
            // The person was forgotten meanwhile.
            return Ok(());
        }
        let (names, mut args): (Vec<_>, Vec<_>) = sent.into_iter().unzip();
        if let Some(text) = args.get_mut(1) {
            *text = Value::text(words);
        }
        let own = program
            .outside
            .actions
            .iter()
            .any(|a| a.name == "send")
            .then_some(&*names);
        let mut turn = Turn::new(desk, &program, &program, Some(who));
        match turn.send_plain(own, args) {
            Ok(_) => Ok(()),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => {
                desk.report(agent, &format!("Could not say that a case failed: {why}"))
            }
        }
    }
}
