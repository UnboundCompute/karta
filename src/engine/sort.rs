//! What an incoming message belongs to.

use rusqlite::params;

use super::events::{Event, end_event};
use super::{Engine, Res};
use crate::program::{Case, FIRST_SLOT, Plan, Program, When};
use crate::store::{Fault, next_turn};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::Desk;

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
            desk.begin_flow(agent, &plan.name, e.seq, who.turn, &hash)?;
            desk.tx
                .prepare_cached("UPDATE karta_events SET handled = 1 WHERE seq = ?1")?
                .execute([e.seq])?;
            Ok(end_event(desk, e.seq, "case")?)
        });
        match result {
            Ok(()) => Ok(()),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => self.write("a failed case", |desk| {
                desk.report(
                    agent,
                    &format!("The `if` of the case on line {} failed: {why}", case.line),
                )?;
                next_case(desk, e.seq, place + 1)
            }),
        }
    }
}

/// Is this a message that the case names word by word.
fn says(plan: &Plan, message: &Value) -> bool {
    let When::Exact(words) = &plan.when else {
        return plan.when == When::If;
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
