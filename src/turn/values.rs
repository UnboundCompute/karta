//! Plain values: patterns, operators, fields and methods.

use super::frame::Frame;
use super::methods::method;
use super::parts::compare;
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
        (Pat::Parts(all), Value::Record(fields)) => {
            all.len() == fields.len() && all.iter().zip(fields).all(|(p, (_, v))| matches(p, v, f))
        }
        _ => false,
    }
}

/// A text with a secret in it is a secret too.
pub(super) fn join(parts: Vec<Value>) -> Value {
    if parts.iter().any(|p| matches!(p, Value::Hidden(_))) {
        return Value::Hidden(Hidden::join(parts));
    }
    Value::Text(parts.iter().map(Value::line).collect())
}

pub(super) fn binary(op: BinOp, l: Value, r: Value) -> Res<Value> {
    use BinOp::*;
    use Value as V;
    if matches!(op, Lt | Le | Gt | Ge)
        && let Some(o) = compare(&l, &r)
    {
        return Ok(V::Bool(match op {
            Lt => o.is_lt(),
            Le => o.is_le(),
            Gt => o.is_gt(),
            _ => o.is_ge(),
        }));
    }
    let (l, r) = match (l, r) {
        (V::Int(a), r @ V::Decimal(_)) => (V::Decimal(a.into()), r),
        (l @ V::Decimal(_), V::Int(b)) => (l, V::Decimal(b.into())),
        both => both,
    };
    let done = match (op, l, r) {
        (Eq, l, r) => return Ok(V::Bool(l == r)),
        (Ne, l, r) => return Ok(V::Bool(l != r)),
        (In, l, V::Map(m)) => return Ok(V::Bool(m.iter().any(|(k, _)| *k == l))),
        (In, V::Text(a), V::Text(b)) => return Ok(V::Bool(b.contains(&a))),
        (Div | Rem, V::Decimal(_), V::Decimal(b)) if b.is_zero() => {
            return error("A number was divided by zero");
        }
        (Add, V::Decimal(a), V::Decimal(b)) => a.checked_add(b).map(V::Decimal),
        (Sub, V::Decimal(a), V::Decimal(b)) => a.checked_sub(b).map(V::Decimal),
        (Mul, V::Decimal(a), V::Decimal(b)) => a.checked_mul(b).map(V::Decimal),
        (Div, V::Decimal(a), V::Decimal(b)) => a.checked_div(b).map(V::Decimal),
        (Rem, V::Decimal(a), V::Decimal(b)) => a.checked_rem(b).map(V::Decimal),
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

/// These ask about the value that may be missing, and not about what is in it.
pub(super) fn is_about_missing(name: &str) -> bool {
    matches!(name, "is_some" | "is_none")
}

/// The first picture among the files of a message.
fn first_picture(message: &Value) -> Value {
    let Some(Value::List(files)) = message.field("files") else {
        return Value::none();
    };
    let picture = |v: &&Value| matches!(v, Value::File(f) if f.media.starts_with("image/"));
    let first = files.iter().find(picture);
    first.cloned().map_or_else(Value::none, Value::some)
}

pub(super) fn field(v: Value, name: &str) -> Res<Value> {
    if is_about_missing(name) && matches!(v, Value::Variant(..)) {
        return method(v, name, &[]);
    }
    let v = match v {
        Value::Variant(n, Some(inner)) if n == "Some" => *inner,
        Value::Variant(n, None) if n == "None" => {
            return error(format!("There is no record to read `{name}` from"));
        }
        other => other,
    };
    Ok(match (v, name) {
        (Value::Json(j), _) => return json::field(j, name).or_else(error),
        (v @ Value::Record(_), _) => match v.field(name) {
            Some(v) => v.clone(),
            // A message without files is saved without this field.
            None if name == "files" => Value::List(Vec::new()),
            None if name == "image" => first_picture(&v),
            // The fields that the record of an answer can be without.
            None if name == "file" => {
                return error("The answer of the service is no file that the AI can read");
            }
            None if name == "json" => return error("The answer of the service is not JSON"),
            None => return error(format!("The record has no field `{name}`")),
        },
        (Value::Person(p), "address") => Value::Text(p),
        (Value::Person(p), "id") => Value::Id(p),
        (Value::Int(n), unit) if crate::parser::unit_ms(unit).is_some() => {
            match crate::parser::unit_ms(unit).map(|ms| n.checked_mul(ms)) {
                Some(Some(ms)) => Value::Duration(ms),
                Some(None) => return error("This length of time is too large"),
                None => return error(TOO_LARGE),
            }
        }
        (other, _) => return method(other, name, &[]),
    })
}
