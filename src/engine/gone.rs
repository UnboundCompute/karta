//! A row that is missing ends the one piece of work that needs it, with a report. Everything
//! else goes on. Any other fault of the database still stops the engine.

use rusqlite::{OptionalExtension, params};

use super::events::end_event;
use super::{Engine, HOUR, Res};
use crate::store::{EngineError, json, write_report};
use crate::turn::Frame;
use crate::value::Value;
use crate::work::{ACTIVE, Desk, LIVE, Spare};

/// What a step works on, by its number in the file.
#[derive(Clone, Copy, Debug)]
pub(super) enum Piece {
    Event(i64),
    Work(i64),
    Think(i64),
    Action(i64),
    /// The `undo` of an action.
    Undo(i64),
    Flow(i64),
}

const WHY: &str = "something that Karta had saved for it is missing";
const HINT: &str = "Everything else goes on. If nobody has changed the database file by hand, \
                    this is a fault in Karta";

pub(super) fn is_missing(e: &EngineError) -> bool {
    matches!(e, EngineError::Db(rusqlite::Error::QueryReturnedNoRows))
}

impl Engine {
    /// Passes on how a step went. If a row was missing, this piece ends here.
    pub(super) fn or_end(&self, done: Res<()>, piece: Piece) -> Res<()> {
        match done {
            Err(e) if is_missing(&e) => self.end_piece(piece),
            done => done,
        }
    }

    /// The same for what somebody has asked for by hand, who is told.
    pub(super) fn or_say(&self, done: Res<Result<(), String>>) -> Res<Result<(), String>> {
        match done {
            Err(e) if is_missing(&e) => Ok(Err(format!("This is not possible, as {WHY}"))),
            done => done,
        }
    }

    /// The same for a round of cleaning up, which comes again later. Gives `None` if it failed.
    pub(super) fn or_later<T>(&self, done: Res<T>, what: &str) -> Res<Option<T>> {
        match done {
            Err(e) if is_missing(&e) => {
                let text = format!("{what} stopped, as a saved row is missing. {HINT}");
                self.write_only("a report", |desk| -> Res<()> {
                    Ok(write_report(desk.tx, desk.now, "", false, &text)?)
                })?;
                Ok(None)
            }
            done => done.map(Some),
        }
    }

    /// A result came for a call or an action whose row is gone. Mostly nobody waits for it any
    /// more. If work still does, it would wait for ever.
    pub(super) fn nobody_waits(&self, piece: Piece) -> Res<()> {
        let (id, work, event) = match piece {
            Piece::Think(id) => (id, "think", "think"),
            Piece::Action(id) => (id, "action", "NULL"),
            _ => return Ok(()),
        };
        let sql = format!(
            "SELECT EXISTS (SELECT 1 FROM karta_work WHERE {work} = ?1 AND state IN {ACTIVE})
                 OR EXISTS (SELECT 1 FROM karta_events WHERE {event} = ?1 AND stage <> 'done')"
        );
        match self
            .conn
            .prepare_cached(&sql)?
            .query_row([id], |r| r.get(0))?
        {
            true => self.end_piece(piece),
            false => Ok(()),
        }
    }

    /// When to try again what failed in such a round.
    pub(super) fn after_a_while(&self) -> i64 {
        self.now().saturating_add(HOUR)
    }

    pub(super) fn end_piece(&self, piece: Piece) -> Res<()> {
        const STEP: &str = "the end of something that lost a row";
        // First in the usual way, which takes back and tells what belongs to it. That may miss
        // the same row, and then only the states are changed.
        let usual = self.write(STEP, |desk| {
            report(desk, piece)?;
            self.end_usual(desk, piece)
        });
        match usual {
            Err(e) if is_missing(&e) => {}
            done => return done,
        }
        let next = self.write_only(STEP, |desk| {
            report(desk, piece)?;
            end_bare(desk, piece)
        })?;
        for (agent, name) in next {
            match self.write(STEP, |desk| desk.settle(agent, &name)) {
                // Its agent or its program is gone, so nothing of this name can ever begin.
                Err(e) if is_missing(&e) => self.write_only(STEP, |desk| -> Res<()> {
                    let sql = "UPDATE karta_work SET state = 'failed', frame = NULL
                               WHERE agent = ?1 AND name = ?2 AND state IN ('queued','woken')";
                    desk.tx.execute(sql, params![agent, name])?;
                    Ok(())
                })?,
                done => done?,
            }
        }
        Ok(())
    }

    fn end_usual(&self, desk: &Desk, piece: Piece) -> Res<()> {
        match piece {
            Piece::Event(seq) => {
                let row: Option<(Option<i64>, Option<String>)> = desk
                    .tx
                    .query_row(
                        "SELECT agent, frame FROM karta_events WHERE seq = ?1",
                        [seq],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                if let Some((Some(agent), Some(frame))) = row
                    && let Some(open) = Frame::read(&frame)?.open()
                {
                    let stopped = desk.take_back(agent, -seq, open.changes)?;
                    self.settle_all(desk, agent, stopped)?;
                }
                end_event(desk, seq, "failed")
            }
            Piece::Work(id) => self.end_work(desk, id),
            Piece::Think(id) => {
                let sql = "UPDATE karta_thinks SET state = 'dropped' WHERE id = ?1";
                desk.tx.execute(sql, [id])?;
                let sorts = "SELECT seq FROM karta_events WHERE think = ?1 AND stage <> 'done'";
                for seq in ids(desk, sorts, id)? {
                    end_event(desk, seq, "failed")?;
                }
                let waits = format!(
                    "SELECT id FROM karta_work WHERE id IN (SELECT work FROM karta_thinks
                       WHERE id = ?1 UNION SELECT id FROM karta_work WHERE think = ?1)
                     AND state IN {ACTIVE}"
                );
                for work in ids(desk, &waits, id)? {
                    self.end_work(desk, work)?;
                }
                Ok(())
            }
            Piece::Action(id) => {
                let sql = "SELECT state FROM karta_actions WHERE id = ?1";
                let state: Option<String> =
                    desk.tx.query_row(sql, [id], |r| r.get(0)).optional()?;
                match state.as_deref() {
                    Some("asked" | "held" | "kept") => {
                        let failed = Value::variant("Failed", Some(Value::text(WHY)));
                        desk.end_action(id, "failed", Some(failed), "")
                    }
                    Some("sending" | "recovering") => {
                        let unknown = Value::variant("Unknown", None);
                        desk.end_action(id, "unknown", Some(unknown), WHY)
                    }
                    Some(_) => Ok(()),
                    None => {
                        let waits = format!(
                            "SELECT id FROM karta_work WHERE action = ?1 AND state IN {ACTIVE}"
                        );
                        for work in ids(desk, &waits, id)? {
                            self.end_work(desk, work)?;
                        }
                        Ok(())
                    }
                }
            }
            Piece::Undo(_) => end_bare(desk, piece).map(|_| ()),
            Piece::Flow(id) => {
                for work in ids(desk, "SELECT work FROM karta_flows WHERE id = ?1", id)? {
                    self.end_work(desk, work)?;
                }
                end_bare(desk, piece).map(|_| ())
            }
        }
    }

    fn end_work(&self, desk: &Desk, id: i64) -> Res<()> {
        let sql = "SELECT agent, name, parent FROM karta_work WHERE id = ?1";
        let row = desk
            .tx
            .query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
        let Some((agent, name, parent)) = row.optional()? else {
            return Ok(());
        };
        let (agent, name, parent): (i64, String, Option<i64>) = (agent, name, parent);
        let stopped = desk.cancel_work(id, Spare::default())?;
        self.settle_all(desk, agent, stopped)?;
        if parent.is_some() {
            let failed = Value::variant("Failed", Some(Value::text(WHY)));
            desk.end_branch(id, agent, &failed)?;
        }
        desk.settle(agent, &name)
    }
}

/// Says what has ended. Looks nothing up that has to be there.
fn report(desk: &Desk, piece: Piece) -> Res<()> {
    let named = |sql: &str, id: i64| -> Res<(i64, String)> {
        let row = desk.tx.query_row(sql, [id], |r| {
            Ok((r.get::<_, Option<i64>>(0)?.unwrap_or(0), r.get(1)?))
        });
        Ok(row.optional()?.unwrap_or_default())
    };
    let ((agent, name), what) = match piece {
        Piece::Event(id) => (
            named("SELECT agent, id FROM karta_events WHERE seq = ?1", id)?,
            "The event",
        ),
        Piece::Work(id) => (
            named("SELECT agent, name FROM karta_work WHERE id = ?1", id)?,
            "The work",
        ),
        Piece::Think(id) => (
            named("SELECT agent, '' FROM karta_thinks WHERE id = ?1", id)?,
            "An AI call",
        ),
        Piece::Action(id) => (
            named("SELECT agent, action FROM karta_actions WHERE id = ?1", id)?,
            "The action",
        ),
        Piece::Undo(id) => (
            named("SELECT agent, action FROM karta_actions WHERE id = ?1", id)?,
            "The undo of the action",
        ),
        Piece::Flow(id) => (
            named("SELECT agent, name FROM karta_flows WHERE id = ?1", id)?,
            "The case",
        ),
    };
    let name = match name.as_str() {
        "" => String::new(),
        name => format!(" `{name}`"),
    };
    desk.report(agent, &format!("{what}{name} stopped, as {WHY}. {HINT}"))
}

fn ids(desk: &Desk, sql: &str, id: i64) -> Res<Vec<i64>> {
    let mut stmt = desk.tx.prepare(sql)?;
    let all = stmt.query_map([id], |r| r.get(0))?;
    Ok(all.collect::<Result<_, _>>()?)
}

/// Changes only states, so nothing can be missing. Gives the agents and names that are free
/// now.
fn end_bare(desk: &Desk, piece: Piece) -> Res<Vec<(i64, String)>> {
    let tx = desk.tx;
    let work = match piece {
        Piece::Work(id) => Some(id),
        Piece::Event(seq) => {
            tx.execute("UPDATE karta_events SET frame = NULL WHERE seq = ?1", [seq])?;
            end_event(desk, seq, "failed")?;
            None
        }
        Piece::Think(id) => {
            let sql = "UPDATE karta_thinks SET state = 'dropped' WHERE id = ?1";
            tx.execute(sql, [id])?;
            let sql = "UPDATE karta_events SET stage = 'done', outcome = 'failed', frame = NULL
                       WHERE think = ?1 AND stage <> 'done'";
            tx.execute(sql, [id])?;
            let sql = "SELECT id FROM karta_work WHERE id IN (SELECT work FROM karta_thinks
                         WHERE id = ?1 UNION SELECT id FROM karta_work WHERE think = ?1)";
            ids(desk, sql, id)?.pop()
        }
        Piece::Action(id) => {
            let sql = "UPDATE karta_actions SET next = NULL, state = CASE
                         WHEN state IN ('sending','recovering') THEN 'unknown' ELSE 'failed' END
                       WHERE id = ?1 AND state IN ('held','kept','asked','sending','recovering')";
            tx.execute(sql, [id])?;
            ids(desk, "SELECT id FROM karta_work WHERE action = ?1", id)?.pop()
        }
        Piece::Undo(id) => {
            let sql = "UPDATE karta_action_code SET undo = 'unknown', undo_next = NULL
                       WHERE action = ?1";
            tx.execute(sql, [id])?;
            None
        }
        Piece::Flow(id) => {
            let sql = format!(
                "UPDATE karta_flows SET state = 'failed', due = NULL, error = ?2, changed = ?3
                 WHERE id = ?1 AND state IN {LIVE}"
            );
            tx.execute(&sql, params![id, WHY, desk.now])?;
            ids(desk, "SELECT work FROM karta_flows WHERE id = ?1", id)?.pop()
        }
    };
    let Some(work) = work else {
        return Ok(Vec::new());
    };
    // Work that waits for a branch could not learn of this, so all that belongs together ends.
    let all = "WITH RECURSIVE up(id) AS (
                 SELECT ?1 UNION SELECT w.parent FROM karta_work w JOIN up ON w.id = up.id
                 WHERE w.parent IS NOT NULL),
               family(id) AS (
                 SELECT id FROM up UNION SELECT w.id FROM karta_work w
                 JOIN family ON w.parent = family.id)
               SELECT id FROM family";
    let all = json(&ids(desk, all, work)?);
    let each = "IN (SELECT value FROM json_each(?1))";
    for sql in [
        format!(
            "UPDATE karta_work SET state = 'failed', frame = NULL, until = NULL WHERE id {each}
               AND (state IN {ACTIVE} OR state IN ('queued','held'))"
        ),
        format!(
            "UPDATE karta_thinks SET state = 'dropped' WHERE work {each}
               AND state IN ('asked','tools')"
        ),
        format!("UPDATE karta_questions SET state = 'closed' WHERE work {each} AND state = 'open'"),
        format!(
            "UPDATE karta_flows SET state = 'failed', due = NULL WHERE work {each} AND state IN {LIVE}"
        ),
        format!("DELETE FROM karta_waits WHERE work {each}"),
        format!("DELETE FROM karta_asks WHERE work {each}"),
        format!("DELETE FROM karta_undo WHERE owner {each}"),
        format!("UPDATE karta_work SET kept_by = NULL WHERE kept_by {each}"),
    ] {
        tx.execute(&sql, [&all])?;
    }
    let mut names = tx.prepare(&format!(
        "SELECT DISTINCT agent, name FROM karta_work WHERE id {each}"
    ))?;
    let names = names.query_map([&all], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(names.collect::<Result<_, _>>()?)
}
