//! Runs the work that is ready, one turn at a time.

use rusqlite::{OptionalExtension, params};

use super::{Engine, Res};
use crate::store::{Fault, next_turn, unjson};
use crate::turn::{End, Frame, Turn, Who, WorkRef};
use crate::work::Programs;

impl Engine {
    pub(super) fn step_work(&self) -> Res<bool> {
        type Row = (i64, i64, String, bool, usize, String, String, Option<i64>);
        let find = |after: i64| -> Res<Option<Row>> {
            Ok(self
                .conn
                .prepare_cached(
                    "SELECT id, agent, name, is_on, place, program, frame, event FROM work
                     WHERE state = 'ready' AND id > ?1 ORDER BY id LIMIT 1",
                )?
                .query_row([after], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                })
                .optional()?)
        };
        let row = match find(self.last_work.get())? {
            None => find(0)?,
            found => found,
        };
        let Some((id, agent, name, is_on, place, hash, frame, event)) = row else {
            return Ok(false);
        };
        self.last_work.set(id);
        let program = self.library.get(&self.conn, &hash)?;
        let newest = self.newest();
        let kind = self.kind(agent)?;
        let code = WorkRef { is_on, place }.code(&program, &kind)?;
        let result = self.write("a turn", |desk| -> Result<(), Fault> {
            let who = Who {
                agent,
                kind: &kind,
                work: Some(id),
                event,
                turn: next_turn(desk.tx)?,
            };
            let mut frame: Frame = unjson(&frame)?;
            let mut turn = Turn::new(desk, &program, &newest, Some(who));
            let end = turn.run(code, &mut frame)?;
            let (state, until, think, action) = match end {
                End::Cancelled => ("cancelled", None, None, None),
                End::Done => ("done", None, None, None),
                End::Again => ("ready", None, None, None),
                End::Think(t) => ("thinking", None, Some(t), None),
                End::Act(a) => ("acting", None, None, Some(a)),
                End::Wait(ms) => ("waiting", Some(desk.now.saturating_add(ms)), None, None),
            };
            let mut last = frame;
            let frame = match end {
                End::Cancelled | End::Done => None,
                _ => Some(turn.save(&last)?),
            };
            desk.tx
                .prepare_cached(
                    "UPDATE work SET state = ?2, frame = ?3, until = ?4, think = ?5, action = ?6,
                                     turns = turns + 1 WHERE id = ?1",
                )?
                .execute(params![id, state, frame, until, think, action])?;
            turn.touched.push(name.clone());
            self.settle_all(desk, agent, turn.touched)?;
            let result = match end {
                End::Done => Ok(last.result()),
                End::Cancelled => Err("The tool was stopped".into()),
                _ => return Ok(()),
            };
            desk.end_call(&newest, id, result)?;
            Ok(())
        });
        match result {
            Ok(()) => {}
            Err(Fault::Engine(e)) => return Err(e),
            Err(Fault::Error(why)) => self.write("a failed turn", |desk| {
                desk.tx
                    .prepare_cached("UPDATE work SET state = 'failed', frame = NULL WHERE id = ?1")?
                    .execute([id])?;
                desk.settle(agent, &name)?;
                // The AI is told about a tool that failed, and decides what follows.
                let text = format!("The work `{name}` stopped: {why}");
                if desk.end_call(&newest, id, Err(why))? {
                    desk.log(agent, &text)
                } else {
                    desk.report(agent, &text)
                }
            })?,
        }
        Ok(true)
    }
}
