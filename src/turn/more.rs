//! Instructions on records, lists and maps, and those of `fail` and `try`.

use super::frame::Frame;
use super::methods::as_list;
use super::parts::{append, cost, index, put, sort_by};
use super::time::came;
use super::values::is_about_missing;
use super::{Res, Turn, error, weigh};
use crate::outside::json;
use crate::program::Op;
use crate::value::Value;

impl<'a> Turn<'a> {
    pub(super) fn more(&mut self, f: &mut Frame, op: &Op) -> Res<()> {
        match op {
            Op::Came(event) => {
                let v = came(event, f.pop()?)?;
                f.push(v);
            }
            Op::Random { range } => {
                let v = super::random::random(f, *range, self.desk.outside)?;
                f.push(v);
            }
            Op::Tell { agent, event } => self.tell(f, agent, event.as_deref())?,
            Op::Map(n) => {
                let mut all = f.pop_many(n * 2)?.into_iter();
                let mut map: Vec<(Value, Value)> = Vec::with_capacity(*n);
                while let (Some(k), Some(v)) = (all.next(), all.next()) {
                    match map.iter_mut().find(|(old, _)| *old == k) {
                        Some(pair) => pair.1 = v,
                        None => map.push((k, v)),
                    }
                }
                let v = self.checked(Value::Map(map))?;
                f.push(v);
            }
            Op::Variant(name) => {
                let v = f.pop()?;
                let v = self.checked(Value::variant(name, Some(v)))?;
                f.push(v);
            }
            Op::Index => {
                let at = f.pop()?;
                let of = f.pop()?;
                self.spend(cost(&of))?;
                let v = index(&of, &at)?;
                f.push(v);
            }
            Op::Find => {
                let at = f.pop()?;
                let of = f.pop()?;
                self.spend(cost(&of))?;
                f.push(json::find(of, &at).or_else(error)?);
            }
            Op::Maybe(name) => {
                let of = f.pop()?;
                f.push(json::maybe(of, name.as_deref()).or_else(error)?);
            }
            Op::Item(slot) => {
                let at = f.pop()?;
                let v = {
                    let Some(of) = f.now.locals.get(*slot) else {
                        return error("The program is damaged: a value is missing");
                    };
                    if !matches!(of, Value::List(_)) {
                        self.spend(cost(of))?;
                    }
                    index(of, &at)?
                };
                self.spend(weigh(&v).0)?;
                f.push(v);
            }
            Op::Part(slot, name) => {
                let mut of = f.now.locals.get(*slot).unwrap_or(&Value::Unit);
                if let Value::Variant(n, Some(v)) = of
                    && n == "Some"
                    && !is_about_missing(name)
                {
                    of = v;
                }
                if let Value::Ref(..) = of {
                    let of = of.clone();
                    let v = self.part_of(f, of, name)?;
                    f.push(v);
                    return Ok(());
                }
                let v = match (of, name.as_str()) {
                    (Value::List(l), "size") => {
                        Value::Int(i64::try_from(l.len()).unwrap_or(i64::MAX))
                    }
                    (Value::List(l), "is_empty") => Value::Bool(l.is_empty()),
                    (Value::List(l), "first") => one(l.first()),
                    (Value::List(l), "last") => one(l.last()),
                    (Value::Record(_), name) if of.field(name).is_some() => {
                        of.field(name).cloned().unwrap_or(Value::Unit)
                    }
                    _ => {
                        self.spend(weigh(of).0)?;
                        match self.clocked(of, name, &[]) {
                            Some(v) => v?,
                            None => super::values::field(of.clone(), name)?,
                        }
                    }
                };
                self.spend(weigh(&v).0)?;
                f.push(v);
            }
            Op::Take(slot) => {
                let v = match f.now.locals.get_mut(*slot) {
                    Some(v) => std::mem::replace(v, Value::Unit),
                    None => Value::Unit,
                };
                let v = self.checked(v)?;
                f.push(v);
            }
            Op::Append(slot) => {
                let v = f.pop()?;
                self.spend(weigh(&v).0)?;
                match f.now.locals.get_mut(*slot) {
                    Some(of) => append(of, v)?,
                    None => return error("The program is damaged: a list is missing"),
                }
            }
            Op::SortBy => {
                let keys = as_list(f.pop()?)?;
                let items = as_list(f.pop()?)?;
                self.spend(keys.len() * 2)?;
                f.push(Value::List(sort_by(items, keys)?));
            }
            Op::Quiet(on) => {
                let n = f.now.quiet;
                f.now.quiet = if *on { n + 1 } else { n.saturating_sub(1) };
            }
            Op::Change => {
                let v = self.change_record(f)?;
                f.push(v);
            }
            Op::Remove => {
                self.remove_record(f)?;
                f.push(Value::Unit);
            }
            Op::Changes => {
                let v = self.record_changes(f)?;
                let v = self.checked(v)?;
                f.push(v);
            }
            Op::Forget => {
                let person = f.pop()?;
                self.forget(&person)?;
                let work = self.who()?.work;
                self.still_kept(f, work)?;
                f.push(Value::Unit);
            }
            Op::Put { slot, path, op } => {
                let new = f.pop()?;
                let places = f.pop_many(path.iter().filter(|p| p.is_none()).count())?;
                let (parts, depth) = weigh(&new);
                self.spend(parts)?;
                if depth + 3 * path.len() > super::MAX_DEPTH {
                    return error(super::TOO_DEEP);
                }
                let Some(of) = f.now.locals.get_mut(*slot) else {
                    return error("The program is damaged: a value is missing");
                };
                if !path.is_empty() {
                    self.spend(cost(of))?;
                }
                put(of, path, &places, *op, new)?;
                if matches!(of, Value::Text(_)) {
                    let (parts, _) = weigh(of);
                    self.fits(parts)?;
                }
            }
            Op::Fail => {
                let why = f.pop()?.show();
                if let Some(hands) = &mut self.outside {
                    hands.said = true;
                }
                return error(why);
            }
            Op::TryBegin { to, inner } => self.open_try(f, *to, *inner),
            Op::TryEnd => {
                f.now.tries.pop();
            }
            Op::File { image } => {
                let Value::Text(path) = f.pop()? else {
                    return error("The path of a file must be a text");
                };
                let file = self.file(&path, *image)?;
                f.push(file);
            }
            Op::Decode { image } => {
                let (data, name) = (f.pop()?.show(), f.pop()?.show());
                match crate::ai::decoded(&name, &data, *image) {
                    Ok(file) => {
                        let file = self.take(file)?;
                        f.push(file);
                    }
                    Err(why) => return error(why),
                }
            }
            Op::Files => {
                let mut files = Vec::new();
                one_by_one(f.pop()?, &mut files);
                f.push(Value::Context(files));
            }
            Op::Chat => {
                let chat = self.chat(f)?;
                f.push(chat);
            }
            Op::Config(name) => match self.desk.settings.values.get(name) {
                Some(v) => f.push(v.clone()),
                None => return error(format!("`config.yaml` no longer has the value `{name}`")),
            },
            Op::Group(name) => match self.desk.settings.group(name) {
                Some(v) => f.push(v),
                None => return error(format!("`config.yaml` no longer has the group `{name}`")),
            },
            Op::Service { back } => {
                let (last, first) = (f.pop()?.show(), f.pop()?.show());
                let settings = self.desk.settings;
                f.push(match back {
                    true => Value::Id(settings.id_in(&last, &first)?),
                    false => Value::Person(settings.person_in(&first, last.trim())),
                });
            }
            other => return self.about_case(f, other),
        }
        Ok(())
    }
}

fn one(v: Option<&Value>) -> Value {
    v.cloned().map_or_else(Value::none, Value::some)
}

/// The values in lists and in values that may be missing.
fn one_by_one(v: Value, out: &mut Vec<Value>) {
    match v {
        Value::List(all) => all.into_iter().for_each(|v| one_by_one(v, out)),
        Value::Variant(_, None) => {}
        Value::Variant(_, Some(v)) => one_by_one(*v, out),
        one => out.push(one),
    }
}
