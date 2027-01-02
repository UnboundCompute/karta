//! Calling functions of the program.
//!
//! A call is a value in the frame, never a call of this engine's own code. So a function can
//! pause anywhere, be saved with everything that waits for it, and go on after a crash.

use super::frame::{Call, Frame};
use super::{End, Res, Turn, error};
use crate::program::{Code, FIRST_SLOT, Fun, KEY_SLOT, Program, START_SLOT};
use crate::value::Value;

/// Calls that may wait for each other. Without an end, a function that only calls itself
/// would fill the memory.
const MAX_CALLS: usize = 2000;

fn fun(program: &Program, func: usize) -> Res<&Fun> {
    match program.fns.get(func) {
        Some(f) => Ok(f),
        None => error("The program is damaged: unknown function"),
    }
}

impl Call {
    fn new(
        program: &Program,
        func: usize,
        key: Value,
        start: Value,
        inputs: Vec<Value>,
    ) -> Res<Call> {
        let f = fun(program, func)?;
        if inputs.len() != f.params.len() {
            return error(format!("`{}` was given the wrong number of inputs", f.name));
        }
        let mut call = Call {
            func: Some(func),
            locals: Vec::with_capacity(f.code.slots),
            ..Call::default()
        };
        call.set(KEY_SLOT, key);
        call.set(START_SLOT, start);
        for (i, v) in inputs.into_iter().enumerate() {
            call.set(FIRST_SLOT + i, v);
        }
        Ok(call)
    }
}

impl Frame {
    /// A frame that runs one function, for an engine part that wants its result.
    ///
    /// Give it to `Turn::run_part` with any code, which is not used. `End::Done` leaves the value
    /// for `Frame::result`. Any other end is a pause: save the frame, and when the awaited
    /// value is there, `push` it and run again. A failure comes back as `Fault::Error`.
    pub fn call(
        program: &Program,
        func: usize,
        key: Value,
        start: Value,
        inputs: Vec<Value>,
    ) -> Res<Frame> {
        Ok(Frame {
            now: Call::new(program, func, key, start, inputs)?,
            ..Frame::default()
        })
    }
}

impl<'a> Turn<'a> {
    /// The code of the call that runs now. `main` is the code of the work itself.
    pub(super) fn code<'c>(&self, f: &Frame, main: &'c Code) -> Res<&'c Code>
    where
        'a: 'c,
    {
        match f.now.func {
            None => Ok(main),
            Some(func) => Ok(&fun(self.program, func)?.code),
        }
    }

    /// Puts a call on top. The code that runs now goes on when it has ended.
    pub(super) fn call(&mut self, f: &mut Frame, func: usize, inputs: Vec<Value>) -> Res<()> {
        if f.callers.len() >= MAX_CALLS {
            return error("The functions call each other without an end");
        }
        let (key, start) = (f.now.local(KEY_SLOT), f.now.local(START_SLOT));
        let call = Call::new(self.program, func, key, start, inputs)?;
        f.callers.push(std::mem::replace(&mut f.now, call));
        Ok(())
    }

    /// Ends the call that runs now. Gives a reason to stop if the code below must not go on:
    /// because there is none, or because the engine made this call.
    pub(super) fn give_back(&mut self, f: &mut Frame) -> Res<Option<End>> {
        if f.callers.is_empty() {
            return Ok(Some(End::Done));
        }
        let (mut v, guard) = (f.result(), f.now.guard);
        if guard.is_some() {
            // While the call is still there, so that a failure takes its changes back.
            v = self.open_ids(f, v)?;
        }
        if let Some(caller) = f.callers.pop() {
            f.now = caller;
        }
        if guard.is_some() {
            if let Some(from) = guard.filter(|_| f.tools_stay) {
                self.settle_notes(f, from)?;
            }
            return Ok(Some(End::Given(Value::variant("Done", Some(v)))));
        }
        f.push(v);
        Ok(None)
    }
}
