//! Work that waits for an event in its middle.

use rusqlite::{OptionalExtension, params};

use super::{Desk, Res};
use crate::program::FIRST_SLOT;
use crate::store::Fault;
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;

pub const SCHEMA: &str = "
-- Which event paused work waits for. The work itself is `waiting`.
CREATE TABLE IF NOT EXISTS karta_waits (
  work INTEGER PRIMARY KEY, agent INTEGER NOT NULL, event TEXT NOT NULL,
  -- the condition, ready to run but for the event
  cond TEXT);
CREATE INDEX IF NOT EXISTS karta_waits_agent ON karta_waits(agent, event);
";

impl Desk<'_> {
    pub fn add_wait(&self, work: i64, agent: i64, event: &str, cond: Option<String>) -> Res<()> {
        self.tx
            .prepare_cached("INSERT OR REPLACE INTO karta_waits VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![work, agent, event, cond])?;
        Ok(())
    }

    /// Gives an event to the work that has waited for it the longest. Gives the one that took it.
    pub fn wake_for(&self, agent: i64, kind: &str, event: &str, value: &Value) -> Res<Option<i64>> {
        type Row = (i64, String, String, Option<i64>, String, Option<String>);
        let waits: Vec<Row> = self
            .tx
            .prepare_cached(
                "SELECT w.id, w.name, w.program, w.event, w.frame, k.cond
                 FROM karta_waits k JOIN karta_work w ON w.id = k.work
                 WHERE k.agent = ?1 AND k.event = ?2 AND w.state = 'waiting' ORDER BY w.id",
            )?
            .query_map(params![agent, event], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        for (work, name, hash, begun, frame, cond) in waits {
            if let Some(cond) = cond {
                let program = self.programs.get(self.tx, &hash)?;
                let who = Who {
                    agent,
                    kind,
                    work: Some(work),
                    event: begun,
                    turn: 0,
                };
                let mut cond = Frame::read(&cond)?;
                cond.set(FIRST_SLOT, value.clone());
                let mut turn = Turn::new(self, &program, self.newest, Some(who));
                match turn.test(&crate::program::Code::default(), &mut cond) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(Fault::Engine(e)) => return Err(e),
                    Err(Fault::Error(why)) => {
                        self.report(
                            agent,
                            &format!(
                                "The condition of a `wait` in `{name}` failed: {why}{}",
                                self.place()
                            ),
                        )?;
                        continue;
                    }
                }
            }
            self.drop_wait(work)?;
            self.resume(work, &frame, Value::some(value.clone()), "woken")?;
            self.settle(agent, &name)?;
            return Ok(Some(work));
        }
        Ok(None)
    }

    /// The time of a wait is over.
    pub fn end_wait(&self, work: i64) -> Res<()> {
        let frame: Option<String> = self
            .tx
            .prepare_cached(
                "SELECT w.frame FROM karta_waits k JOIN karta_work w ON w.id = k.work
                 WHERE k.work = ?1",
            )?
            .query_row([work], |r| r.get(0))
            .optional()?;
        if let Some(frame) = frame {
            self.drop_wait(work)?;
            self.resume(work, &frame, Value::variant("None", None), "woken")?;
        }
        self.tx
            .prepare_cached("UPDATE karta_work SET state = 'woken', until = NULL WHERE id = ?1")?
            .execute([work])?;
        Ok(())
    }

    pub fn drop_wait(&self, work: i64) -> Res<()> {
        self.tx
            .prepare_cached("DELETE FROM karta_waits WHERE work = ?1")?
            .execute([work])?;
        Ok(())
    }
}
