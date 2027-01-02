//! Events from the moment they are saved until every `case` and `on` has seen them.

use std::sync::Arc;

use rusqlite::{OptionalExtension, params};

use super::gone::Piece;
use super::{Engine, Res};
use crate::adapters::Happened;
use crate::program::{FIRST_SLOT, Program};
use crate::records::forget::forgotten;
use crate::records::outside::{Key, Whose};
use crate::store::{EngineError, Fault, json, next_turn, unjson, write_report};
use crate::turn::{End, Frame, Turn, Who};
use crate::value::Value;
use crate::work::{Desk, Programs};

pub(super) struct Event {
    pub(super) seq: i64,
    pub(super) id: String,
    pub(super) kind: String,
    pub(super) sender: String,
    pub(super) payload: Value,
    pub(super) stage: String,
    pub(super) agent: Option<i64>,
    pub(super) program: Option<String>,
    pub(super) step: usize,
    pub(super) tries: i64,
    pub(super) handled: bool,
    pub(super) failed: bool,
    /// Where its case stands, if that was moved aside.
    pub(super) frame: Option<String>,
    /// The AI call that sorts it.
    pub(super) think: Option<i64>,
    /// The agent that it was told to by another one.
    pub(super) target: Option<String>,
}

impl Engine {
    pub(super) fn save_event(&self, e: &Happened) -> Res<bool> {
        let payload = json(&e.payload);
        self.write("an event", |desk| {
            let n = desk
                .tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO karta_events (id, kind, sender, payload, at, stage)
                     SELECT ?1, ?2, ?3, ?4, ?5, 'new'
                     WHERE NOT EXISTS (SELECT 1 FROM karta_events WHERE id = ?6)",
                )?
                .execute(params![
                    e.id,
                    e.kind,
                    e.sender,
                    payload,
                    desk.now,
                    forgotten(&e.id)
                ])?;
            if n > 0 {
                crate::ai::keep_all(desk.tx, &e.files)?;
            } else {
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
    /// An agent whose case was moved aside sees no later event before that case has ended.
    fn next_event(&self) -> Res<Option<Event>> {
        self.find_event(
            "stage IN ('new','cases','stray','deliver') AND seq > ?1 AND (agent IS NULL
               OR agent NOT IN (SELECT agent FROM karta_events WHERE stage = 'moved'))
             -- Nobody overtakes a message that the AI still sorts
             AND NOT EXISTS (
               SELECT 1 FROM karta_events s JOIN karta_thinks t ON t.id = s.think
               WHERE s.stage IN ('cases','stray') AND s.seq <= karta_events.seq
                 AND t.state IN ('asked','tools')
                 AND (s.agent = karta_events.agent OR s.sender = karta_events.sender))",
            0,
        )
    }

    /// Goes on with a case that was moved aside. Each of them gets its turn.
    pub(super) fn step_moved_case(&self) -> Res<bool> {
        let find = |after| self.find_event("stage = 'moved' AND seq > ?1", after);
        let found = match find(self.last_case.get())? {
            None => find(0)?,
            found => found,
        };
        let Some(e) = found else { return Ok(false) };
        self.last_case.set(e.seq);
        let key = Key::new("moved case", e.seq);
        self.apart(
            &key,
            || self.whose(&e),
            || self.or_end(self.run_case(&e), Piece::Event(e.seq)),
        )?;
        Ok(true)
    }

    fn find_event(&self, which: &str, after: i64) -> Res<Option<Event>> {
        let asked = params![
            after,
            self.outside.resting_agents(),
            self.outside.resting_senders(),
            self.outside.resting("event")
        ];
        let row = self
            .conn
            .prepare_cached(&format!(
                "SELECT seq, id, kind, sender, payload, stage, agent, program, step, tries,
                        handled, failed, frame, think, target
                 FROM karta_events WHERE {which}
                   -- Nothing overtakes a step of the same agent or person that waits
                   AND (?2 IS NULL OR agent IS NULL OR agent NOT IN (SELECT value FROM json_each(?2)))
                   AND (?3 IS NULL OR sender NOT IN (SELECT value FROM json_each(?3)))
                   AND (?4 IS NULL OR seq NOT IN (SELECT value FROM json_each(?4)))
                 ORDER BY seq LIMIT 1"
            ))?
            .query_row(asked, |r| {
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
                        frame: r.get(12)?,
                        think: r.get(13)?,
                        target: r.get(14)?,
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
        let run = || match e.stage.as_str() {
            "new" => match &e.target {
                Some(target) => self.route_told(&e, target),
                None => self.route(&e),
            },
            "cases" => self.run_case(&e),
            "stray" => self.sort(&e),
            _ => self.deliver(&e),
        };
        self.apart(
            &Key::new("event", e.seq),
            || self.whose(&e),
            || self.or_end(run(), Piece::Event(e.seq)),
        )?;
        Ok(true)
    }

    /// While this event waits, nothing of its agent goes on. If nobody knows yet which agent
    /// that is, it may be any that has heard its sender.
    fn whose(&self, e: &Event) -> Res<Whose> {
        let agents = match e.agent {
            Some(agent) => vec![agent],
            None if e.sender.is_empty() => Vec::new(),
            None => self
                .conn
                .prepare_cached(
                    "SELECT DISTINCT agent FROM karta_events WHERE sender = ?1 AND agent IS NOT NULL",
                )?
                .query_map([&e.sender], |r| r.get(0))?
                .collect::<Result<_, _>>()?,
        };
        let sender = e.sender.clone();
        Ok(Whose { agents, sender })
    }

    /// The program an event was found an agent with. All its cases come from that one.
    pub(super) fn bound(&self, e: &Event) -> Res<(Arc<Program>, i64)> {
        match (&e.program, e.agent) {
            (Some(p), Some(a)) => Ok((self.library.get(&self.conn, p)?, a)),
            _ => Err(EngineError::Other(
                "a saved event has lost its agent".into(),
            )),
        }
    }

    pub(super) fn frame(&self, desk: &Desk, agent: i64, slots: usize, event: &Value) -> Res<Frame> {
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
        if e.step == 0 && e.frame.is_none() && self.names_its_question(e)? {
            return self.sort(e);
        }
        let (program, agent) = self.bound(e)?;
        let kind = self.kind(agent)?;
        let cases = program.agent(&kind).map_or(&[][..], |a| &a.cases);
        if e.stage == "cases" && self.try_inner(e, (&program, &kind, agent))? {
            return Ok(());
        }
        let first = |c: &crate::program::Case| {
            c.plan
                .as_ref()
                .is_none_or(crate::program::Plan::needs_no_ai)
        };
        let next = cases
            .iter()
            .enumerate()
            .skip(e.step)
            .find(|(_, c)| c.event == e.kind && first(c));
        let Some((place, case)) = next else {
            return self.sort(e);
        };
        if let Some(plan) = &case.plan {
            return self.try_case(e, (&program, &kind, agent), (place, case, plan));
        }
        let newest = self.newest();
        let saved = e.frame.as_deref().map(Frame::read).transpose()?;
        let open = saved
            .as_ref()
            .and_then(Frame::open)
            .map(|o| (o.turn, o.changes));
        let result = self.write("a case", |desk| -> Result<(), Fault> {
            let who = Who {
                agent,
                kind: &kind,
                work: None,
                event: Some(e.seq),
                turn: match open {
                    Some((turn, _)) => turn,
                    None => next_turn(desk.tx)?,
                },
            };
            let mut frame = match saved {
                Some(f) => f,
                None => self.frame(desk, agent, case.code.slots, &e.payload)?,
            };
            let mut turn = Turn::new(desk, &program, &newest, Some(who));
            let bytes = e.frame.as_ref().map_or(0, String::len);
            if turn.run_part(&case.code, &mut frame, bytes)? == End::Moved {
                let frame = turn.save(&frame)?;
                desk.tx
                    .prepare_cached(
                        "UPDATE karta_events SET stage = 'moved', step = ?2, frame = ?3 WHERE seq = ?1",
                    )?
                    .execute(params![e.seq, place, frame])?;
                return Ok(());
            }
            self.case_ended(desk, e.seq)?;
            desk.tx
                .prepare_cached(
                    "UPDATE karta_events SET step = ?2, tries = 0, handled = handled OR ?3 WHERE seq = ?1",
                )?
                .execute(params![e.seq, place + 1, turn.handled])?;
            self.settle_all(desk, agent, turn.touched)?;
            if turn.handled {
                // No other case or `on` sees it, and it answers no question.
                let outcome = if e.failed { "failed" } else { "handled" };
                end_event(desk, e.seq, outcome)?;
            }
            Ok(())
        });
        let undo = |desk: &Desk| -> Res<()> {
            if let Some((_, changes)) = open {
                let stopped = desk.take_back(agent, -e.seq, changes)?;
                self.settle_all(desk, agent, stopped)?;
                self.case_ended(desk, e.seq)?;
            }
            Ok(())
        };
        match result {
            Ok(()) => Ok(()),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(_)) if e.tries == 0 => {
                self.write("a second try of a case", |desk| {
                    undo(desk)?;
                    desk.tx
                        .prepare_cached("UPDATE karta_events SET step = ?2, tries = 1 WHERE seq = ?1")?
                        .execute(params![e.seq, place])?;
                    Ok(())
                })
            }
            Err(Fault::Error(why)) => self.write("a failed case", |desk| {
                let at = desk.place();
                undo(desk)?;
                desk.report(
                    agent,
                    &format!(
                        "The case on line {} failed for the event {}, which was not passed on: {why}{at}",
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

    /// A case that was moved aside is over, and the event goes on as usual.
    fn case_ended(&self, desk: &Desk, seq: i64) -> Res<()> {
        desk.tx
            .prepare_cached(
                "UPDATE karta_events SET stage = 'cases', frame = NULL WHERE seq = ?1 AND stage = 'moved'",
            )?
            .execute([seq])?;
        Ok(())
    }
}

pub(super) fn end_event(desk: &Desk, seq: i64, outcome: &str) -> Res<()> {
    desk.tx
        .prepare_cached("UPDATE karta_events SET stage = 'done', outcome = ?2 WHERE seq = ?1")?
        .execute(params![seq, outcome])?;
    desk.tx
        .prepare_cached("UPDATE karta_asks SET look = 1 WHERE event = ?1 AND to_agent IS NOT NULL")?
        .execute([seq])?;
    Ok(())
}
