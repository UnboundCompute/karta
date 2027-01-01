//! The loop that runs one instruction after another.

use super::ask::Written;
use super::frame::Frame;
use super::methods::{as_list, method};
use super::undo::Undo;
use super::values::{NOT_A_LIST, TOO_LARGE, binary, join, matches};
use super::{End, Res, Turn, error, weigh};
use crate::program::{Code, Each, Op};
use crate::store::Fault;
use crate::value::Value;

impl<'a> Turn<'a> {
    /// Runs until the work pauses or ends. A failure goes to the innermost `try`.
    pub fn run(&mut self, main: &Code, f: &mut Frame) -> Res<End> {
        loop {
            match self.go(main, f) {
                Err(Fault::Error(why)) => {
                    if let Some(end) = self.caught(f, why)? {
                        return Ok(end);
                    }
                }
                end => return end,
            }
        }
    }

    fn go(&mut self, main: &Code, f: &mut Frame) -> Res<End> {
        let mut code = self.code(f, main)?;
        loop {
            self.spend(1)?;
            if self.clock.late && !self.clock.inside {
                return Ok(End::Moved);
            }
            let Some(op) = code.ops.get(f.now.pc) else {
                if let Some(end) = self.give_back(f)? {
                    return Ok(end);
                }
                code = self.code(f, main)?;
                continue;
            };
            f.now.pc += 1;
            match op {
                Op::Const(v) => {
                    let v = self.checked(v.clone())?;
                    f.push(v);
                }
                Op::Load(slot) => {
                    let v = f.now.local(*slot);
                    self.spend(weigh(&v).0)?;
                    f.push(v);
                }
                Op::Store(slot) => {
                    let v = f.pop()?;
                    f.set(*slot, v);
                }
                Op::Pop => {
                    f.pop()?;
                }
                Op::Bin(op) => {
                    let r = f.pop()?;
                    let l = f.pop()?;
                    let v = binary(*op, l, r)?;
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Not => match f.pop()? {
                    Value::Bool(b) => f.push(Value::Bool(!b)),
                    _ => return error("`not` needs true or false"),
                },
                Op::Neg => {
                    let v = match f.pop()? {
                        Value::Int(n) => n.checked_neg().map(Value::Int),
                        Value::Duration(n) => n.checked_neg().map(Value::Duration),
                        Value::Decimal(n) => Some(Value::Decimal(-n)),
                        _ => return error("`-` needs a number"),
                    };
                    match v {
                        Some(v) => f.push(v),
                        None => return error(TOO_LARGE),
                    }
                }
                Op::Jump(to) => f.now.pc = *to,
                Op::JumpIfFalse(to) => match f.pop()? {
                    Value::Bool(true) => {}
                    Value::Bool(false) => f.now.pc = *to,
                    _ => return error("A condition must be true or false"),
                },
                Op::JumpKeep { when, to } => match f.pop()? {
                    Value::Bool(b) if b == *when => {
                        f.push(Value::Bool(b));
                        f.now.pc = *to;
                    }
                    Value::Bool(_) => {}
                    _ => return error("`and` and `or` need true or false"),
                },
                Op::List(n) => {
                    let v = Value::List(f.pop_many(*n)?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Record(names) => {
                    let values = f.pop_many(names.len())?;
                    let v = Value::Record(names.iter().cloned().zip(values).collect());
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Context(n) => {
                    let v = Value::Context(f.pop_many(*n)?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Parts(n) => {
                    let v = Value::Context(f.pop_many(*n)?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Join(n) => {
                    let mut parts = f.pop_many(*n)?;
                    for part in &mut parts {
                        let v = std::mem::replace(part, Value::Unit);
                        *part = self.open(f, v)?;
                    }
                    let v = self.checked(join(parts))?;
                    f.push(v);
                }
                Op::Some => {
                    let v = Value::some(f.pop()?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Field(name) => {
                    let of = f.pop()?;
                    let v = self.part_of(f, of, name)?;
                    f.push(v);
                }
                Op::Method(name, n) => {
                    let args = f.pop_many(*n)?;
                    let of = f.pop()?;
                    self.spend(weigh(&of).0)?;
                    f.push(method(of, name, &args)?);
                }
                Op::Each { how, param, end } => {
                    let Value::List(items) = f.pop()? else {
                        return error(NOT_A_LIST);
                    };
                    let body = f.now.pc;
                    let v = self.each(main, f, *how, *param, items)?;
                    debug_assert!(body <= *end);
                    let v = self.checked(v)?;
                    f.push(v);
                    f.now.pc = *end;
                }
                Op::EndEach => return Ok(End::Done),
                Op::Match {
                    slot,
                    pattern,
                    fail,
                } => {
                    let v = f.now.local(*slot);
                    self.spend(weigh(&v).0)?;
                    if !matches(pattern, v, f) {
                        f.now.pc = *fail;
                    }
                }
                Op::NoMatch => return error("Nothing in this `match` fits the value"),
                Op::Next {
                    list,
                    index,
                    item,
                    end,
                } => {
                    let i = match f.now.locals.get(*index) {
                        Some(Value::Int(i)) => *i,
                        _ => 0,
                    };
                    let found = match f.now.locals.get(*list) {
                        Some(Value::List(items)) => {
                            usize::try_from(i).ok().and_then(|i| items.get(i)).cloned()
                        }
                        _ => return error(NOT_A_LIST),
                    };
                    match found {
                        Some(v) => {
                            self.spend(weigh(&v).0)?;
                            f.set(*item, v);
                            f.set(*index, Value::Int(i + 1));
                        }
                        None => f.now.pc = *end,
                    }
                }
                Op::Try => match f.pop()? {
                    Value::Variant(n, Some(v)) if matches!(&*n, "Some" | "Done" | "Answer") => {
                        f.push(*v);
                    }
                    Value::Variant(n, None) if n == "None" => {
                        return error("A value was missing");
                    }
                    other => return error(format!("It {}", other.ending())),
                },
                Op::Role => {
                    let v = self.role(f)?;
                    f.push(v);
                }
                Op::AsRole => {
                    let Value::Text(text) = f.pop()? else {
                        return error("A `role` must be a text");
                    };
                    f.push(Value::Role(text));
                }
                Op::Now => f.push(Value::Time(self.desk.now)),
                Op::Data { table, op } => self.data(f, *table, *op)?,
                Op::Rows { table, op } => self.rows(f, *table, op)?,
                Op::Count {
                    action,
                    inputs,
                    window,
                } => {
                    let window = match window {
                        true => match f.pop()? {
                            Value::Duration(ms) if ms >= 0 => Some(ms),
                            _ => return error("The time after `in:` must not be negative"),
                        },
                        false => None,
                    };
                    let values = f.pop_many(inputs.len())?;
                    let n = self.count(action, inputs, &values, window)?;
                    f.push(Value::Int(n));
                }
                Op::Reach { what, names } => {
                    let args = f.pop_many(names.len())?;
                    let v = self.reach(what, names, args)?;
                    f.push(v);
                }
                Op::Act {
                    action,
                    read,
                    inputs,
                } => {
                    let args = f.pop_many(inputs.as_ref().map_or(2, Vec::len))?;
                    let args = match inputs {
                        Some(_) => args,
                        None => match self.written(f, action, args, *read)? {
                            Written::Now(args) => args,
                            Written::Ask(id) => return Ok(End::Think(id)),
                            Written::Nothing => continue,
                        },
                    };
                    let (id, blocked) = self.act(f, action, inputs.as_deref(), args, *read)?;
                    self.changed(f, Undo::Act(id));
                    match (read, blocked) {
                        (false, _) => f.push(Value::Unit),
                        (true, None) => return Ok(End::Act(id)),
                        (true, Some(result)) => {
                            f.push(result);
                            return Ok(End::Again);
                        }
                    }
                }
                Op::Served => {
                    let (id, blocked) = self.served(f)?;
                    let Some(result) = blocked else {
                        return Ok(End::Act(id));
                    };
                    f.push(result);
                    return Ok(End::Again);
                }
                Op::Think => {
                    let Value::Context(parts) = f.pop()? else {
                        return error("`think` needs a `Context`");
                    };
                    return self.think(f, parts).map(End::Think);
                }
                Op::Ask(ask) => {
                    if let Some(id) = self.think_more(ask, f)? {
                        return Ok(End::Think(id));
                    }
                }
                Op::Wait => match f.pop()? {
                    Value::Duration(ms) if ms >= 0 => return Ok(End::Wait(ms)),
                    _ => return error("The time to wait must not be negative"),
                },
                Op::CancelAll => {
                    let who = self.who()?;
                    let names = self.desk.cancel_all(who.agent, who.work, self.spare()?)?;
                    self.touched.extend(names);
                    if who.work.is_some() {
                        return Ok(End::Cancelled);
                    }
                }
                Op::CancelName(base) => {
                    let who = self.who()?;
                    let desk = self.desk;
                    let names = desk.cancel_name(who.agent, base, who.work, self.spare()?)?;
                    self.touched.extend(names);
                    if let Some(work) = who.work
                        && self.is_cancelled(work)?
                    {
                        return Ok(End::Cancelled);
                    }
                }
                Op::CancelSelf => {
                    if let Some(work) = self.who()?.work {
                        self.desk.cancel_work(work, self.spare()?)?;
                    }
                    return Ok(End::Cancelled);
                }
                Op::Handled => self.handled = true,
                Op::Report => {
                    let v = f.pop()?;
                    let text = self.open(f, v)?.show();
                    self.desk.report(self.who()?.agent, &text)?;
                    f.push(Value::Unit);
                }
                Op::Do { work, inputs } => {
                    let inputs = f.pop_many(*inputs)?;
                    let id = self.start(*work, &inputs)?;
                    self.changed(f, Undo::Work(id));
                }
                Op::Return => {
                    if let Some(end) = self.give_back(f)? {
                        return Ok(end);
                    }
                    code = self.code(f, main)?;
                }
                Op::Call { func, inputs } => {
                    let inputs = f.pop_many(*inputs)?;
                    self.call(f, *func, inputs)?;
                    code = self.code(f, main)?;
                }
                Op::Parallel { func, captured } => {
                    let items = as_list(f.pop()?)?;
                    if items.is_empty() {
                        f.push(Value::List(items));
                    } else {
                        self.branches(f, *func, captured, items)?;
                        return Ok(End::Branches);
                    }
                }
                other => self.more(f, other)?,
            }
        }
    }

    fn each(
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
