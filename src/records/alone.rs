//! Deletes old work that no event started, such as that of `every` and `whenever`.

use rusqlite::{Connection, params};

use crate::store::EngineError;
use crate::work::ACTIVE;

type Res<T> = Result<T, EngineError>;

/// The work `w` is over, and nothing that came from it goes on or waits to be undone.
fn ended() -> String {
    format!(
        "w.event IS NULL AND w.state NOT IN {ACTIVE} AND w.state NOT IN ('queued','held')
         AND w.kept_by IS NULL
         AND NOT EXISTS (SELECT 1 FROM karta_work p WHERE w.parent = p.id
             AND p.state IN {ACTIVE})
         AND NOT EXISTS (SELECT 1 FROM karta_work c WHERE c.parent = w.id
             AND c.state IN {ACTIVE})
         AND NOT EXISTS (SELECT 1 FROM karta_thinks t WHERE t.work = w.id
             AND t.state IN ('asked','tools'))
         AND NOT EXISTS (SELECT 1 FROM karta_actions a
             LEFT JOIN karta_action_code o ON o.action = a.id WHERE a.work = w.id
             AND (a.state IN ('held','asked','sending','recovering')
               OR o.undo IN ('after','asked','sending','recovering')))"
    )
}

/// Notes when work was first seen to be over. Its time begins then.
pub fn mark(tx: &Connection, now: i64) -> Res<()> {
    let sql = format!(
        "UPDATE karta_work AS w SET over = ?1 WHERE w.over IS NULL AND {}",
        ended()
    );
    tx.prepare_cached(&sql)?.execute([now])?;
    Ok(())
}

/// Deletes up to `some` pieces of work of this kind of agent. Says how many there were.
pub fn step(tx: &Connection, kind: &str, before: i64, some: usize) -> Res<usize> {
    let sql = "SELECT w.id FROM karta_work w JOIN karta_agents g ON g.id = w.agent
               WHERE w.over < ?1 AND g.kind = ?2 ORDER BY w.over LIMIT ?3";
    let old: Vec<i64> = tx
        .prepare_cached(sql)?
        .query_map(params![before, kind, some as i64], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for work in &old {
        drop_work(tx, *work)?;
    }
    Ok(old.len())
}

/// Deletes all such work of one agent that is over.
pub fn of_agent(tx: &Connection, agent: i64) -> Res<()> {
    let sql = format!(
        "SELECT w.id FROM karta_work w WHERE w.agent = ?1 AND {}",
        ended()
    );
    let old: Vec<i64> = tx
        .prepare_cached(&sql)?
        .query_map([agent], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    old.iter().try_for_each(|work| drop_work(tx, *work))
}

/// Places of `count` stay, as rules may look further back.
fn drop_work(tx: &Connection, work: i64) -> Res<()> {
    const THINKS: &str = "(SELECT id FROM karta_thinks WHERE work = ?1)";
    for sql in [
        &format!("DELETE FROM karta_rounds WHERE think IN {THINKS}"),
        &format!("DELETE FROM karta_calls WHERE think IN {THINKS}"),
        "DELETE FROM karta_thinks WHERE work = ?1",
        "DELETE FROM karta_action_code WHERE action IN
           (SELECT id FROM karta_actions WHERE work = ?1)",
        "DELETE FROM karta_actions WHERE work = ?1",
        "DELETE FROM karta_asked WHERE question IN
           (SELECT id FROM karta_questions WHERE work = ?1)",
        "DELETE FROM karta_questions WHERE work = ?1",
        "DELETE FROM karta_private WHERE work = ?1",
        "DELETE FROM karta_undo WHERE owner = ?1",
        "DELETE FROM karta_work WHERE id = ?1",
    ] {
        tx.prepare_cached(sql)?.execute([work])?;
    }
    Ok(())
}
