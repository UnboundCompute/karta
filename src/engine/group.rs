//! Saves steps together. Nothing that a step asks for happens before its group is saved.

use std::sync::mpsc::Sender;

use super::outside::Order;
use super::{Engine, Res};
use crate::store;
use crate::store::EngineError;
use crate::work::Desk;

/// What belongs to the transaction that is open now.
#[derive(Default)]
pub(super) struct Group {
    open: bool,
    /// The names of its steps.
    pub(super) steps: Vec<String>,
    /// What may only happen once it is saved.
    pub(super) after: Vec<After>,
}

pub(super) enum After {
    Tell(Sender<bool>, bool),
    Undoing(Sender<Result<(), String>>, Result<(), String>),
    /// Its ID and which attempt it is.
    Send(i64, i64, Order),
    /// Something was deleted for good, so it must not stay in the file next to the main one.
    Clean,
}

impl Engine {
    /// Runs one step, and then whatever a `whenever` makes of its changes.
    pub(super) fn write<T, E: From<EngineError>>(
        &self,
        what: &str,
        f: impl FnOnce(&Desk) -> Result<T, E>,
    ) -> Result<T, E> {
        let (hash, program) = self.newest.borrow().clone();
        self.write_only(what, |desk| {
            let mark = desk.mark(&program)?;
            let result = f(desk)?;
            if let Some(mark) = mark {
                desk.watch(&program, &hash, mark)?;
            }
            Ok(result)
        })
    }

    /// Runs one step inside the group that is open, or opens one. An error undoes this step
    /// and no other. The step is saved with its group, by `save`.
    pub(super) fn write_only<T, E: From<EngineError>>(
        &self,
        what: &str,
        f: impl FnOnce(&Desk) -> Result<T, E>,
    ) -> Result<T, E> {
        let sql = |sql: &str| -> Res<()> {
            self.conn.prepare_cached(sql)?.execute([])?;
            Ok(())
        };
        if !self.group.borrow().open {
            // The file stays locked until the group is saved, so nobody can take it over in
            // the middle.
            store::begin(&self.conn, self.owner)?;
            self.group.borrow_mut().open = true;
        }
        self.mark_step()?;
        sql("SAVEPOINT step")?;
        let newest = self.newest();
        let result = f(&Desk {
            tx: &self.conn,
            programs: &self.library,
            newest: &newest,
            outside: &self.outside,
            now: self.outside.now().unwrap_or_else(|| self.now()),
            stop: &self.stop,
            settings: &self.options.settings,
            spot: &self.spot,
        });
        self.outside.end_step(result.is_ok());
        if result.is_err() {
            // After some errors, such as a full disk, SQLite has undone the whole group
            // already. Those always end the engine, and the first error says why.
            if !self.conn.is_autocommit() {
                sql("ROLLBACK TO step")?;
                sql("RELEASE step")?;
            }
            return result;
        }
        sql("RELEASE step")?;
        self.hook(&format!("before saving {what}"));
        if self.options.hook.is_some() {
            self.group.borrow_mut().steps.push(what.into());
        }
        result
    }

    /// Saves the group that is open, and only then lets out what its steps asked for. If it
    /// cannot be saved, the engine ends and none of that happens.
    pub(super) fn save(&self) -> Res<()> {
        if !self.group.borrow().open {
            return Ok(());
        }
        self.hook("before saving a group");
        self.conn.prepare_cached("COMMIT")?.execute([])?;
        let group = self.group.take();
        self.hook("after saving a group");
        self.outside.save();
        for what in group.steps {
            self.hook(&format!("after saving {what}"));
        }
        for after in group.after {
            match after {
                After::Send(id, attempt, request) => self.start_send(id, attempt, request),
                After::Undoing(to, result) => {
                    let _ = to.send(result);
                }
                After::Clean => {
                    // Somebody who reads can hold this up. Then it happens with a later save.
                    let sql = "PRAGMA wal_checkpoint(TRUNCATE)";
                    self.conn.query_row(sql, [], |_| Ok(()))?;
                }
                After::Tell(to, new) => {
                    let _ = to.send(new);
                }
            }
        }
        Ok(())
    }

    pub(super) fn after(&self, what: After) {
        self.group.borrow_mut().after.push(what);
    }
}
