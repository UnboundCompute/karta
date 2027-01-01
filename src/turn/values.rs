//! Plain values: patterns, operators, fields and methods.

use super::frame::Frame;
use super::{Res, error};
use crate::ast::BinOp;
use crate::outside::{Hidden, json};
use crate::program::Pat;
use crate::value::Value;

pub(super) const TOO_LARGE: &str = "This calculation gives a number that is too large";
pub(super) const NOT_A_LIST: &str = "This needs a list";

pub(super) fn matches(p: &Pat, v: Value, f: &mut Frame) -> bool {
    match (p, v) {
        (Pat::Any, _) => true,
        (Pat::Bind(slot), v) => {
            f.set(*slot, v);
            true
        }
        (Pat::Equals(w), v) => *w == v,
        (Pat::Variant(n, inner), Value::Variant(m, payload)) => {
            *n == m
                && match (inner, payload) {
                    (Some(p), Some(v)) => matches(p, *v, f),
                    (Some(_), None) => false,
                    (None, _) => true,
                }
        }
        _ => false,
    }
}

/// A text with a secret in it is a secret too.
pub(super) fn join(parts: Vec<Value>) -> Value {
    if parts.iter().any(|p| matches!(p, Value::Hidden(_))) {
        return Value::Hidden(Hidden::join(parts));
    }
    Value::Text(parts.iter().map(Value::show).collect())
}

pub(super) fn binary(op: BinOp, l: Value, r: Value) -> Res<Value> {
    use BinOp::*;
    use Value as V;
    let order = |a: &i64, b: &i64| match op {
        Lt => Some(a < b),
        Le => Some(a <= b),
        Gt => Some(a > b),
        Ge => Some(a >= b),
        _ => None,
    };
    if let (V::Int(a), V::Int(b)) | (V::Duration(a), V::Duration(b)) | (V::Time(a), V::Time(b)) =
        (&l, &r)
        && let Some(b) = order(a, b)
    {
        return Ok(V::Bool(b));
    }
    let done = match (op, l, r) {
        (Eq, l, r) => return Ok(V::Bool(l == r)),
        (Ne, l, r) => return Ok(V::Bool(l != r)),
        (In, l, V::List(items)) => return Ok(V::Bool(items.contains(&l))),
        (Div | Rem, V::Int(_) | V::Duration(_), V::Int(0)) => {
            return error("A number was divided by zero");
        }
        (Add, V::Int(a), V::Int(b)) => a.checked_add(b).map(V::Int),
        (Sub, V::Int(a), V::Int(b)) => a.checked_sub(b).map(V::Int),
        (Mul, V::Int(a), V::Int(b)) => a.checked_mul(b).map(V::Int),
        (Div, V::Int(a), V::Int(b)) => a.checked_div(b).map(V::Int),
        (Rem, V::Int(a), V::Int(b)) => a.checked_rem(b).map(V::Int),
        (Add, V::Duration(a), V::Duration(b)) => a.checked_add(b).map(V::Duration),
        (Sub, V::Duration(a), V::Duration(b)) => a.checked_sub(b).map(V::Duration),
        (Mul, V::Duration(a), V::Int(b)) => a.checked_mul(b).map(V::Duration),
        (Div, V::Duration(a), V::Int(b)) => a.checked_div(b).map(V::Duration),
        (Add, V::Time(a), V::Duration(b)) => a.checked_add(b).map(V::Time),
        (Sub, V::Time(a), V::Duration(b)) => a.checked_sub(b).map(V::Time),
        (Sub, V::Time(a), V::Time(b)) => a.checked_sub(b).map(V::Duration),
        (Add, V::Text(a), V::Text(b)) => Some(V::Text(a + &b)),
        (Add, l @ (V::Text(_) | V::Hidden(_)), r @ (V::Text(_) | V::Hidden(_))) => {
            Some(join(vec![l, r]))
        }
        (Add, V::List(mut a), V::List(b)) => {
            a.extend(b);
            Some(V::List(a))
        }
        _ => return error("This calculation does not work with these values"),
    };
    done.map_or_else(|| error(TOO_LARGE), Ok)
}

pub(super) fn field(v: Value, name: &str) -> Res<Value> {
    let v = match v {
        Value::Variant(n, Some(inner)) if n == "Some" => *inner,
        Value::Variant(n, None) if n == "None" => {
            return error(format!("There is no record to read `{name}` from"));
        }
        other => other,
    };
    let len = |n: usize| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
    Ok(match (v, name) {
        (Value::Json(j), _) => return json::field(j, name).or_else(error),
        (v @ Value::Record(_), _) => match v.field(name) {
            Some(v) => v.clone(),
            // The one field that the record of an answer can be without.
            None if name == "json" => return error("The answer of the service is not JSON"),
            None => return error(format!("The record has no field `{name}`")),
        },
        (Value::Text(s), "size") => len(s.chars().count()),
        (Value::Text(s), "is_empty") => Value::Bool(s.is_empty()),
        (Value::Text(s), "lower") => Value::Text(s.to_lowercase()),
        (Value::Text(s), "upper") => Value::Text(s.to_uppercase()),
        (Value::Text(s), "trim") => Value::text(s.trim()),
        (Value::List(l), "size") => len(l.len()),
        (Value::List(l), "is_empty") => Value::Bool(l.is_empty()),
        (Value::List(l), "first") => l.into_iter().next().map_or_else(Value::none, Value::some),
        (Value::List(l), "last") => l
            .into_iter()
            .next_back()
            .map_or_else(Value::none, Value::some),
        (Value::Person(p), "address") => Value::Text(p),
        (Value::Person(p), "id") => Value::Id(p),
        (Value::Int(n), unit) => match crate::parser::unit_ms(unit).map(|ms| n.checked_mul(ms)) {
            Some(Some(ms)) => Value::Duration(ms),
            Some(None) => return error("This length of time is too large"),
            None => return error(format!("A number has no field `{name}`")),
        },
        _ => return error(format!("This value has no field `{name}`")),
    })
}

pub(super) fn method(of: Value, name: &str, args: &[Value]) -> Res<Value> {
    // Case and outer spaces do not matter: "Stop" typed on a phone is still "stop".
    let fold = |s: &str| s.trim().to_lowercase();
    Ok(match (of, name, args) {
        (Value::Text(s), "is", [Value::Text(t)]) => Value::Bool(fold(&s) == fold(t)),
        (Value::Text(s), "has", [Value::Text(t)]) => {
            Value::Bool(s.to_lowercase().contains(&t.to_lowercase()))
        }
        (Value::Text(s), "has_word", [Value::Text(t)]) => {
            let words = |s: &str| -> Vec<String> {
                s.to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .map(String::from)
                    .collect()
            };
            let wanted = words(t);
            let found = !wanted.is_empty() && words(&s).windows(wanted.len()).any(|w| w == wanted);
            Value::Bool(found)
        }
        (v @ (Value::Json(_) | Value::Record(_)), "has", [Value::Text(n)]) => {
            Value::Bool(json::has(&v, n))
        }
        (v, "as_json", []) => Value::Json(json::write(&v, false)),
        (Value::List(l), "has", [v]) => Value::Bool(l.contains(v)),
        (Value::List(mut l), "take", [Value::Int(n)]) => {
            l.truncate(usize::try_from(*n).unwrap_or(0));
            Value::List(l)
        }
        _ => return error(format!("`{name}` does not work with this value")),
    })
}
