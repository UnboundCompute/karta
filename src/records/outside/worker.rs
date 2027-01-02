//! The thread that talks to one database. A slow one holds up this thread and nobody else.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use super::super::cells::Cell;
use super::link::{Columns, Link, Out, Why};
use crate::trust::Trust;

/// How long a database that did not answer is left alone.
pub(super) const REST: Duration = Duration::from_secs(5);

#[derive(Clone, PartialEq)]
pub(super) enum Ask {
    Query(String, Vec<Cell>),
    Run(String, Vec<Cell>),
    Columns(String),
    /// The number of the last change that is saved there.
    Done,
    Begin,
    /// With the number of the last change.
    Save(i64),
    // Nobody waits for an answer to these.
    EndStep(bool),
    /// Forget what the open transaction has done.
    Reset,
    /// The connection is of no use, for this reason.
    Rest(String),
}

impl Ask {
    pub fn is_answered(&self) -> bool {
        !matches!(self, Ask::EndStep(_) | Ask::Reset | Ask::Rest(_))
    }

    pub fn writes(&self) -> bool {
        match self {
            Ask::Query(sql, _) => !sql.starts_with("SELECT"),
            other => matches!(other, Ask::Run(..)),
        }
    }
}

#[derive(Clone)]
pub(super) enum Reply {
    Nothing,
    Rows(Vec<Vec<Cell>>),
    Count(usize),
    Columns(Columns),
    Number(i64),
}

#[derive(Clone)]
pub(super) struct Answer {
    /// Or why not, in words for the program.
    pub result: Result<Reply, String>,
    /// A transaction with changes is open.
    pub open: bool,
    /// The last error may be gone when it is tried again.
    pub again: bool,
    /// The database did not answer, or could not right now.
    pub gone: bool,
    /// The number of the last change.
    pub last: i64,
    /// Since when nobody tries to connect.
    pub down: Option<Instant>,
}

pub(super) struct Worker {
    pub address: String,
    /// Karta's own file, which nobody may use through the back door.
    pub own: PathBuf,
    pub trust: Trust,
    /// The number of that file.
    pub file: i64,
    /// The engine does not wait for the answer, and wants to be woken.
    pub late: Arc<AtomicBool>,
    pub wake: Option<super::Wake>,
    pub link: Option<Link>,
    /// Since when, and why.
    pub down: Option<(Instant, Why)>,
}

fn is_gone(why: &Why) -> bool {
    !matches!(why, Why::Refused(_))
}

impl Worker {
    pub fn run(mut self, from: &Receiver<Ask>, to: &Sender<Answer>) {
        while let Ok(ask) = from.recv() {
            if !ask.is_answered() {
                self.obey(ask);
                continue;
            }
            let answer = self.answer(&ask);
            if to.send(answer).is_err() {
                return;
            }
            if self.late.swap(false, Ordering::SeqCst)
                && let Some(wake) = &self.wake
            {
                wake();
            }
        }
    }

    fn obey(&mut self, ask: Ask) {
        match ask {
            Ask::EndStep(good) => {
                if let Some(link) = &mut self.link {
                    link.end_step(good);
                }
            }
            Ask::Rest(why) => {
                self.link = None;
                let why = self.useless(&why);
                self.down = Some((Instant::now(), Why::Lost(why)));
            }
            _ => {
                if self.link.as_mut().is_some_and(|l| l.reset().is_err()) {
                    self.link = None;
                }
            }
        }
    }

    fn useless(&self, why: &str) -> String {
        format!("The database in {} cannot be used: {why}", self.address)
    }

    fn open(&self) -> Out<Link> {
        Link::open(&self.address, &self.own, self.file, &self.trust)
    }

    fn answer(&mut self, ask: &Ask) -> Answer {
        let result = self.call(ask);
        let link = self.link.as_mut();
        let (open, again, last) = link.map_or((false, false, 0), |l| {
            let again = std::mem::take(&mut l.busy) | l.is_broken();
            (l.is_open(), again, l.last)
        });
        Answer {
            gone: result.as_ref().is_err_and(is_gone),
            result: result.map_err(|why| why.text().into()),
            open,
            again,
            last,
            down: self.down.as_ref().map(|d| d.0),
        }
    }

    /// An error has the words for the program.
    fn call(&mut self, ask: &Ask) -> Out<Reply> {
        if self.link.is_none() {
            if let Some((since, why)) = &self.down
                && since.elapsed() < REST
            {
                return Err(why.clone());
            }
            match self.open() {
                Ok(link) => (self.link, self.down) = (Some(link), None),
                Err(why) => {
                    let why = why.saying(|why| self.useless(why));
                    self.down = Some((Instant::now(), why.clone()));
                    return Err(why);
                }
            }
        }
        let Some(mut link) = self.link.take() else {
            return Err(Why::Lost(self.useless("there is no connection")));
        };
        let mut done = ask_link(&mut link, ask);
        // A connection that was idle may have been closed by the server.
        if done.as_ref().is_err_and(Why::is_lost)
            && !link.is_open()
            && !matches!(ask, Ask::Save(_))
            && let Ok(new) = self.open()
        {
            link = new;
            done = ask_link(&mut link, ask);
        }
        // One that is lost holds its changes until the step is over. Nobody knows if a save
        // that failed was one, so that connection is not used again.
        let lost = done.as_ref().is_err_and(Why::is_lost) && !link.is_open();
        let unsaved = done.is_err() && matches!(ask, Ask::Save(_));
        if !lost && !unsaved {
            self.link = Some(link);
        }
        let says = |why: &str| format!("The database in {} says: {why}", self.address);
        done.map_err(|why| why.saying(says))
    }
}

fn ask_link(link: &mut Link, ask: &Ask) -> Out<Reply> {
    Ok(match ask {
        Ask::Query(sql, args) => Reply::Rows(link.query(sql, args)?),
        Ask::Run(sql, args) => Reply::Count(link.run(sql, args)?),
        Ask::Columns(table) => Reply::Columns(link.columns(table)?),
        Ask::Done => Reply::Number(link.done()?),
        Ask::Begin => {
            link.begin()?;
            Reply::Nothing
        }
        Ask::Save(last) => {
            link.last = link.last.max(*last);
            link.save()?;
            Reply::Nothing
        }
        Ask::EndStep(_) | Ask::Reset | Ask::Rest(_) => Reply::Nothing,
    })
}
