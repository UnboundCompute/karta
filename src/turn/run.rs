//! The loop that runs one instruction after another.

use super::frame::Frame;
use super::values::{NOT_A_LIST, TOO_LARGE, binary, field, matches, method};
use super::{End, Res, Turn, error, weigh};
use crate::program::{Code, Each, Op};
use crate::value::Value;

impl<'a> Turn<'a> {
    pub fn run(&mut self, code: &Code, f: &mut Frame) -> Res<End> {
        let pop = |f: &mut Frame| match f.stack.pop() {
            Some(v) => Ok(v),
            None => error("The program is damaged: a value is missing"),
        };
        let pop_many = |f: &mut Frame, n: usize| match f.stack.len().checked_sub(n) {
            Some(at) => Ok(f.stack.split_off(at)),
            None => error("The program is damaged: values are missing"),
        };
        loop {
            self.spend(1)?;
            let Some(op) = code.ops.get(f.pc) else {
                return Ok(End::Done);
            };
            f.pc += 1;
            match op {
                Op::Const(v) => {
                    let v = self.checked(v.clone())?;
                    f.push(v);
                }
                Op::Load(slot) => {
                    let v = f.locals.get(*slot).cloned().unwrap_or(Value::Unit);
                    self.spend(weigh(&v).0)?;
                    f.push(v);
                }
                Op::Store(slot) => {
                    let v = pop(f)?;
                    f.set(*slot, v);
                }
                Op::Pop => {
                    pop(f)?;
                }
                Op::Bin(op) => {
                    let r = pop(f)?;
                    let l = pop(f)?;
                    let v = binary(*op, l, r)?;
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Not => match pop(f)? {
                    Value::Bool(b) => f.push(Value::Bool(!b)),
                    _ => return error("`not` needs true or false"),
                },
                Op::Neg => {
                    let v = match pop(f)? {
                        Value::Int(n) => n.checked_neg().map(Value::Int),
                        Value::Duration(n) => n.checked_neg().map(Value::Duration),
                        _ => return error("`-` needs a number"),
                    };
                    match v {
                        Some(v) => f.push(v),
                        None => return error(TOO_LARGE),
                    }
                }
                Op::Jump(to) => f.pc = *to,
                Op::JumpIfFalse(to) => match pop(f)? {
                    Value::Bool(true) => {}
                    Value::Bool(false) => f.pc = *to,
                    _ => return error("A condition must be true or false"),
                },
                Op::JumpKeep { when, to } => match pop(f)? {
                    Value::Bool(b) if b == *when => {
                        f.push(Value::Bool(b));
                        f.pc = *to;
                    }
                    Value::Bool(_) => {}
                    _ => return error("`and` and `or` need true or false"),
                },
                Op::List(n) => {
                    let v = Value::List(pop_many(f, *n)?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Record(names) => {
                    let values = pop_many(f, names.len())?;
                    let v = Value::Record(names.iter().cloned().zip(values).collect());
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Context(n) => {
                    let v = Value::Context(pop_many(f, *n)?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Join(n) => {
                    let text: String = pop_many(f, *n)?.iter().map(Value::show).collect();
                    let v = self.checked(Value::Text(text))?;
                    f.push(v);
                }
                Op::Some => {
                    let v = Value::some(pop(f)?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Field(name) => {
                    let v = field(pop(f)?, name)?;
                    f.push(v);
                }
                Op::Method(name, n) => {
                    let args = pop_many(f, *n)?;
                    let of = pop(f)?;
                    self.spend(weigh(&of).0)?;
                    f.push(method(of, name, &args)?);
                }
                Op::Each { how, param, end } => {
                    let Value::List(items) = pop(f)? else {
                        return error(NOT_A_LIST);
                    };
                    let body = f.pc;
                    let v = self.each(code, f, *how, *param, items)?;
                    debug_assert!(body <= *end);
                    let v = self.checked(v)?;
                    f.push(v);
                    f.pc = *end;
                }
                Op::EndEach => return Ok(End::Done),
                Op::Match {
                    slot,
                    pattern,
                    fail,
                } => {
                    let v = f.locals.get(*slot).cloned().unwrap_or(Value::Unit);
                    self.spend(weigh(&v).0)?;
                    if !matches(pattern, v, f) {
                        f.pc = *fail;
                    }
                }
                Op::NoMatch => return error("Nothing in this `match` fits the value"),
                Op::Next {
                    list,
                    index,
                    item,
                    end,
                } => {
                    let i = match f.locals.get(*index) {
                        Some(Value::Int(i)) => *i,
                        _ => 0,
                    };
                    let found = match f.locals.get(*list) {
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
                        None => f.pc = *end,
                    }
                }
                Op::Try => match pop(f)? {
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
                    let Value::Text(text) = pop(f)? else {
                        return error("A `role` must be a text");
                    };
                    f.push(Value::Role(text));
                }
                Op::Now => f.push(Value::Time(self.desk.now)),
                Op::Data { table, op } => self.data(f, *table, *op)?,
                Op::Count {
                    action,
                    inputs,
                    window,
                } => {
                    let window = match window {
                        true => match pop(f)? {
                            Value::Duration(ms) if ms >= 0 => Some(ms),
                            _ => return error("The time after `in:` must not be negative"),
                        },
                        false => None,
                    };
                    let values = pop_many(f, inputs.len())?;
                    let n = self.count(action, inputs, &values, window)?;
                    f.push(Value::Int(n));
                }
                Op::Act { action, read } => {
                    let mut args = pop_many(f, 2)?;
                    match args.get(1) {
                        // This instruction runs again once the answer is there.
                        Some(Value::Stream(q)) => {
                            let end = self.ask_live(action, &args[0], q).map(End::Think);
                            f.push(args.swap_remove(0));
                            f.pc -= 1;
                            return end;
                        }
                        Some(Value::Variant(name, text)) if name == "Answer" => {
                            args[1] = text.as_deref().cloned().unwrap_or(Value::Unit);
                        }
                        Some(other @ Value::Variant(..)) => {
                            let why =
                                format!("There is no text to send: an AI call {}", other.ending());
                            if *read {
                                f.push(Value::variant("Failed", Some(Value::Text(why))));
                            } else {
                                let who = self.who()?;
                                self.desk.report(who.agent, &why)?;
                                f.push(Value::Unit);
                            }
                            continue;
                        }
                        _ => {}
                    }
                    let (id, blocked) = self.act(action, args, *read)?;
                    match (read, blocked) {
                        (false, _) => f.push(Value::Unit),
                        (true, None) => return Ok(End::Act(id)),
                        (true, Some(result)) => {
                            f.push(result);
                            return Ok(End::Again);
                        }
                    }
                }
                Op::Think => {
                    let Value::Context(parts) = pop(f)? else {
                        return error("`think` needs a `Context`");
                    };
                    return self.think(&parts).map(End::Think);
                }
                Op::Ask(ask) => {
                    if let Some(id) = self.think_more(ask, f)? {
                        return Ok(End::Think(id));
                    }
                }
                Op::File { image } => {
                    let Value::Text(path) = pop(f)? else {
                        return error("The path of a file must be a text");
                    };
                    let file = self.file(&path, *image)?;
                    f.push(file);
                }
                Op::Chat => {
                    let chat = self.chat(f)?;
                    f.push(chat);
                }
                Op::Config(name) => match self.desk.settings.values.get(name) {
                    Some(v) => f.push(v.clone()),
                    None => {
                        return error(format!("`config.yaml` no longer has the value `{name}`"));
                    }
                },
                Op::Group(name) => match self.desk.settings.group(name) {
                    Some(v) => f.push(v),
                    None => {
                        return error(format!("`config.yaml` no longer has the group `{name}`"));
                    }
                },
                Op::Wait => match pop(f)? {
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
                    let text = pop(f)?.show();
                    self.desk.report(self.who()?.agent, &text)?;
                    f.push(Value::Unit);
                }
                Op::Do { work, inputs } => {
                    let inputs = pop_many(f, *inputs)?;
                    self.start(*work, &inputs)?;
                }
                Op::Return => return Ok(End::Done),
            }
        }
    }

    fn each(
        &mut self,
        code: &Code,
        f: &mut Frame,
        how: Each,
        param: usize,
        items: Vec<Value>,
    ) -> Res<Value> {
        let body = f.pc;
        let mut out = Vec::new();
        for item in items {
            self.spend(weigh(&item).0)?;
            f.set(param, item.clone());
            f.pc = body;
            self.run(code, f)?;
            match (how, f.result()) {
                (Each::Map, v) => out.push(v),
                (Each::Any, Value::Bool(true)) => return Ok(Value::Bool(true)),
                (Each::All, Value::Bool(false)) => return Ok(Value::Bool(false)),
                (Each::Filter, Value::Bool(true)) => out.push(item),
                (_, Value::Bool(_)) => {}
                _ => return error("This test must be true or false"),
            }
        }
        Ok(match how {
            Each::Any => Value::Bool(false),
            Each::All => Value::Bool(true),
            Each::Filter | Each::Map => Value::List(out),
        })
    }
}
