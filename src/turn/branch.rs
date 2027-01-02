//! `parallel for`: each item gets work of its own, and the work that began it waits for all.

use rusqlite::{OptionalExtension, params};

use super::frame::Frame;
use super::{Res, Turn, Undo};
use crate::program::{KEY_SLOT, START_SLOT};
use crate::records::private;
use crate::store::{self, EngineError, json, unjson};
use crate::value::Value;
use crate::work::{ACTIVE, Desk};

impl<'a> Turn<'a> {
    pub(super) fn branches(
        &mut self,
        f: &Frame,
        func: usize,
        captured: &[(usize, usize)],
        items: Vec<Value>,
    ) -> Res<()> {
        let who = self.who()?;
        let Some(work) = who.work else {
            return super::error("A case cannot use `parallel for`");
        };
        let tx = self.desk.tx;
        let (name, base): (String, String) = tx
            .prepare_cached("SELECT name, base FROM karta_work WHERE id = ?1")?
            .query_row([work], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let hash = self.program.hash();
        for (i, item) in items.into_iter().enumerate() {
            let (key, start) = (f.now.local(KEY_SLOT), f.now.local(START_SLOT));
            let mut frame = Frame::call(self.program, func, key, start, vec![item])?;
            for (from, to) in captured {
                frame.set(*to, f.now.local(*from));
            }
            // If it fails, all that it has changed is taken back.
            frame.keep = true;
            frame.branch_of = f.flow_id();
            let frame = self.save(&frame)?;
            self.spend(64 + frame.len() / 16)?;
            tx.prepare_cached(
                "INSERT INTO karta_work (agent, name, base, is_on, place, policy, program, state, event,
                                   turn, by_case, inputs, frame, parent, branch)
                 VALUES (?1, ?2, ?3, 0, 0, 'Queue', ?4, 'ready', ?5, ?6, 0, '[]', ?7, ?8, ?9)",
            )?
            .execute(params![
                who.agent,
                format!("{name}#{work}/{i}"),
                base,
                hash,
                who.event,
                who.turn,
                &frame,
                work,
                i
            ])?;
            private::hand_on(tx, work, tx.last_insert_rowid(), &frame)?;
        }
        Ok(())
    }
}

impl Desk<'_> {
    /// Ends a branch. The last one to end wakes the work that waits for them.
    pub fn end_branch(&self, id: i64, agent: i64, result: &Value) -> Result<(), EngineError> {
        let failed = matches!(result, Value::Variant(n, _) if n == "Failed");
        if failed {
            for name in self.take_back(agent, id, 0)? {
                self.settle(agent, &name)?;
            }
        }
        self.tx
            .prepare_cached(
                "UPDATE karta_work SET state = ?2, frame = NULL, result = ?3 WHERE id = ?1",
            )?
            .execute(params![
                id,
                if failed { "failed" } else { "done" },
                json(result)
            ])?;
        let parent: i64 = self
            .tx
            .prepare_cached("SELECT parent FROM karta_work WHERE id = ?1")?
            .query_row([id], |r| r.get(0))?;
        let more: bool = self
            .tx
            .prepare_cached(&format!(
                "SELECT EXISTS (SELECT 1 FROM karta_work WHERE parent = ?1 AND state IN {ACTIVE})"
            ))?
            .query_row([parent], |r| r.get(0))?;
        let waits: Option<String> = self
            .tx
            .prepare_cached("SELECT frame FROM karta_work WHERE id = ?1 AND state = 'branching'")?
            .query_row([parent], |r| r.get(0))
            .optional()?;
        let (false, Some(frame)) = (more, waits) else {
            return Ok(());
        };
        let mut frame = Frame::read(&frame)?;
        // Only the branches of this `parallel for`, and not those of an earlier one.
        let rows: Vec<(i64, String)> = self
            .tx
            .prepare_cached(
                "SELECT id, result FROM karta_work WHERE parent = ?1 AND result IS NOT NULL
                 ORDER BY branch",
            )?
            .query_map([parent], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut results = Vec::new();
        for (child, result) in rows {
            private::hand_on(self.tx, child, parent, &result)?;
            results.push(unjson(&result)?);
            frame.changes = self.adopt(child, parent, frame.changes, frame.may_go_back())?;
            frame.noted = true;
            self.tx
                .prepare_cached("UPDATE karta_work SET result = NULL WHERE id = ?1")?
                .execute([child])?;
        }
        frame.push(Value::List(results));
        self.tx
            .prepare_cached("UPDATE karta_work SET state = 'ready', frame = ?2 WHERE id = ?1")?
            .execute(params![parent, store::json(&frame)])?;
        Ok(())
    }

    /// Makes the changes of a branch changes of the work it belongs to. Gives the number of
    /// the next change.
    fn adopt(&self, child: i64, parent: i64, next: i64, keep: bool) -> Result<i64, EngineError> {
        let notes: Vec<String> = self
            .tx
            .prepare_cached("SELECT what FROM karta_undo WHERE owner = ?1 ORDER BY n")?
            .query_map([child], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut next = next;
        for what in notes {
            let what: Undo = unjson(&what)?;
            if let Undo::Row(seq) = &what {
                self.tx
                    .prepare_cached("UPDATE karta_changes SET work = ?2 WHERE seq = ?1")?
                    .execute([*seq, parent])?;
            }
            if keep {
                self.note(parent, next, &what)?;
                next += 1;
            }
        }
        self.tx
            .prepare_cached("UPDATE karta_action_code SET undo_for = ?2 WHERE undo_for = ?1")?
            .execute([child, parent])?;
        self.forget(child)?;
        Ok(next)
    }
}
