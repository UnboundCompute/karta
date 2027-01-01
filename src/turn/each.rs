//! The tests and changes that run for each item of a list.

use super::frame::Frame;
use super::{Res, Turn, error, weigh};
use crate::program::{Code, Each};
use crate::value::Value;

impl Turn<'_> {
    pub(super) fn each(
        &mut self,
        main: &Code,
        f: &mut Frame,
        how: Each,
        param: usize,
        items: Vec<Value>,
    ) -> Res<Value> {
        let body = f.now.pc;
        // The list is held by this code, so it cannot be saved in the middle.
        let outer = std::mem::replace(&mut self.clock.inside, true);
        let mut out = Vec::new();
        for item in items {
            self.spend(weigh(&item).0)?;
            f.set(param, item.clone());
            f.now.pc = body;
            f.now.quiet += usize::from(how != Each::Map);
            self.run(main, f)?;
            f.now.quiet -= usize::from(how != Each::Map);
            match (how, f.result()) {
                (Each::Map, v) => out.push(v),
                (Each::Any, Value::Bool(true)) => {
                    self.clock.inside = outer;
                    return Ok(Value::Bool(true));
                }
                (Each::All, Value::Bool(false)) => {
                    self.clock.inside = outer;
                    return Ok(Value::Bool(false));
                }
                (Each::Filter, Value::Bool(true)) => out.push(item),
                (_, Value::Bool(_)) => {}
                _ => return error("This test must be true or false"),
            }
        }
        self.clock.inside = outer;
        Ok(match how {
            Each::Any => Value::Bool(false),
            Each::All => Value::Bool(true),
            Each::Filter | Each::Map => Value::List(out),
        })
    }
}
