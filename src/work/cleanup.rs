//! `cleanup`: what must happen after work, however it ended.

use rusqlite::{OptionalExtension, params};

use super::{Desk, Res};
use crate::program::{Case, FIRST_SLOT, Program};
use crate::store::{json, unjson};
use crate::turn::{Frame, WorkRef};
use crate::value::Value;

/// What `karta_work.cleanup` says of a row.
const IS_CLEANUP: i64 = 1;
const HAS_CLEANED: i64 = 2;

impl Desk<'_> {
    /// Queues the `cleanup` of work that has ended, before anything else of its name. Called
    /// in the transaction that ends the work, so neither is saved without the other. Calling
    /// it again changes nothing.
    pub fn clean_up(&self, id: i64) -> Res<()> {
        struct Ended {
            agent: i64,
            is_on: bool,
            place: usize,
            program: String,
            inputs: String,
            flow: Option<i64>,
        }
        let ended: Option<Ended> = self
            .tx
            .prepare_cached(
                "SELECT agent, is_on, place, program, inputs, flow FROM karta_work
                 WHERE id = ?1 AND parent IS NULL AND cleanup IS NULL",
            )?
            .query_row([id], |r| {
                Ok(Ended {
                    agent: r.get(0)?,
                    is_on: r.get(1)?,
                    place: r.get(2)?,
                    program: r.get(3)?,
                    inputs: r.get(4)?,
                    flow: r.get(5)?,
                })
            })
            .optional()?;
        let Some(mut w) = ended else { return Ok(()) };
        let program = self.programs.get(self.tx, &w.program)?;
        let (kind, key, start): (String, String, String) = self
            .tx
            .prepare_cached("SELECT kind, key, start FROM karta_agents WHERE id = ?1")?
            .query_row([w.agent], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        if let Some(flow) = w.flow {
            let Some((place, event)) = self.of_case(flow, &program, &kind)? else {
                return Ok(());
            };
            (w.place, w.inputs) = (place, format!("[{event}]"));
        }
        let code = WorkRef {
            is_on: w.is_on,
            place: w.place,
        };
        let Some(code) = code.cleanup(&program, &kind, w.flow.is_some()) else {
            return Ok(());
        };
        let mut frame = Frame::new(code.slots, unjson(&key)?, unjson(&start)?);
        for (i, v) in unjson::<Vec<Value>>(&w.inputs)?.into_iter().enumerate() {
            frame.set(FIRST_SLOT + i, v);
        }
        self.tx
            .prepare_cached("UPDATE karta_work SET cleanup = ?2 WHERE id = ?1")?
            .execute([id, HAS_CLEANED])?;
        self.tx
            .prepare_cached(
                "INSERT INTO karta_work (agent, name, base, is_on, place, policy, program, state,
                                         event, turn, by_case, inputs, frame, cleanup, flow)
                 SELECT agent, name, base, is_on, ?4, 'Queue', program, 'woken',
                        event, turn, by_case, ?5, ?2, ?3, flow
                 FROM karta_work WHERE id = ?1",
            )?
            .execute(params![id, json(&frame), IS_CLEANUP, w.place, w.inputs])?;
        Ok(())
    }

    /// Where the case of a flow stands in this program, and its message.
    fn of_case(&self, flow: i64, program: &Program, kind: &str) -> Res<Option<(usize, String)>> {
        let (name, event): (String, String) = self
            .tx
            .prepare_cached(
                "SELECT f.name, e.payload FROM karta_flows f JOIN karta_events e ON e.seq = f.event
                 WHERE f.id = ?1",
            )?
            .query_row([flow], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let cases = program.agent(kind).map_or(&[][..], |a| &a.cases);
        let is_it = |c: &Case| c.plan.as_ref().is_some_and(|p| p.name == name);
        Ok(cases.iter().position(is_it).map(|i| (i, event)))
    }
}
