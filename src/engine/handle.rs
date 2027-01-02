//! How everyone else talks to the engine: each call is a message to its thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;

use rusqlite::Connection;

use super::{GONE, Idle, Msg, Res};
use crate::adapters::{Happened, Incoming};
use crate::outside::mcp::Servers;
use crate::program::Program;
use crate::store::EngineError;
use crate::work::Change;

/// Talks to a running engine. Dropping it stops the engine.
pub struct Handle {
    pub(super) to: Sender<Msg>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) thread: Option<JoinHandle<Res<()>>>,
    pub(super) servers: Arc<Servers>,
    /// What this program changes for cases that were open when it started, one line each.
    pub changed: Vec<String>,
}

/// A way in for events from other threads. It does not keep the engine running.
#[derive(Clone)]
pub struct Door(Sender<Msg>);

impl Door {
    /// Puts something into the report queue.
    pub fn report(&self, text: String) -> Res<()> {
        let gone = |_| EngineError::Other(GONE.into());
        self.0.send(Msg::Report(text)).map_err(gone)
    }
    /// The same as `Handle::event`, for every kind of event.
    pub fn happened(&self, e: Happened) -> Res<bool> {
        let (tx, rx) = mpsc::channel();
        let gone = || EngineError::Other(GONE.into());
        self.0.send(Msg::Event(e, tx)).map_err(|_| gone())?;
        rx.recv().map_err(|_| gone())
    }
    /// The same as `Handle::change_flow`.
    pub fn change_flow(&self, flow: i64, change: Change) -> Res<Result<(), String>> {
        self.ask(|tx| Msg::Flow(flow, change, tx))
    }
    /// The same as `Handle::answer`.
    pub fn answer(&self, question: i64, text: &str) -> Res<Result<(), String>> {
        self.ask(|tx| Msg::Answer(question, text.into(), tx))
    }
    fn ask<T>(&self, make: impl FnOnce(Sender<T>) -> Msg) -> Res<T> {
        let (tx, rx) = mpsc::channel();
        let gone = || EngineError::Other(GONE.into());
        self.0.send(make(tx)).map_err(|_| gone())?;
        rx.recv().map_err(|_| gone())
    }
}

impl Handle {
    fn ask<T>(&self, make: impl FnOnce(Sender<T>) -> Msg) -> Res<T> {
        let (tx, rx) = mpsc::channel();
        let gone = |_| EngineError::Other(GONE.into());
        self.to.send(make(tx)).map_err(|_| gone(()))?;
        rx.recv().map_err(|_| gone(()))
    }
    pub fn door(&self) -> Door {
        Door(self.to.clone())
    }
    /// The connections to MCP servers.
    pub fn servers(&self) -> Arc<Servers> {
        self.servers.clone()
    }
    /// Takes back an action that is done. Returns once that is saved, and the engine then
    /// tries until it has an answer. The inner error says why it cannot be undone.
    pub fn undo(&self, action: i64) -> Res<Result<(), String>> {
        self.ask(|tx| Msg::Undo(action, tx))
    }
    /// Pauses, resumes, retries or cancels a flow. Returns once that is saved. The inner error
    /// says why it cannot be.
    pub fn change_flow(&self, flow: i64, change: Change) -> Res<Result<(), String>> {
        self.ask(|tx| Msg::Flow(flow, change, tx))
    }
    /// Answers an open question by its number, in the place of the person who was asked.
    pub fn answer(&self, question: i64, text: &str) -> Res<Result<(), String>> {
        self.ask(|tx| Msg::Answer(question, text.into(), tx))
    }
    /// Saves an event and returns once it is saved. False means that it was saved before.
    pub fn event(&self, e: Incoming) -> Res<bool> {
        self.ask(|tx| Msg::Event(e.into(), tx))
    }
    /// The same for several, in their order. They can be saved together, so this is faster
    /// than one call for each.
    pub fn events<E: Into<Happened>>(&self, all: Vec<E>) -> Res<Vec<bool>> {
        let gone = || EngineError::Other(GONE.into());
        let mut answers = Vec::new();
        for e in all {
            let (tx, rx) = mpsc::channel();
            self.to.send(Msg::Event(e.into(), tx)).map_err(|_| gone())?;
            answers.push(rx);
        }
        let answers = answers.into_iter().map(|rx| rx.recv().map_err(|_| gone()));
        answers.collect()
    }
    /// Waits until only time can bring new work.
    pub fn idle(&self) -> Res<Idle> {
        self.ask(Msg::Idle)
    }
    /// Puts a new version of the program in place. Its rules apply at once to every action.
    /// The `Model` given at the start stays, so a program with other models needs a new start.
    pub fn replace(&self, program: Program) -> Res<Result<(), String>> {
        self.ask(|tx| Msg::Replace(Box::new(program), tx))
    }
    /// Reads the database between two steps.
    pub fn look<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> T + Send + 'static,
    ) -> Res<T> {
        self.ask(|tx| {
            Msg::Look(Box::new(move |c| {
                let _ = tx.send(f(c));
            }))
        })
    }
    /// Looks at the clock again. Needed when the clock has jumped.
    pub fn wake(&self) {
        let _ = self.to.send(Msg::Wake);
    }
    /// False once the engine has ended by itself. `stop` then gives the reason.
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
    /// Stops the engine and gives the error that ended it, if there was one.
    pub fn stop(mut self) -> Res<()> {
        self.end()
    }
    fn end(&mut self) -> Res<()> {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.to.send(Msg::Stop);
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err(EngineError::Other("the engine broke".into())),
            None => Ok(()),
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.end();
    }
}
