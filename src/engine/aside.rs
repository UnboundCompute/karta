//! Steps that come to a slow database are undone and run again when it has answered. In the
//! meantime the others go on. `records::outside` keeps what each step was told already.

use rusqlite::OptionalExtension;

use super::think::Out;
use super::{Engine, Msg, Res};
use crate::adapters::{Attached, Thought};
use crate::outside::Ran;
use crate::records::outside::{Key, Whose};

/// Where the group stood before the step that runs, to undo all parts of it together.
pub(super) struct Before {
    steps: usize,
    after: usize,
}

impl Engine {
    /// Runs a step that may come to another database. `None` says that it waits and has done
    /// nothing, so it must be found again later. All parts of a step stand or fall together,
    /// and `f` may change nothing but the file and the group.
    pub(super) fn apart<T>(
        &self,
        key: &Key,
        whose: impl FnOnce() -> Res<Whose>,
        f: impl FnOnce() -> Res<T>,
    ) -> Res<Option<T>> {
        if !self.outside.is_used() || self.outside.is_running() {
            return f().map(Some);
        }
        if self.outside.has_to_save() {
            self.save()?;
        }
        if !self.outside.begin(key, self.now()) {
            return Ok(None);
        }
        let result = f();
        if !self.outside.end() {
            self.undo_step()?;
            self.outside.put_aside(whose()?);
            return Ok(None);
        }
        let done = result?;
        if self.before.take().is_some() {
            self.conn.prepare_cached("RELEASE whole")?.execute([])?;
        }
        // The database is free for the next step once this is saved.
        if self.outside.has_to_save() {
            self.save()?;
        }
        Ok(Some(done))
    }

    /// Called before a step writes for the first time.
    pub(super) fn mark_step(&self) -> Res<()> {
        if self.outside.is_running() && self.before.borrow().is_none() {
            self.conn.prepare_cached("SAVEPOINT whole")?.execute([])?;
            let group = self.group.borrow();
            *self.before.borrow_mut() = Some(Before {
                steps: group.steps.len(),
                after: group.after.len(),
            });
        }
        Ok(())
    }

    fn undo_step(&self) -> Res<()> {
        let Some(before) = self.before.take() else {
            return Ok(());
        };
        self.conn.prepare_cached("ROLLBACK TO whole")?.execute([])?;
        self.conn.prepare_cached("RELEASE whole")?.execute([])?;
        let mut group = self.group.borrow_mut();
        group.steps.truncate(before.steps);
        group.after.truncate(before.after);
        Ok(())
    }

    /// The agent that a row of this table belongs to.
    pub(super) fn whose_row(&self, table: &str, id: i64) -> Res<Whose> {
        let sql = format!("SELECT agent FROM {table} WHERE id = ?1");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let agent: Option<Option<i64>> = stmt.query_row([id], |r| r.get(0)).optional()?;
        Ok(agent.flatten().map(Whose::of).unwrap_or_default())
    }

    /// The result of a send or an undo is there.
    pub(super) fn ran(&self, id: i64, attempt: i64, result: Ran, files: Vec<Attached>) -> Res<()> {
        let key = Key::new(&format!("result {attempt}"), id);
        let whose = || self.whose_row("karta_actions", id.abs());
        let done = self.apart(&key, whose, || {
            if !files.is_empty() {
                self.write("files", |desk| crate::ai::keep_all(desk.tx, &files))?;
            }
            self.finish(id, attempt, result.clone())
        })?;
        if done.is_none() {
            self.hold(key, Msg::Sent(id, attempt, result, files));
        }
        Ok(())
    }

    /// The AI has answered.
    pub(super) fn thought(&self, id: i64, thought: Thought) -> Res<()> {
        let key = Key::new("thought", id);
        let whose = || self.whose_row("karta_thinks", id);
        // The call itself may be deleted by now.
        let out = self.thinks.borrow_mut().remove(&id);
        let done = self.apart(&key, whose, || {
            self.finish_think(id, out.as_ref(), &thought)
        })?;
        if done.is_none() {
            // It counts as out until then, or it would be asked again.
            let out = Out::held(out);
            self.thinks.borrow_mut().insert(id, out);
            self.hold(key, Msg::Thought(id, thought));
        }
        Ok(())
    }

    /// Keeps a message whose step waits.
    pub(super) fn hold(&self, key: Key, msg: Msg) {
        self.held.borrow_mut().push((key, msg));
    }

    /// Looks for answers, and sees to it that what waited for them comes first. Says if there
    /// is anything that can run again.
    pub(super) fn look_outside(&self) -> bool {
        if !self.outside.is_out() && self.held.borrow().is_empty() {
            return false;
        }
        let ready = self.outside.look();
        for key in &ready {
            if let Some(id) = key.is("work") {
                self.last_work.set(id - 1);
            } else if let Some(seq) = key.is("moved case") {
                self.last_case.set(seq - 1);
            }
        }
        let held = self.held.take();
        let (wait, go): (Vec<_>, Vec<_>) = held
            .into_iter()
            .partition(|(key, _)| self.outside.is_waiting(key));
        *self.held.borrow_mut() = wait;
        let mut later = self.later.borrow_mut();
        for (_, msg) in go.into_iter().rev() {
            later.push_front(msg);
        }
        !ready.is_empty()
    }
}
