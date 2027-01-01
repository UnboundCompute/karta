//! Finds the agent an event is for, or makes it.

use rusqlite::{OptionalExtension, params};

use super::events::{Event, end_event};
use super::{Engine, Res};
use crate::ast::RouteKind;
use crate::program::{AgentDef, FIRST_SLOT, Program};
use crate::store::{Fault, json, unjson, write_report};
use crate::turn::{Frame, Turn};
use crate::value::Value;
use crate::work::Desk;

impl Engine {
    pub(super) fn route(&self, e: &Event) -> Res<()> {
        let program = self.newest();
        let hash = self.newest.borrow().0.clone();
        self.write("where an event goes", |desk| {
            let mut repeat = None;
            for def in &program.agents {
                for route in def.routes.iter().filter(|r| r.event == e.kind) {
                    match self.try_route(desk, &program, def, route, e)? {
                        Found::No => {}
                        Found::Repeat(agent, starter) => repeat = Some((agent, starter)),
                        Found::Agent(agent, created) => {
                            if created {
                                // An event that came too early may belong to this agent.
                                desk.tx.execute(
                                    "UPDATE karta_events SET stage = 'new' WHERE stage = 'held'",
                                    [],
                                )?;
                            }
                            desk.tx
                                .prepare_cached(
                                    "UPDATE karta_events SET stage = 'cases', agent = ?2, program = ?3
                                     WHERE seq = ?1",
                                )?
                                .execute(params![e.seq, agent, hash])?;
                            if let Some(Value::Text(text)) = e.payload.field("text") {
                                crate::ai::heard(desk, agent, &e.sender, text, e.seq)?;
                            }
                            return Ok(());
                        }
                    }
                }
            }
            if let Some((agent, starter)) = repeat {
                let text = format!("The event {} came again for an agent that is running", e.id);
                if starter == e.sender {
                    desk.log(agent, &text)?;
                } else {
                    desk.report(agent, &format!("{text}, from {}", e.sender))?;
                }
                return end_event(desk, e.seq, "repeat");
            }
            // It may still answer a question that an agent has put to this person.
            let stray = e.payload.field("text").is_some()
                && !e.sender.is_empty()
                && !desk.open_questions(&e.sender)?.is_empty();
            desk.tx
                .prepare_cached("UPDATE karta_events SET stage = ?2 WHERE seq = ?1")?
                .execute(params![e.seq, if stray { "stray" } else { "held" }])?;
            Ok(())
        })
    }

    fn try_route(
        &self,
        desk: &Desk,
        program: &Program,
        def: &AgentDef,
        route: &crate::program::Route,
        e: &Event,
    ) -> Res<Found> {
        let failed = |why: String| -> Res<Found> {
            let text = format!(
                "Could not tell if the event {} is for `{}`: {why}",
                e.id, def.name
            );
            write_report(desk.tx, desk.now, "", false, &text)?;
            Ok(Found::No)
        };
        let mut frame = Frame::new(route.key.slots, Value::Unit, Value::Unit);
        frame.set(FIRST_SLOT, e.payload.clone());
        let key = match Turn::new(desk, program, program, None).eval(&route.key, &mut frame) {
            Ok(k) => k,
            Err(Fault::Error(why)) => return failed(why),
            Err(Fault::Engine(e)) => return Err(e),
        };
        let alive: Option<(i64, String, String)> = desk
            .tx
            .prepare_cached(
                "SELECT id, start, starter FROM karta_agents WHERE kind = ?1 AND key = ?2",
            )?
            .query_row([&def.name, &json(&key)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if alive.is_none() && route.kind == RouteKind::Receives {
            return Ok(Found::No);
        }
        let start = match &alive {
            Some((_, start, _)) => unjson(start)?,
            None => e.payload.clone(),
        };
        let mut frame = Frame::new(route.cond.slots, key.clone(), start);
        frame.set(FIRST_SLOT, e.payload.clone());
        match Turn::new(desk, program, program, None).test(&route.cond, &mut frame) {
            Ok(true) => {}
            Ok(false) => return Ok(Found::No),
            Err(Fault::Error(why)) => return failed(why),
            Err(Fault::Engine(e)) => return Err(e),
        }
        Ok(match (alive, route.kind) {
            (Some((id, _, starter)), RouteKind::StartsOn) => Found::Repeat(id, starter),
            (Some((id, ..)), _) => Found::Agent(id, false),
            (None, _) => {
                desk.tx
                    .prepare_cached(
                        "INSERT INTO karta_agents (kind, key, start, starter, at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                    )?
                    .execute(params![
                        def.name,
                        json(&key),
                        json(&e.payload),
                        e.sender,
                        desk.now
                    ])?;
                Found::Agent(desk.tx.last_insert_rowid(), true)
            }
        })
    }
}

enum Found {
    No,
    /// The agent is running already, and this line only starts it.
    Repeat(i64, String),
    Agent(i64, bool),
}
