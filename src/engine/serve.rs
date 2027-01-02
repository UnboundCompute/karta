//! The loop of the engine: takes in messages and runs the steps that are ready, in the order
//! that keeps every promise about a "stop".

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use super::group::After;
use super::{Engine, Idle, MINUTE, Msg, Res};
use crate::records::outside::{Key, Whose};
use crate::store::{EngineError, write_report};

/// Each part of a group ends after this many steps or this much time, whichever is first. So
/// no part can keep the others waiting, and a caller is not kept waiting for long.
const STEPS: usize = 256;
const PART: Duration = Duration::from_millis(20);
/// Tighter for sends, because the first of them was checked before all the others and the
/// save. In that time a new "stop" cannot hold it back any more.
const SENDS: usize = 32;
const SENDS_PART: Duration = Duration::from_millis(5);

fn millis(t: Duration) -> i64 {
    i64::try_from(t.as_millis()).unwrap_or(MINUTE) + 1
}

/// Runs a step again and again, as long as it finds something to do and the limits allow.
/// Says if it did anything.
fn repeat(steps: usize, time: Duration, mut step: impl FnMut() -> Res<bool>) -> Res<bool> {
    let end = Instant::now() + time;
    for n in 0..steps {
        if (n > 0 && Instant::now() >= end) || !step()? {
            return Ok(n > 0);
        }
    }
    Ok(true)
}

impl Engine {
    pub(super) fn serve(&self, from: &Receiver<Msg>) -> Res<()> {
        let mut waiting: Vec<Sender<Idle>> = Vec::new();
        loop {
            let busy = match self.fill(from, &mut waiting) {
                Ok(Some(busy)) => busy,
                Ok(None) | Err(EngineError::Stopped) => {
                    self.save()?;
                    self.outside.finish();
                    return Ok(());
                }
                Err(e) => return Err(e),
            };
            self.save()?;
            self.start_thinks()?;
            let ready = self.look_outside();
            if busy || ready || self.has_event()? || !self.later.borrow().is_empty() {
                continue;
            }
            let next = self.next_time()?;
            if !waiting.is_empty() && !self.is_out()? {
                for w in waiting.drain(..) {
                    let _ = w.send(Idle { next });
                }
            }
            let out = || {
                let sends = self.sends.borrow().values().min().copied();
                let thinks = self.thinks.borrow().values().map(|t| t.until).min();
                sends.into_iter().chain(thinks).min()
            };
            let next = next
                .into_iter()
                .chain(out())
                .chain([self.sweep.get().due])
                .chain(self.outside.retry().map(|t| self.now() + millis(t)))
                .min();
            // At most a minute, because the clock of the machine may be set.
            // What is due may wait for another database, which wakes this thread by itself.
            let least = if self.outside.is_out() { 20 } else { 1 };
            let sleep = next.map_or(MINUTE, |t| (t - self.now()).clamp(least, MINUTE));
            match from.recv_timeout(Duration::from_millis(sleep.unsigned_abs())) {
                Ok(msg) => self.later.borrow_mut().push_back(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    /// Runs the steps that are ready, as one group. Says if there may be more to do, or
    /// `None` if the engine should stop.
    ///
    /// The order matters. A send is checked against what is saved, so sends come last, and
    /// right after one more look at what has arrived. Nothing can be saved between the check
    /// of a send and the save of its group.
    fn fill(&self, from: &Receiver<Msg>, waiting: &mut Vec<Sender<Idle>>) -> Res<Option<bool>> {
        self.look_outside();
        // What the AI chose was saved with the group before this one.
        let moved = repeat(STEPS, PART, || self.step_move())?;
        let events = || repeat(STEPS, PART, || self.step_event());
        let Some(mut busy) = self.take_in(from, waiting)? else {
            return Ok(None);
        };
        busy |= moved | events()?;
        // Each of these is tried, so that none can keep the others from running.
        busy |= repeat(STEPS, PART, || self.step_timers())?;
        busy |= self.step_moved_case()?;
        busy |= repeat(STEPS, PART, || self.step_work())?;
        busy |= repeat(STEPS, PART, || self.step_asks())?;
        let Some(more) = self.take_in(from, waiting)? else {
            return Ok(None);
        };
        busy |= more | events()?;
        // A "stop" that is saved must win over a send that has not started, so no send starts
        // while there is an event that nobody has looked at. No new one is saved until the
        // sends had their turn, so a flood of events cannot hold them back for ever.
        self.behind.set(self.has_event()?);
        if !self.behind.get() {
            busy |= repeat(SENDS, SENDS_PART, || self.step_send())?;
            busy |= repeat(SENDS, SENDS_PART, || self.step_resend())?;
            busy |= repeat(SENDS, SENDS_PART, || self.step_undo())?;
        }
        Ok(Some(busy))
    }

    /// Takes in what has arrived, in its order. Says if there was anything, or `None` if the
    /// engine should stop.
    fn take_in(&self, from: &Receiver<Msg>, waiting: &mut Vec<Sender<Idle>>) -> Res<Option<bool>> {
        let mut kept = VecDeque::new();
        let mut go_on = true;
        let any = repeat(STEPS, PART, || {
            let msg = self.later.borrow_mut().pop_front();
            let Some(msg) = msg.or_else(|| from.try_recv().ok()) else {
                return Ok(false);
            };
            if self.behind.get() && matches!(msg, Msg::Event(..)) {
                kept.push_back(msg);
            } else {
                go_on = self.receive(msg, waiting)?;
            }
            Ok(go_on)
        })?;
        // These came before whatever is still there.
        let mut later = self.later.borrow_mut();
        kept.append(&mut later);
        *later = kept;
        Ok(go_on.then_some(any))
    }

    fn receive(&self, msg: Msg, waiting: &mut Vec<Sender<Idle>>) -> Res<bool> {
        match msg {
            Msg::Stop => return Ok(false),
            Msg::Wake => {}
            Msg::Look(f) => {
                // Only what is saved may be seen.
                self.save()?;
                f(&self.conn);
            }
            Msg::Idle(tx) => waiting.push(tx),
            Msg::Event(e, tx) => {
                let new = self.save_event(&e)?;
                self.after(After::Tell(tx, new));
            }
            Msg::Report(text) => {
                self.write("a report", |desk| {
                    write_report(desk.tx, desk.now, "", false, &text)?;
                    Ok::<_, EngineError>(())
                })?;
            }
            Msg::Undo(id, tx) => {
                let key = Key::new("take back", id);
                let whose = || self.whose_row("karta_actions", id);
                let done = self.apart(&key, whose, || {
                    let result = self.write("asking for an undo", |desk| {
                        desk.undo_action(id, desk.undo_batch(None)?)
                    });
                    let result = self.or_say(result)?;
                    self.after(After::Undoing(tx.clone(), result));
                    Ok(())
                })?;
                if done.is_none() {
                    self.hold(key, Msg::Undo(id, tx));
                }
            }
            Msg::Flow(id, change, tx) => {
                let key = Key::new("flow", id);
                let whose = || self.whose_row("karta_flows", id);
                let done = self.apart(&key, whose, || {
                    let result = self.or_say(self.change_flow(id, &change))?;
                    self.after(After::Undoing(tx.clone(), result));
                    Ok(())
                })?;
                if done.is_none() {
                    self.hold(key, Msg::Flow(id, change, tx));
                }
            }
            Msg::Answer(id, text, tx) => {
                let key = Key::new("answer", id);
                let done = self.apart(
                    &key,
                    || Ok(Whose::default()),
                    || {
                        let result =
                            self.write("an answer", |desk| desk.answer_question(id, &text));
                        let result = self.or_say(result)?;
                        self.after(After::Undoing(tx.clone(), result));
                        Ok(())
                    },
                )?;
                if done.is_none() {
                    self.hold(key, Msg::Answer(id, text, tx));
                }
            }
            Msg::Replace(program, tx) => {
                let result = self.install(*program)?;
                self.save()?;
                let _ = tx.send(result);
            }
            Msg::Sent(id, attempt, result, files) => {
                self.sends.borrow_mut().remove(&(id, attempt));
                self.ran(id, attempt, result, files)?;
            }
            Msg::Thought(id, thought) => self.thought(id, thought)?,
        }
        Ok(true)
    }
}
