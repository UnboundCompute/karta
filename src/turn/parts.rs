//! Reading, changing and ordering what lists, maps and texts hold.

use std::cmp::Ordering;

use rust_decimal::Decimal;

use super::values::binary;
use super::{MAX_PARTS, Res, error, weigh};
use crate::ast::BinOp;
use crate::outside::json;
use crate::value::Value;

/// A place counted from 0, if there is one.
fn place(at: &Value, size: usize) -> Res<usize> {
    let Value::Int(n) = at else {
        return error("A place in a list must be a whole number");
    };
    match usize::try_from(*n).ok().filter(|i| *i < size) {
        Some(i) => Ok(i),
        None => error(format!(
            "There is no place {n} here: {}",
            match size {
                0 => "it is empty".into(),
                _ => format!("the places go from 0 to {}", size - 1),
            }
        )),
    }
}

pub(super) fn index(of: &Value, at: &Value) -> Res<Value> {
    match of {
        Value::List(l) => Ok(l[place(at, l.len())?].clone()),
        Value::Map(m) => match m.iter().find(|(k, _)| k == at) {
            Some((_, v)) => Ok(v.clone()),
            None => error(format!("The map has nothing for `{}`", at.show())),
        },
        Value::Text(s) => {
            let size = s.chars().count();
            let c = s.chars().nth(place(at, size)?);
            Ok(Value::Text(c.into_iter().collect()))
        }
        Value::Json(_) | Value::Record(_) => json::index(of.clone(), at).or_else(error),
        _ => error("`[ ]` needs a list, a map or a text"),
    }
}

/// Puts `new` in the place that `path` leads to, or joins it with what is there.
pub(super) fn put(
    of: &mut Value,
    path: &[Option<String>],
    places: &[Value],
    op: Option<BinOp>,
    new: Value,
) -> Res<()> {
    let Some((step, rest)) = path.split_first() else {
        *of = match op {
            None => new,
            Some(op) => {
                // A list that grows by one must not be copied for it.
                if let (BinOp::Add, Value::List(l), Value::List(more)) = (op, &mut *of, &new) {
                    if l.len() + more.len() > MAX_PARTS {
                        return error(super::TOO_MUCH);
                    }
                    l.extend_from_slice(more);
                    return Ok(());
                }
                binary(op, std::mem::replace(of, Value::Unit), new)?
            }
        };
        return Ok(());
    };
    match (of, step) {
        (Value::Record(fields), Some(name)) => match fields.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) => put(v, rest, places, op, new),
            None => error(format!("The record has no field `{name}`")),
        },
        (Value::List(l), None) => {
            let (at, places) = first(places)?;
            let i = place(at, l.len())?;
            put(&mut l[i], rest, places, op, new)
        }
        (Value::Map(m), None) => {
            let (at, places) = first(places)?;
            if let Some((_, v)) = m.iter_mut().find(|(k, _)| k == at) {
                return put(v, rest, places, op, new);
            }
            if !rest.is_empty() || op.is_some() {
                return error(format!("The map has nothing for `{}`", at.show()));
            }
            m.push((at.clone(), new));
            Ok(())
        }
        _ => error("This value has no such part to change"),
    }
}

fn first(places: &[Value]) -> Res<(&Value, &[Value])> {
    match places.split_first() {
        Some(p) => Ok(p),
        None => error("The program is damaged: a place is missing"),
    }
}

pub(super) fn append(of: &mut Value, v: Value) -> Res<()> {
    let Value::List(l) = of else {
        return error(super::values::NOT_A_LIST);
    };
    if l.len() >= MAX_PARTS {
        return error(super::TOO_MUCH);
    }
    l.push(v);
    Ok(())
}

pub(super) fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    use Value as V;
    Some(match (a, b) {
        (V::Int(a), V::Int(b)) | (V::Duration(a), V::Duration(b)) | (V::Time(a), V::Time(b)) => {
            a.cmp(b)
        }
        (V::Decimal(a), V::Decimal(b)) => a.cmp(b),
        (V::Int(a), V::Decimal(b)) => Decimal::from(*a).cmp(b),
        (V::Decimal(a), V::Int(b)) => a.cmp(&Decimal::from(*b)),
        (V::Text(a), V::Text(b)) | (V::Person(a), V::Person(b)) | (V::Id(a), V::Id(b)) => a.cmp(b),
        (V::Bool(a), V::Bool(b)) => a.cmp(b),
        // One that is missing comes first.
        (V::Variant(_, None), V::Variant(_, None)) => Ordering::Equal,
        (V::Variant(_, None), V::Variant(_, Some(_))) => Ordering::Less,
        (V::Variant(_, Some(_)), V::Variant(_, None)) => Ordering::Greater,
        (V::Variant(_, Some(a)), V::Variant(_, Some(b))) => return compare(a, b),
        _ => return None,
    })
}

/// Sorts `items` by their `keys`. Those with the same key keep their order.
pub(super) fn sort_by(items: Vec<Value>, keys: Vec<Value>) -> Res<Vec<Value>> {
    let fine = keys.windows(2).all(|w| compare(&w[0], &w[1]).is_some());
    if !fine {
        return error("These values have no order among each other");
    }
    let mut all: Vec<(Value, Value)> = keys.into_iter().zip(items).collect();
    all.sort_by(|a, b| compare(&a.0, &b.0).unwrap_or(Ordering::Equal));
    Ok(all.into_iter().map(|(_, v)| v).collect())
}

/// What a map or a list of changes costs, without looking at all it holds.
pub(super) fn cost(v: &Value) -> usize {
    match v {
        Value::List(l) => 1 + l.len() / 16,
        Value::Map(m) => 1 + m.len() / 16,
        Value::Text(s) => 1 + s.len() / 16,
        Value::Record(_) => 1,
        other => weigh(other).0,
    }
}
