//! Deletes what Karta remembers of its own work once the time that the writer gave is over:
//! events, work, AI calls, actions and chats. Records have a `keep` of their own.

use rusqlite::{Connection, params};

use super::alone;
use crate::program::Program;
use crate::settings::{Keep, Settings};
use crate::store::EngineError;
use crate::work::ACTIVE;

type Res<T> = Result<T, EngineError>;

/// Deleted in one step, so that no step holds up the others.
const SOME: usize = 100;

/// Events of this kind of agent that are over, with everything that came from them.
const OVER: &str = "
  SELECT e.seq FROM karta_events e LEFT JOIN karta_agents g ON g.id = e.agent
  WHERE e.at < ?1 AND e.stage = 'done' AND g.kind IS ?2";

/// Deletes some of what is old. Says if there is more.
pub fn step(tx: &Connection, settings: &Settings, program: &Program, now: i64) -> Res<bool> {
    let mut more = false;
    alone::mark(tx, now)?;
    let kinds = program.agents.iter().map(|a| Some(a.name.as_str()));
    for kind in kinds.chain([None]) {
        let Some(keep) = time(settings, program, kind) else {
            continue;
        };
        let before = now.saturating_sub(keep);
        let sql = format!("{OVER} AND {} ORDER BY e.at LIMIT {SOME}", ended("e.seq"));
        let events: Vec<i64> = tx
            .prepare_cached(&sql)?
            .query_map(params![before, kind], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for event in &events {
            drop_event(tx, *event)?;
            tx.prepare_cached("DELETE FROM karta_events WHERE seq = ?1")?
                .execute([event])?;
        }
        let chats = tx
            .prepare_cached(&format!(
                "DELETE FROM karta_chat WHERE id IN (
                   SELECT c.id FROM karta_chat c LEFT JOIN karta_agents g ON g.id = c.agent
                   WHERE c.at < ?1 AND g.kind IS ?2 LIMIT {SOME})"
            ))?
            .execute(params![before, kind])?;
        more |= events.len() == SOME || chats == SOME;
        if let Some(kind) = kind {
            more |= alone::step(tx, kind, before, SOME)? == SOME;
        }
    }
    // Of agents that the program no longer has, as their work has no other time.
    let gone: Vec<String> = tx
        .prepare_cached("SELECT DISTINCT kind FROM karta_agents")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for kind in gone.iter().filter(|k| program.agent(k).is_none()) {
        if let Some(keep) = time(settings, program, None) {
            more |= alone::step(tx, kind, now.saturating_sub(keep), SOME)? == SOME;
        }
    }
    if let Some(keep) = time(settings, program, None) {
        tx.prepare_cached("DELETE FROM karta_reports WHERE at < ?1")?
            .execute([now.saturating_sub(keep)])?;
    }
    Ok(more)
}

/// `config.yaml` decides, for one kind of agent or for all. Otherwise the program does.
fn time(settings: &Settings, program: &Program, kind: Option<&str>) -> Option<i64> {
    let common = match kind {
        Some(kind) => settings.of(kind),
        None => &settings.common,
    };
    match common.history {
        Some(Keep::Forever) => None,
        Some(Keep::For(ms)) => Some(ms),
        None => program.history,
    }
}

/// Nothing that came from this event goes on, and nothing waits to be undone.
pub(super) fn ended(event: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM karta_work w WHERE w.event = {event}
             AND (w.state IN {ACTIVE} OR w.state IN ('queued','held')))
         AND NOT EXISTS (SELECT 1 FROM karta_thinks t WHERE t.event = {event}
             AND t.state IN ('asked','tools'))
         AND NOT EXISTS (SELECT 1 FROM karta_actions a
             LEFT JOIN karta_action_code o ON o.action = a.id WHERE a.event = {event}
             AND (a.state IN ('held','kept','asked','sending','recovering')
               OR o.undo IN ('after','asked','sending','recovering')))"
    )
}

/// Deletes what came from an event, but not the event itself. Places of `count` stay, as
/// rules may look further back.
pub(super) fn drop_event(tx: &Connection, event: i64) -> Res<()> {
    const THINKS: &str = "(SELECT id FROM karta_thinks WHERE event = ?1
           OR work IN (SELECT id FROM karta_work WHERE event = ?1))";
    for sql in [
        &format!("DELETE FROM karta_rounds WHERE think IN {THINKS}"),
        &format!("DELETE FROM karta_calls WHERE think IN {THINKS}"),
        &format!("DELETE FROM karta_thinks WHERE id IN {THINKS}"),
        "DELETE FROM karta_action_code WHERE action IN
           (SELECT id FROM karta_actions WHERE event = ?1)",
        "DELETE FROM karta_actions WHERE event = ?1",
        "DELETE FROM karta_private WHERE work = -?1
           OR work IN (SELECT id FROM karta_work WHERE event = ?1)",
        "DELETE FROM karta_undo WHERE owner = -?1
           OR owner IN (SELECT id FROM karta_work WHERE event = ?1)",
        "DELETE FROM karta_work WHERE event = ?1",
    ] {
        tx.prepare_cached(sql)?.execute([event])?;
    }
    crate::work::forget_flows(tx, "event = ?1", [event])?;
    Ok(())
}
