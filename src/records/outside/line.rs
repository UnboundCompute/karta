//! The engine's end of the way to one database, and what the step that uses it has been told.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use super::link::{Columns, Dialect, dialect};
use super::steps::Key;
use super::worker::{Answer, Ask, Reply, Worker};

/// Everything that one step has asked, with the answers. When it runs again from its start,
/// it gets the same answers without asking.
pub(super) struct Log {
    /// The step that has the database for itself, or `None` for one that never runs again.
    pub key: Option<Key>,
    /// An `EndStep` has no answer.
    all: Vec<(Ask, Option<Answer>)>,
    at: usize,
    /// Asked, and not answered yet.
    asked: Option<Ask>,
    /// It is over, and its changes wait until Karta's file is saved.
    over: bool,
    wrote: bool,
}

impl Log {
    pub fn new(key: Option<Key>) -> Log {
        Log {
            key,
            all: Vec::new(),
            at: 0,
            asked: None,
            over: false,
            wrote: false,
        }
    }
}

/// What came of looking into the log.
pub(super) enum Known {
    Answer(Answer),
    /// Nobody has asked this yet.
    New,
    /// The step does something else than the last time.
    Other,
}

pub(super) struct Line {
    to: Sender<Ask>,
    back: Receiver<Answer>,
    late: Arc<AtomicBool>,
    pub dialect: &'static dyn Dialect,
    columns: HashMap<String, Columns>,
    pub log: Option<Log>,
    /// The changes of the last step are being saved there.
    pub saving: bool,
    /// Nothing that is saved in Karta's file is missing there.
    pub whole: bool,
    /// The number of the last change.
    pub last: i64,
    /// The last error may be gone when it is tried again.
    pub again: bool,
    /// The last error came because the database did not answer, or could not right now.
    pub gone: bool,
    /// Changes are made there and not saved.
    open: bool,
    /// The step has changes that are written down in Karta's file.
    pub noted: bool,
    /// Since when nobody tries to connect.
    pub down: Option<Instant>,
}

impl Line {
    pub fn new(worker: impl FnOnce(Arc<AtomicBool>) -> Worker) -> Line {
        let (to, asks) = channel();
        let (answers, back) = channel();
        let late = Arc::new(AtomicBool::new(false));
        let worker = worker(late.clone());
        let dialect = dialect(&worker.address);
        // Without a thread nobody answers, and whoever asks is told so.
        let _ = std::thread::Builder::new()
            .name("karta database".into())
            .spawn(move || worker.run(&asks, &answers));
        Line {
            to,
            back,
            late,
            dialect,
            columns: HashMap::new(),
            log: None,
            saving: false,
            whole: false,
            last: 0,
            again: false,
            gone: false,
            open: false,
            noted: false,
            down: None,
        }
    }

    /// Nothing is on its way there.
    pub fn is_quiet(&self) -> bool {
        !self.saving && self.log.as_ref().is_none_or(|l| l.asked.is_none())
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Its step is over, and its changes may be saved with the next group.
    pub fn is_over(&self) -> bool {
        let log = self.log.as_ref();
        log.is_some_and(|l| l.key.is_none() || l.over)
    }

    /// The step has done less this time than what its changes came from.
    pub fn is_ahead(&self) -> bool {
        let log = self.log.as_ref();
        log.is_some_and(|l| l.wrote && l.at < l.all.len())
    }

    /// Ends the step that has the line.
    pub fn end(&mut self) {
        match &mut self.log {
            Some(log) if self.noted => log.over = true,
            _ => self.reset(),
        }
    }

    pub fn known(&mut self, ask: &Ask) -> Known {
        let Some(log) = &mut self.log else {
            return Known::New;
        };
        let Some((same, answer)) = log.all.get(log.at) else {
            return Known::New;
        };
        let Some(answer) = answer.clone().filter(|_| same == ask) else {
            return Known::Other;
        };
        log.at += 1;
        if log.key.is_none() {
            // It is never asked again.
            log.all.clear();
            log.at = 0;
        }
        self.look(&answer);
        Known::Answer(answer)
    }

    /// The columns of a table, if they are known already.
    pub fn columns(&mut self, table: &str) -> Option<&Columns> {
        if self.columns.contains_key(table) {
            // This step may have asked for them the last time.
            let ask = Ask::Columns(table.into());
            let _ = self.known(&ask);
        }
        self.columns.get(table)
    }

    /// The next one who needs them asks again.
    pub fn forget_columns(&mut self, table: &str) {
        self.columns.remove(table);
    }

    /// Begins the log from its front.
    pub fn rewind(&mut self) {
        if let Some(log) = &mut self.log {
            log.at = 0;
        }
    }

    pub fn ask(&mut self, ask: Ask) {
        if let Some(log) = &mut self.log {
            log.asked = Some(ask.clone());
            log.wrote |= ask.writes();
        }
        // If the thread is gone, `wait` notices.
        let _ = self.to.send(ask);
    }

    /// What nobody answers.
    pub fn tell(&mut self, ask: Ask) {
        let _ = self.to.send(ask);
    }

    /// Ends one part of a step. Says no if it did something else the last time.
    pub fn end_part(&mut self, good: bool) -> bool {
        // What a later part wrote the last time does not count yet.
        let wrote = |l: &&mut Log| match l.key {
            Some(_) => l.all[..l.at].iter().any(|(ask, _)| ask.writes()),
            None => l.wrote,
        };
        let Some(log) = self.log.as_mut().filter(wrote) else {
            return true;
        };
        let ask = Ask::EndStep(good);
        if let Some((same, _)) = log.all.get(log.at) {
            log.at += 1;
            return *same == ask;
        }
        if log.key.is_some() {
            log.all.push((ask.clone(), None));
            log.at += 1;
        }
        self.tell(ask);
        true
    }

    /// Everything of the step is known to be good, and is saved there.
    pub fn save(&mut self) {
        self.log = None;
        (self.saving, self.noted) = (true, false);
        self.tell(Ask::Save(self.last));
    }

    /// Nothing of what the step did stays.
    pub fn reset(&mut self) {
        if self.log.take().is_some_and(|l| l.wrote) || self.open {
            self.tell(Ask::Reset);
        }
        (self.open, self.noted) = (false, false);
    }

    /// The database is of no use now, for this reason.
    pub fn rest(&mut self, why: &str) {
        self.tell(Ask::Rest(why.into()));
        self.down = Some(Instant::now());
        self.open = false;
    }

    /// Waits for an answer, for ever without a time. Says if there was one.
    pub fn wait(&mut self, time: Option<Duration>) -> bool {
        let got = match time {
            None => self.back.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(time) => self.back.recv_timeout(time),
        };
        let got = match got {
            // From now on the thread says when it has answered. It may just have done so.
            Err(RecvTimeoutError::Timeout) => {
                self.late.store(true, Ordering::SeqCst);
                match self.back.try_recv() {
                    Ok(answer) => answer,
                    Err(_) => return false,
                }
            }
            Err(RecvTimeoutError::Disconnected) => Answer {
                result: Err("The thread for another database has ended".into()),
                open: false,
                again: true,
                gone: true,
                last: 0,
                down: None,
            },
            Ok(answer) => answer,
        };
        self.take(got);
        true
    }

    /// Takes in an answer that has come meanwhile.
    pub fn collect(&mut self) {
        if !self.is_quiet() {
            self.wait(Some(Duration::ZERO));
        }
    }

    fn take(&mut self, answer: Answer) {
        self.look(&answer);
        if std::mem::take(&mut self.saving) {
            self.whole = answer.result.is_ok();
            self.open = false;
        } else if let Some(log) = &mut self.log
            && let Some(ask) = log.asked.take()
        {
            if let (Ask::Columns(table), Ok(Reply::Columns(c))) = (&ask, &answer.result) {
                self.columns.insert(table.clone(), c.clone());
            }
            log.all.push((ask, Some(answer)));
        }
    }

    fn look(&mut self, answer: &Answer) {
        self.open = answer.open;
        self.again = answer.again;
        self.gone = answer.gone;
        self.last = self.last.max(answer.last);
        self.down = answer.down;
        if answer.down.is_some() {
            // It may have other columns when it comes back.
            self.columns.clear();
        }
    }
}
