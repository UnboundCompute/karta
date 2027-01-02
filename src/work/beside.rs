//! What goes on when one piece of work cancels the rest.

use rusqlite::params;

use super::{ACTIVE, Desk};
use crate::store::{EngineError, json};

type Res<T> = Result<T, EngineError>;

impl Desk<'_> {
    /// This work, the work that waits for it, and all their branches, as a list for SQL.
    pub(super) fn beside(&self, me: Option<i64>) -> Res<String> {
        let sql = "WITH RECURSIVE up(id) AS (
                     SELECT ?1 UNION SELECT w.parent FROM karta_work w JOIN up ON w.id = up.id
                     WHERE w.parent IS NOT NULL),
                   mine(id) AS (
                     SELECT id FROM up UNION SELECT w.id FROM karta_work w
                     JOIN mine ON w.parent = mine.id)
                   SELECT id FROM mine WHERE id IS NOT NULL";
        let mut stmt = self.tx.prepare_cached(sql)?;
        let ids = stmt.query_map([me], |r| r.get(0))?;
        Ok(json::<Vec<i64>>(&ids.collect::<Result<_, _>>()?))
    }

    /// Work that a case began with `do` may cancel that case and go on. Then what it does is
    /// its own, as the case takes back all that still belongs to it.
    pub(super) fn leave_open_case(&self, me: Option<i64>) -> Res<()> {
        let sql = format!(
            "WITH RECURSIVE above(id, kept) AS (
               SELECT id, kept_by FROM karta_work WHERE id = ?1
               UNION SELECT w.id, w.kept_by FROM karta_work v JOIN above ON v.id = above.id
               JOIN karta_work w ON w.id = COALESCE(v.parent, v.kept_by))
             SELECT a.id, a.kept FROM above a WHERE a.kept IS NOT NULL
               AND EXISTS (SELECT 1 FROM above x JOIN karta_work w ON w.id = x.id
                           WHERE x.id = a.kept AND w.state IN {ACTIVE})"
        );
        let mut stmt = self.tx.prepare_cached(&sql)?;
        let all = stmt.query_map([me], |r| Ok((r.get(0)?, r.get(1)?)))?;
        for (id, owner) in all.collect::<Result<Vec<(i64, i64)>, _>>()? {
            self.tx
                .prepare_cached("UPDATE karta_work SET kept_by = NULL WHERE id = ?1")?
                .execute([id])?;
            self.tx
                .prepare_cached("DELETE FROM karta_undo WHERE owner = ?1 AND what = ?2")?
                .execute(params![owner, json(&crate::turn::Undo::Work(id))])?;
        }
        Ok(())
    }
}
