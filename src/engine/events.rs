//! Events from the moment they are saved until every `case` and `on` has seen them.

use std::sync::Arc;

use rusqlite::{OptionalExtension, params};

use super::{Engine, Res};
use crate::adapters::Incoming;
use crate::ast::Policy;
use crate::program::{FIRST_SLOT, Program};
use crate::records::forget::forgotten;
use crate::store::{EngineError, Fault, json, next_turn, unjson, write_report};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::{Desk, Programs};

pub(super) struct Event {
    pub(super) seq: i64,
    pub(super) id: String,
    pub(super) kind: String,
    pub(super) sender: String,
    pub(super) payload: Value,
    stage: String,
    agent: Option<i64>,
    program: Option<String>,
    step: usize,
    tries: i64,
    handled: bool,
    failed: bool,
}

impl Engine {
    pub(super) fn save_event(&self, e: &Incoming) -> Res<bool> {
        let payload = json(&Value::Record(vec![
            ("id".into(), Value::Id(e.id.clone())),
            ("from".into(), Value::Person(e.from.clone())),
            ("text".into(), Value::Text(e.text.clone())),
        ]));
        self.write("an event", |desk| {
            let n = desk
                .tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO karta_events (id, kind, sender, payload, at, stage)
                     SELECT ?1, 'Message', ?2, ?3, ?4, 'new'
                     WHERE NOT EXISTS (SELECT 1 FROM karta_events WHERE id = ?5)",
                )?
                .execute(params![e.id, e.from, payload, desk.now, forgotten(&e.id)])?;
            if n == 0 {
                let old: Option<String> = desk
                    .tx
                    .prepare_cached("SELECT payload FROM karta_events WHERE id = ?1")?
                    .query_row([&e.id], |r| r.get(0))
                    .optional()?;
                let Some(old) = old else {
                    // Its sender was forgotten, so nothing is written about it either.
                    return Ok(false);
                };
                // The first one stands. Two different events with one ID mean that the
                // service or its adapter is wrong, and someone should know.
                let text = format!("The event {} came again and was ignored", e.id);
                if old == payload {
                    write_report(desk.tx, desk.now, "", true, &text)?;
                } else {
                    let text = format!("{text}, with other content");
                    write_report(desk.tx, desk.now, "", false, &text)?;
                }
            }
            Ok(n > 0)
        })
    }

    pub(super) fn has_event(&self) -> Res<bool> {
        Ok(self.next_event()?.is_some())
    }

    /// The oldest event that is not finished. Strictly in the order they were saved.
    fn next_event(&self) -> Res<Option<Event>> {
        let row = self
            .conn
            .prepare_cached(
                "SELECT seq, id, kind, sender, payload, stage, agent, program, step, tries,
                        handled, failed
                 FROM karta_events WHERE stage IN ('new','cases','deliver') ORDER BY seq LIMIT 1",
            )?
            .query_row([], |r| {
                let payload: String = r.get(4)?;
                Ok((
                    Event {
                        seq: r.get(0)?,
                        id: r.get(1)?,
                        kind: r.get(2)?,
                        sender: r.get(3)?,
                        payload: Value::Unit,
                        stage: r.get(5)?,
                        agent: r.get(6)?,
                        program: r.get(7)?,
                        step: r.get(8)?,
                        tries: r.get(9)?,
                        handled: r.get(10)?,
                        failed: r.get(11)?,
                    },
                    payload,
                ))
            })
            .optional()?;
        let Some((mut e, payload)) = row else {
            return Ok(None);
        };
        e.payload = unjson(&payload)?;
        Ok(Some(e))
    }

    pub(super) fn step_event(&self) -> Res<bool> {
        let Some(e) = self.next_event()? else {
            return Ok(false);
        };
        match e.stage.as_str() {
            "new" => self.route(&e)?,
            "cases" => self.run_case(&e)?,
            _ => self.deliver(&e)?,
        }
        Ok(true)
    }

    /// The program an event was found an agent with. All its cases come from that one.
    fn bound(&self, e: &Event) -> Res<(Arc<Program>, i64)> {
        match (&e.program, e.agent) {
            (Some(p), Some(a)) => Ok((self.library.get(&self.conn, p)?, a)),
            _ => Err(EngineError::Other(
                "a saved event has lost its agent".into(),
            )),
        }
    }

    fn frame(&self, desk: &Desk, agent: i64, slots: usize, event: &Value) -> Res<Frame> {
        let (key, start): (String, String) = desk
            .tx
            .prepare_cached("SELECT key, start FROM karta_agents WHERE id = ?1")?
            .query_row([agent], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut frame = Frame::new(slots, unjson(&key)?, unjson(&start)?);
        frame.set(FIRST_SLOT, event.clone());
        Ok(frame)
    }

    pub(super) fn kind(&self, agent: i64) -> Res<String> {
        Ok(self
            .conn
            .prepare_cached("SELECT kind FROM karta_agents WHERE id = ?1")?
            .query_row([agent], |r| r.get(0))?)
    }

    /// Runs the next case for the event, as a turn of its own.
    fn run_case(&self, e: &Event) -> Res<()> {
        let (program, agent) = self.bound(e)?;
        let kind = self.kind(agent)?;
        let cases = program.agent(&kind).map_or(&[][..], |a| &a.cases);
        let next = cases
            .iter()
            .enumerate()
            .skip(e.step)
            .find(|(_, c)| c.event == e.kind);
        let Some((place, case)) = next else {
            return self.write("the end of the cases", |desk| {
                desk.tx
                    .prepare_cached("UPDATE karta_events SET stage = 'deliver' WHERE seq = ?1")?
                    .execute([e.seq])?;
                Ok(())
            });
        };
        let newest = self.newest();
        let result = self.write("a case", |desk| -> Result<(), Fault> {
            let who = Who {
                agent,
                kind: &kind,
                work: None,
                event: Some(e.seq),
                turn: next_turn(desk.tx)?,
            };
            let mut frame = self.frame(desk, agent, case.code.slots, &e.payload)?;
            let mut turn = Turn::new(desk, &program, &newest, Some(who));
            turn.run(&case.code, &mut frame)?;
            desk.tx
                .prepare_cached(
                    "UPDATE karta_events SET step = ?2, tries = 0, handled = handled OR ?3 WHERE seq = ?1",
                )?
                .execute(params![e.seq, place + 1, turn.handled])?;
            self.settle_all(desk, agent, turn.touched)?;
            Ok(())
        });
        match result {
            Ok(()) => Ok(()),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(_)) if e.tries == 0 => {
                self.write("a second try of a case", |desk| {
                    desk.tx
                        .prepare_cached("UPDATE karta_events SET step = ?2, tries = 1 WHERE seq = ?1")?
                        .execute(params![e.seq, place])?;
                    Ok(())
                })
            }
            Err(Fault::Error(why)) => self.write("a failed case", |desk| {
                desk.report(
                    agent,
                    &format!(
                        "The case on line {} failed for the event {}, which was not passed on: {why}",
                        case.line, e.id
                    ),
                )?;
                desk.tx
                    .prepare_cached(
                        "UPDATE karta_events SET step = ?2, tries = 0, failed = 1 WHERE seq = ?1",
                    )?
                    .execute(params![e.seq, place + 1])?;
                Ok(())
            }),
        }
    }

    /// Queues work for the first `on` that fits.
    fn deliver(&self, e: &Event) -> Res<()> {
        let (program, agent) = self.bound(e)?;
        let kind = self.kind(agent)?;
        let hash = e.program.clone().unwrap_or_default();
        self.write("a delivery", |desk| {
            if e.failed {
                return end_event(desk, e.seq, "failed");
            }
            if e.handled {
                return end_event(desk, e.seq, "handled");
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
                    let mut turn = Turn::new(desk, &program, &program, Some(who));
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
                            &format!("The event {} could not be delivered: {why}", e.id),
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

pub(super) fn end_event(desk: &Desk, seq: i64, outcome: &str) -> Res<()> {
    desk.tx
        .prepare_cached("UPDATE karta_events SET stage = 'done', outcome = ?2 WHERE seq = ?1")?
        .execute(params![seq, outcome])?;
    Ok(())
}
