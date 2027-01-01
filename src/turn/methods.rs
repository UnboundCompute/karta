//! What texts, lists, maps and numbers can do.

use rust_decimal::{Decimal, RoundingStrategy};

use super::parts::{compare, sort_by};
use super::values::{NOT_A_LIST, TOO_LARGE, binary};
use super::{MAX_PARTS, Res, TOO_MUCH, error};
use crate::ast::BinOp;
use crate::outside::json;
use crate::value::Value;

fn len(n: usize) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

/// A count or place that may be negative or too large, which then means the nearest end.
fn near(n: i64, size: usize) -> usize {
    usize::try_from(n.max(0)).unwrap_or(size).min(size)
}

pub(super) fn method(of: Value, name: &str, args: &[Value]) -> Res<Value> {
    match of {
        of if name == "as_json" => Ok(Value::Json(json::write(&of, false))),
        Value::Json(_) | Value::Record(_) => match (name, args) {
            ("has", [Value::Text(n)]) => Ok(Value::Bool(json::has(&of, n))),
            _ => error(format!("`{name}` does not work with this value")),
        },
        Value::Text(s) => text(&s, name, args),
        Value::List(l) => list(l, name, args),
        Value::Map(m) => map(m, name, args),
        Value::Variant(..) => may_miss(of, name, args),
        Value::Int(_) | Value::Decimal(_) => number(of, name, args),
        _ => error(format!("`{name}` does not work with this value")),
    }
}

fn text(s: &str, name: &str, args: &[Value]) -> Res<Value> {
    // Case and outer spaces do not matter: "Stop" typed on a phone is still "stop".
    let fold = |s: &str| s.trim().to_lowercase();
    let parts = |it: &mut dyn Iterator<Item = &str>| Value::List(it.map(Value::text).collect());
    Ok(match (name, args) {
        ("size", []) => len(s.chars().count()),
        ("is_empty", []) => Value::Bool(s.is_empty()),
        ("lower", []) => Value::Text(s.to_lowercase()),
        ("upper", []) => Value::Text(s.to_uppercase()),
        ("trim", []) => Value::text(s.trim()),
        ("lines", []) => parts(&mut s.lines()),
        ("words", []) => parts(&mut s.split_whitespace()),
        ("to_int", []) => option(s.trim().parse().ok().map(Value::Int)),
        ("to_decimal", []) => option(s.trim().parse().ok().map(Value::Decimal)),
        ("is", [Value::Text(t)]) => Value::Bool(fold(s) == fold(t)),
        ("has", [Value::Text(t)]) => Value::Bool(s.to_lowercase().contains(&t.to_lowercase())),
        ("has_word", [Value::Text(t)]) => {
            let words = |s: &str| -> Vec<String> {
                s.to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .map(String::from)
                    .collect()
            };
            let wanted = words(t);
            let found = !wanted.is_empty() && words(s).windows(wanted.len()).any(|w| w == wanted);
            Value::Bool(found)
        }
        ("contains", [Value::Text(t)]) => Value::Bool(s.contains(t.as_str())),
        ("starts_with", [Value::Text(t)]) => Value::Bool(s.starts_with(t.as_str())),
        ("ends_with", [Value::Text(t)]) => Value::Bool(s.ends_with(t.as_str())),
        ("split", [Value::Text(t)]) if t.is_empty() => {
            Value::List(s.chars().map(Value::text).collect())
        }
        ("split", [Value::Text(t)]) => parts(&mut s.split(t.as_str())),
        ("replace", [Value::Text(a), Value::Text(b)]) => {
            if s.len().saturating_mul(b.len().max(1)) / 16 > MAX_PARTS {
                return error(TOO_MUCH);
            }
            Value::Text(s.replace(a.as_str(), b))
        }
        ("find", [Value::Text(t)]) => {
            option(s.find(t.as_str()).map(|i| len(s[..i].chars().count())))
        }
        ("slice", [Value::Int(a), Value::Int(b)]) => {
            let size = s.chars().count();
            let (a, b) = (near(*a, size), near(*b, size));
            Value::Text(s.chars().skip(a).take(b.saturating_sub(a)).collect())
        }
        ("repeat", [Value::Int(n)]) => {
            let n = usize::try_from(*n.max(&0)).unwrap_or(usize::MAX);
            if s.len().saturating_mul(n) / 16 > MAX_PARTS {
                return error(TOO_MUCH);
            }
            Value::Text(s.repeat(if s.is_empty() { 0 } else { n }))
        }
        _ => return error(format!("A text has nothing called `{name}`")),
    })
}

/// For a value that may be missing.
fn may_miss(of: Value, name: &str, args: &[Value]) -> Res<Value> {
    let inner = match of {
        Value::Variant(some, Some(v)) if some == "Some" => Some(*v),
        _ => None,
    };
    Ok(match (name, args) {
        ("is_some", []) => Value::Bool(inner.is_some()),
        ("is_none", []) => Value::Bool(inner.is_none()),
        ("or", [other]) => inner.unwrap_or_else(|| other.clone()),
        _ => return error(format!("This value has nothing called `{name}`")),
    })
}

fn option(v: Option<Value>) -> Value {
    v.map_or_else(Value::none, Value::some)
}

fn list(mut l: Vec<Value>, name: &str, args: &[Value]) -> Res<Value> {
    let size = l.len();
    Ok(match (name, args) {
        ("size", []) => len(size),
        ("is_empty", []) => Value::Bool(l.is_empty()),
        ("first", []) => option(l.into_iter().next()),
        ("last", []) => option(l.pop()),
        ("min" | "max" | "sort", []) => {
            if name == "sort" {
                return Ok(Value::List(sort_by(l.clone(), l)?));
            }
            let mut best: Option<Value> = None;
            for v in l {
                let Some(b) = &best else {
                    best = Some(v);
                    continue;
                };
                match compare(&v, b) {
                    None => return error("These values have no order among each other"),
                    Some(o) if (name == "min" && o.is_lt()) || (name == "max" && o.is_gt()) => {
                        best = Some(v);
                    }
                    _ => {}
                }
            }
            option(best)
        }
        ("sum", []) => return list(l, name, &[Value::Int(0)]),
        ("sum", [zero]) => {
            let add = |a, b| binary(BinOp::Add, a, b);
            return l.into_iter().try_fold(zero.clone(), add);
        }
        ("reverse", []) => {
            l.reverse();
            Value::List(l)
        }
        ("unique", []) => {
            let mut out: Vec<Value> = Vec::new();
            for v in l {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
            Value::List(out)
        }
        ("has" | "contains", [v]) => Value::Bool(l.contains(v)),
        ("index_of", [v]) => option(l.iter().position(|i| i == v).map(len)),
        ("take", [Value::Int(n)]) => {
            l.truncate(near(*n, size));
            Value::List(l)
        }
        ("skip", [Value::Int(n)]) => Value::List(l.split_off(near(*n, size))),
        ("slice", [Value::Int(a), Value::Int(b)]) => {
            l.truncate(near(*b, size));
            let size = l.len();
            Value::List(l.split_off(near(*a, size)))
        }
        ("join", [Value::Text(t)]) => {
            let all: Vec<String> = l.iter().map(Value::show).collect();
            let bytes = all.iter().map(String::len).sum::<usize>();
            if (bytes + t.len().saturating_mul(size)) / 16 > MAX_PARTS {
                return error(TOO_MUCH);
            }
            Value::Text(all.join(t))
        }
        _ => return error(format!("A list has nothing called `{name}`")),
    })
}

fn map(mut m: Vec<(Value, Value)>, name: &str, args: &[Value]) -> Res<Value> {
    Ok(match (name, args) {
        ("size", []) => len(m.len()),
        ("is_empty", []) => Value::Bool(m.is_empty()),
        ("keys", []) => Value::List(m.into_iter().map(|(k, _)| k).collect()),
        ("values", []) => Value::List(m.into_iter().map(|(_, v)| v).collect()),
        ("has" | "contains", [k]) => Value::Bool(m.iter().any(|(n, _)| n == k)),
        ("get", [k]) => option(m.into_iter().find(|(n, _)| n == k).map(|(_, v)| v)),
        ("without", [k]) => {
            m.retain(|(n, _)| n != k);
            Value::Map(m)
        }
        _ => return error(format!("A map has nothing called `{name}`")),
    })
}

fn number(n: Value, name: &str, args: &[Value]) -> Res<Value> {
    let whole = |d: Decimal| match i64::try_from(d) {
        Ok(n) => Ok(Value::Int(n)),
        Err(_) => error(TOO_LARGE),
    };
    Ok(match (n, name, args) {
        (Value::Int(n), "abs", []) => match n.checked_abs() {
            Some(n) => Value::Int(n),
            None => return error(TOO_LARGE),
        },
        (Value::Int(n), "to_decimal", []) => Value::Decimal(n.into()),
        // The code may have been checked before it was known to be a Decimal already.
        (n @ Value::Decimal(_), "to_decimal", []) => n,
        (Value::Decimal(n), "abs", []) => Value::Decimal(n.abs()),
        (Value::Decimal(n), "floor", []) => return whole(n.floor()),
        (Value::Decimal(n), "ceil", []) => return whole(n.ceil()),
        (Value::Decimal(n), "round", []) => return whole(rounded(n, 0)),
        (Value::Decimal(n), "round", [Value::Int(d)]) => {
            Value::Decimal(rounded(n, u32::try_from(*d).unwrap_or(0).min(28)))
        }
        _ => return error(format!("A number has nothing called `{name}`")),
    })
}

/// Half goes away from zero, as people do it with money.
fn rounded(n: Decimal, digits: u32) -> Decimal {
    n.round_dp_with_strategy(digits, RoundingStrategy::MidpointAwayFromZero)
}

/// For code that gives a list to something that needs one.
pub(super) fn as_list(v: Value) -> Res<Vec<Value>> {
    match v {
        Value::List(l) => Ok(l),
        _ => error(NOT_A_LIST),
    }
}
