//! Waiting for an event.

use super::frame::Frame;
use super::{End, Res, Turn, error};
use crate::program::{KEY_SLOT, START_SLOT};
use crate::value::Value;

impl<'a> Turn<'a> {
    /// Takes the longest time to wait from the stack, if there is one.
    pub(super) fn wait_event(
        &mut self,
        f: &mut Frame,
        event: &str,
        cond: Option<&(usize, Vec<(usize, usize)>)>,
        timed: bool,
    ) -> Res<End> {
        let time = match timed {
            true => Some(time(f.pop()?)?),
            false => None,
        };
        // It may begin to wait again, for a new program. The time goes on from the first time.
        let time = time.map(|ms| {
            let now = self.desk.now;
            now.max(f.waits_since(now).saturating_add(ms)) - now
        });
        let who = self.who()?;
        let Some(work) = who.work else {
            return error("A case cannot use `wait`");
        };
        let cond = match cond {
            None => None,
            Some((func, captured)) => {
                let (key, start) = (f.now.local(KEY_SLOT), f.now.local(START_SLOT));
                let mut cond = Frame::call(self.program, *func, key, start, vec![Value::Unit])?;
                for (from, to) in captured {
                    cond.set(*to, f.now.local(*from));
                }
                Some(self.save(&cond)?)
            }
        };
        self.desk.add_wait(work, who.agent, event, cond)?;
        self.let_go_all(f)?;
        Ok(End::Wait(time))
    }

    /// Before it waits: nobody can do what it waits for without having been told, and it may
    /// wait in a loop that never ends.
    pub(super) fn let_go_all(&self, f: &Frame) -> Res<()> {
        if let Some(flow) = f.flow_id() {
            self.desk.let_go(flow, None)?;
        }
        Ok(())
    }
}

pub(super) fn time(v: Value) -> Res<i64> {
    match v {
        Value::Duration(ms) if ms >= 0 => Ok(ms),
        _ => error("The time to wait must not be negative"),
    }
}

pub(super) fn came(event: &str, v: Value) -> Res<Value> {
    match v {
        Value::Variant(_, Some(v)) => Ok(*v),
        _ => error(format!("No `{event}` came in time")),
    }
}
