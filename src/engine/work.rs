//! Runs the work that is ready, one turn at a time.

use rusqlite::{OptionalExtension, params};

use super::flow::FlowWork;
use super::gone::Piece;
use super::{Engine, Res};
use crate::program::Code;
use crate::records::outside::{Key, Whose};
use crate::store::{Fault, next_turn};
use crate::turn::{End, Frame, Turn, Who, WorkRef};
use crate::value::Value;
use crate::work::{Desk, Programs};

/// Work with its agent, name, code, saved place, event, parent and flow, if it is a `cleanup`,
/// and if other work may still take back what it does.
type Row = (
    i64,
    i64,
    String,
    bool,
    usize,
    String,
    String,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    bool,
    bool,
);

impl Engine {
    pub(super) fn step_work(&self) -> Res<bool> {
        let (aside, ready) = self.outside.aside("work");
        let find = |after: i64| -> Res<Option<Row>> {
            Ok(self
                .conn
                .prepare_cached(
                    "SELECT id, agent, name, is_on, place, program, frame, event, parent, flow,
                            cleanup IS 1, kept_by IS NOT NULL
                     FROM karta_work w
                     WHERE state IN ('ready','moved') AND id > ?1
                       AND (flow IS NULL OR parent IS NOT NULL OR cleanup IS 1
                         OR flow IN (SELECT id FROM karta_flows WHERE state IN ('open','reverted','cancelled','closed')))
                       -- Nothing else of an agent runs in the middle of a turn, except cases
                       AND agent NOT IN (SELECT agent FROM karta_events WHERE stage = 'moved')
                       -- Nor anything later while a turn waits for another database
                       AND (?2 IS NULL OR agent NOT IN (SELECT value FROM json_each(?2))
                         OR id IN (SELECT value FROM json_each(?3)))
                       AND (state = 'moved'
                         OR NOT EXISTS (SELECT 1 FROM karta_work m INDEXED BY karta_work_moved
                                        WHERE m.agent = w.agent AND m.state = 'moved'))
                     ORDER BY id LIMIT 1",
                )?
                .query_row(params![after, aside, ready], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                        r.get(10)?,
                        r.get(11)?,
                    ))
                })
                .optional()?)
        };
        let row = match find(self.last_work.get())? {
            None => find(0)?,
            found => found,
        };
        let Some(row) = row else { return Ok(false) };
        let (id, agent) = (row.0, row.1);
        self.last_work.set(id);
        let whose = || Ok(Whose::of(agent));
        self.apart(&Key::new("work", id), whose, || {
            self.or_end(self.run_work(row), Piece::Work(id))
        })?;
        Ok(true)
    }

    fn run_work(&self, row: Row) -> Res<()> {
        let (id, agent, name, is_on, place, hash, frame, event, parent, flow, cleanup, kept) = row;
        if let (Some(flow), None, false) = (flow, parent, cleanup) {
            return self.step_flow(FlowWork {
                id,
                agent,
                name,
                hash,
                frame,
                event,
                flow,
            });
        }
        let program = self.library.get(&self.conn, &hash)?;
        let newest = self.newest();
        let kind = self.kind(agent)?;
        let none = Code::default();
        let code = match parent {
            // A branch runs a function, which the frame knows.
            Some(_) => &none,
            None if cleanup => WorkRef { is_on, place }
                .cleanup(&program, &kind, flow.is_some())
                .unwrap_or(&none),
            None => WorkRef { is_on, place }.code(&program, &kind)?,
        };
        let bytes = frame.len();
        let mut frame = Frame::read(&frame)?;
        if frame.is_ending() {
            return self.tell_next(
                &FlowWork {
                    id,
                    agent,
                    name,
                    hash,
                    frame: String::new(),
                    event,
                    flow: -id,
                },
                frame,
            );
        }
        let whole = frame.whole;
        frame.keep = kept || parent.is_some() || whole;
        let earlier = whole && frame.has_changed();
        let open = frame.open().map(|o| o.turn);
        let undo = frame.undo_from();
        let result = self.write("a turn", |desk| -> Result<(), Fault> {
            let who = Who {
                agent,
                kind: &kind,
                work: Some(id),
                event,
                turn: match open {
                    Some(turn) => turn,
                    None => next_turn(desk.tx)?,
                },
            };
            let mut turn = Turn::new(desk, &program, &newest, Some(who));
            let end = turn.run_part(code, &mut frame, bytes)?;
            if parent.is_some() && matches!(end, End::Done | End::Cancelled) {
                let result = match end {
                    End::Done => Value::variant("Done", Some(frame.result())),
                    _ => failed("It was cancelled"),
                };
                desk.end_branch(id, agent, &result)?;
                turn.touched.push(name.clone());
                return Ok(self.settle_all(desk, agent, turn.touched)?);
            }
            if whole && end == End::Done && frame.has_changed() {
                desk.let_go(-id, None)?;
            }
            let frame = match end {
                End::Cancelled | End::Done => None,
                _ => Some(turn.save(&frame)?),
            };
            self.pause_work(desk, id, &end, frame)?;
            if matches!(end, End::Done | End::Cancelled) {
                desk.clean_up(id)?;
            }
            turn.touched.push(name.clone());
            let mut touched = turn.touched;
            if whole && end == End::Cancelled {
                touched.extend(desk.take_back_whole(agent, id)?);
                self.tell_of_work(desk, agent, id)?;
            }
            if let End::Given(result) = end {
                desk.end_call(&newest, id, result)?;
            }
            Ok(self.settle_all(desk, agent, touched)?)
        });
        match result {
            Ok(()) => Ok(()),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => self.write("a failed turn", |desk| {
                let at = desk.place();
                desk.close_questions(id, None)?;
                if let Some(changes) = undo {
                    let stopped = match whole {
                        true => desk.take_back_whole(agent, id)?,
                        false => desk.take_back(agent, id, changes)?,
                    };
                    self.settle_all(desk, agent, stopped)?;
                }
                if parent.is_some() {
                    return desk.end_branch(id, agent, &failed(&why));
                }
                if !desk.belongs(id)? {
                    desk.forget(id)?;
                }
                desk.drop_thinks(id)?;
                desk.tx
                    .prepare_cached(
                        "UPDATE karta_work SET state = 'failed', frame = NULL WHERE id = ?1",
                    )?
                    .execute([id])?;
                desk.clean_up(id)?;
                if whole {
                    self.tell_of_work(desk, agent, id)?;
                }
                desk.settle(agent, &name)?;
                let what = if cleanup { "cleanup of" } else { "work" };
                let back = match earlier {
                    true => ". What it had done was taken back",
                    false => "",
                };
                desk.report(
                    agent,
                    &format!("The {what} `{name}` stopped: {why}{at}{back}"),
                )
            }),
        }
    }

    /// Saves what work waits for, or how it ended.
    pub(super) fn pause_work(
        &self,
        desk: &Desk,
        id: i64,
        end: &End,
        frame: Option<String>,
    ) -> Res<()> {
        let (state, until, think, action) = match end {
            End::Cancelled => ("cancelled", None, None, None),
            End::Done => ("done", None, None, None),
            End::Again => ("ready", None, None, None),
            End::Moved => ("moved", None, None, None),
            // The AI call that it waits for goes on.
            End::Given(_) => ("thinking", None, None, None),
            End::Branches => ("branching", None, None, None),
            End::Think(t) => ("thinking", None, Some(*t), None),
            End::Act(a) => ("acting", None, None, Some(*a)),
            End::Ask(_) => ("asking", None, None, None),
            End::Wait(ms) => {
                let until = ms.map(|ms| desk.now.saturating_add(ms));
                ("waiting", until, None, None)
            }
        };
        desk.tx
            .prepare_cached(
                "UPDATE karta_work SET state = ?2, frame = ?3, until = ?4, think = ?5, action = ?6,
                                 turns = turns + 1 WHERE id = ?1",
            )?
            .execute(params![id, state, frame, until, think, action])?;
        if *end == End::Cancelled {
            desk.drop_thinks(id)?;
        }
        match end {
            End::Ask(question) => desk.close_questions(id, Some(*question))?,
            End::Done | End::Cancelled => desk.close_questions(id, None)?,
            _ => {}
        }
        Ok(())
    }
}

fn failed(why: &str) -> Value {
    Value::variant("Failed", Some(Value::text(why)))
}
