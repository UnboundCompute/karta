//! Saves the writes that wait together. Each caller hears back once its own is saved.

use std::sync::mpsc;
use std::sync::mpsc::TryRecvError;

use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::{No, Res, WebChat};
use crate::adapters::lock;
use crate::store::EngineError;

/// Writes that are saved together at most, and messages handed over together.
pub(super) const GROUP: usize = 64;

/// Ends a write: gets why it could not be saved, if so, and tells the caller.
type Tell = Box<dyn FnOnce(Option<&str>) + Send>;

/// Makes the change. False means that it was refused and must be undone. Without a
/// connection it only says how to tell the caller.
type Run = Box<dyn FnOnce(Option<&Connection>) -> (bool, Tell) + Send>;

/// A write that waits.
pub(super) struct Job {
    what: &'static str,
    run: Run,
}

impl WebChat {
    /// Saves a change and gives its result once it is saved.
    ///
    /// There is no thread for this. Whoever gets hold of the file first saves everything that
    /// waits by then, also for the others.
    pub(super) fn write<T: Send + 'static>(
        &self,
        what: &'static str,
        f: impl FnOnce(&Connection) -> Result<T, No> + Send + 'static,
    ) -> Result<T, No> {
        let (to, from) = mpsc::channel();
        let run = move |tx: Option<&Connection>| -> (bool, Tell) {
            let gone = || No::Broken(EngineError::Other("it was not saved".into()));
            let result = tx.ok_or_else(gone).and_then(f);
            let good = result.is_ok();
            let tell = move |broken: Option<&str>| {
                let result = match broken {
                    Some(why) => Err(No::Broken(EngineError::Other(why.into()))),
                    None => result,
                };
                let _ = to.send(result);
            };
            (good, Box::new(tell))
        };
        lock(&self.jobs).push_back(Job {
            what,
            run: Box::new(run),
        });
        loop {
            let conn = lock(&self.conn);
            match from.try_recv() {
                Ok(result) => return result,
                // Not reached by those who held the file before, so it still waits.
                Err(TryRecvError::Empty) => self.save_waiting(&conn),
                // Whoever was saving it panicked. Nothing of that is saved.
                Err(TryRecvError::Disconnected) => {
                    return Err(No::Broken(EngineError::Other("the chat broke".into())));
                }
            }
        }
    }

    /// Saves the writes that wait in one transaction, in their order. One that is refused
    /// undoes only itself. If the file fails, none is saved and every caller is told.
    fn save_waiting(&self, conn: &Connection) {
        let jobs: Vec<Job> = {
            let mut jobs = lock(&self.jobs);
            let n = jobs.len().min(GROUP);
            jobs.drain(..n).collect()
        };
        let names: Vec<&str> = jobs.iter().map(|j| j.what).collect();
        let mut tells = Vec::new();
        let saved = self.save_all(conn, jobs, &mut tells);
        if saved.is_ok() {
            for what in names {
                self.hook(&format!("after saving {what}"));
            }
        }
        let why = saved.err().map(|e| e.to_string());
        for tell in tells {
            tell(why.as_deref());
        }
    }

    fn save_all(&self, conn: &Connection, jobs: Vec<Job>, tells: &mut Vec<Tell>) -> Res<()> {
        let mut jobs = jobs.into_iter();
        let mut run = || -> Res<()> {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            for job in jobs.by_ref() {
                tx.execute_batch("SAVEPOINT job")?;
                let (good, tell) = (job.run)(Some(&tx));
                tells.push(tell);
                if !good {
                    // Fails if SQLite has undone everything by itself, as with a full disk.
                    tx.execute_batch("ROLLBACK TO job")?;
                }
                tx.execute_batch("RELEASE job")?;
                self.hook(&format!("before saving {}", job.what));
            }
            self.hook("before saving a group of the chat");
            tx.commit()?;
            self.hook("after saving a group of the chat");
            Ok(())
        };
        let result = run();
        // Those that had no turn must hear of it too.
        tells.extend(jobs.map(|job| (job.run)(None).1));
        result
    }
}
