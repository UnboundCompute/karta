//! Giving an event to the work that waits for it.

use super::events::{Event, end_event};
use super::{Engine, Res};
use crate::ast::Policy;
use crate::store::{Fault, json, next_turn};
use crate::turn::{Turn, Who};
use crate::work::Desk;
use rusqlite::params;

impl Engine {
    /// Queues work for the first `on` that fits.
    pub(super) fn deliver(&self, e: &Event) -> Res<()> {
        let (program, agent) = self.bound(e)?;
        let kind = self.kind(agent)?;
        let newest = self.newest();
        let hash = e.program.clone().unwrap_or_default();
        self.write("a delivery", |desk| {
            if e.failed {
                return end_event(desk, e.seq, "failed");
            }
            if e.handled {
                return end_event(desk, e.seq, "handled");
            }
            if let Some(work) = desk.wake_for(agent, &kind, &e.kind, &e.payload)? {
                desk.ask_taken(e.seq, work)?;
                return end_event(desk, e.seq, "delivered");
            }
            let who = Who {
                agent,
                kind: &kind,
                work: None,
                event: Some(e.seq),
                turn: next_turn(desk.tx)?,
            };
            let ons = program.agent(&kind).map_or(&[][..], |a| &a.ons);
            for (place, on) in ons.iter().enumerate().filter(|(_, o)| o.event == e.kind) {
                let found = || -> Result<Option<String>, Fault> {
                    let mut turn = Turn::new(desk, &program, &newest, Some(who));
                    let mut frame = self.frame(desk, agent, on.cond.slots, &e.payload)?;
                    if !turn.test(&on.cond, &mut frame)? {
                        return Ok(None);
                    }
                    let Some(key) = &on.key else {
                        return Ok(Some(on.name.clone()));
                    };
                    let mut frame = self.frame(desk, agent, key.slots, &e.payload)?;
                    let key = turn.eval(key, &mut frame)?;
                    Ok(Some(format!("{}({})", on.name, key.show())))
                };
                let name = match found() {
                    Ok(Some(name)) => name,
                    Ok(None) => continue,
                    Err(Fault::Engine(e)) => return Err(e),
                    Err(Fault::Error(why)) => {
                        desk.report(
                            agent,
                            &format!(
                                "The event {} could not be delivered: {why}{}",
                                e.id,
                                desk.place()
                            ),
                        )?;
                        return end_event(desk, e.seq, "failed");
                    }
                };
                desk.tx
                    .prepare_cached(
                        "INSERT INTO karta_work (agent, name, base, is_on, place, policy, program,
                                           state, event, turn, by_case, inputs)
                         VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, 'queued', ?7, ?8, 0, ?9)",
                    )?
                    .execute(params![
                        agent,
                        name,
                        on.name,
                        place,
                        match on.policy {
                            Policy::Queue => "Queue",
                            Policy::Merge => "Merge",
                            Policy::Interrupt => "Interrupt",
                        },
                        hash,
                        e.seq,
                        who.turn,
                        json(&[&e.payload])
                    ])?;
                desk.settle(agent, &name)?;
                return end_event(desk, e.seq, "delivered");
            }
            desk.log(agent, &format!("Nothing took the event {}", e.id))?;
            end_event(desk, e.seq, "not taken")
        })
    }

    pub(super) fn settle_all(&self, desk: &Desk, agent: i64, mut names: Vec<String>) -> Res<()> {
        names.sort();
        names.dedup();
        for n in names {
            desk.settle(agent, &n)?;
        }
        Ok(())
    }
}
