//! Makes the moves that the AI has chosen, each in a transaction of its own. They are saved
//! before that in an earlier group, so after a crash the same ones go on, and none is made
//! twice.

use rusqlite::params;

use super::gone::Piece;
use super::{Engine, Res};
use crate::ai::{Chosen, next_move};
use crate::records::outside::{Key, Whose};
use crate::store::Fault;

impl Engine {
    pub(super) fn step_move(&self) -> Res<bool> {
        let Some(c) = next_move(&self.conn, self.outside.resting_agents())? else {
            return Ok(false);
        };
        self.apart(
            &Key::new("move", c.id),
            || Ok(Whose::of(c.agent)),
            || self.or_end(self.make_move(&c), Piece::Think(c.think)),
        )?;
        Ok(true)
    }

    fn make_move(&self, c: &Chosen) -> Res<()> {
        let newest = self.newest();
        let result = self.write("a move", |desk| -> Result<(), Fault> {
            let Some(ready) = desk.ready_move(c)? else {
                return Err(Fault::Error("This cannot be done any more".into()));
            };
            let ran = desk.run_move(&ready.message, &ready.act, &ready.input)?;
            if let Some(outcome) = ran.outcome {
                // A case that was quick may have passed the message on already.
                desk.tx
                    .prepare_cached(
                        "UPDATE karta_events SET handled = 1, outcome = ?2
                         WHERE seq = ?1 AND stage <> 'deliver'",
                    )?
                    .execute(params![ready.message.event, outcome])?;
            }
            Ok(desk.end_move(&newest, c, Ok(ran))?)
        });
        match result {
            Ok(()) => {}
            Err(Fault::Engine(e)) => return Err(e),
            Err(Fault::Error(why)) => {
                self.write("a refused move", |desk| {
                    desk.end_move(&newest, c, Err(why.clone()))
                })?;
            }
        }
        if let Some(work) = c.work {
            // The text goes out before the cases that were started say something.
            self.last_work.set(work - 1);
        }
        Ok(())
    }
}
