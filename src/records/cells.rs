//! Values in columns and back.
//!
//! One value goes into one column that other programs can read too. Lists and the like are
//! kept as JSON.

use std::cmp::Ordering;

use rust_decimal::Decimal;

use crate::store::json;
use crate::value::{RowId, Type, Value};

pub use rusqlite::types::Value as Cell;

pub fn id_cell(id: &RowId) -> Cell {
    match id {
        RowId::Int(n) => Cell::Integer(*n),
        RowId::Text(s) => Cell::Text(s.clone()),
    }
}

pub fn id_from(c: Cell) -> Result<RowId, String> {
    match c {
        Cell::Integer(n) => Ok(RowId::Int(n)),
        Cell::Text(s) => Ok(RowId::Text(s)),
        other => Err(format!("this is no id: {other:?}")),
    }
}

/// Is a value of this type one number or one text?
pub fn is_single(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Text
            | Type::Person
            | Type::Id
            | Type::Int
            | Type::Decimal
            | Type::Duration
            | Type::Time
            | Type::Bool
            | Type::Data(_)
    )
}

/// The type inside an optional one, if its column can simply be empty.
pub fn inner(ty: &Type) -> (&Type, bool) {
    match ty {
        Type::Option(t) if is_single(t) => (t, true),
        other => (other, false),
    }
}

pub fn sql_type(ty: &Type) -> &'static str {
    match inner(ty).0 {
        Type::Int | Type::Duration | Type::Time | Type::Bool => "INTEGER",
        // Its ids may be numbers or texts.
        Type::Data(_) => "",
        _ => "TEXT",
    }
}

pub fn to_cell(ty: &Type, v: &Value) -> Result<Cell, String> {
    let (ty, optional) = inner(ty);
    let v = match v {
        Value::Variant(n, None) if optional && n == "None" => return Ok(Cell::Null),
        Value::Variant(n, Some(v)) if optional && n == "Some" => v,
        v => v,
    };
    Ok(match (ty, v) {
        (Type::Text, Value::Text(s)) => Cell::Text(s.clone()),
        (Type::Person, Value::Person(s)) => Cell::Text(s.clone()),
        (Type::Id, Value::Id(s)) => Cell::Text(s.clone()),
        (Type::Int, Value::Int(n)) => Cell::Integer(*n),
        (Type::Decimal, Value::Decimal(n)) => Cell::Text(n.to_string()),
        (Type::Decimal, Value::Int(n)) => Cell::Text(n.to_string()),
        (Type::Duration, Value::Duration(n)) => Cell::Integer(*n),
        (Type::Time, Value::Time(n)) => Cell::Integer(*n),
        (Type::Bool, Value::Bool(b)) => Cell::Integer(i64::from(*b)),
        (Type::Data(want), Value::Ref(name, id)) if want == name => id_cell(id),
        (t, v) if is_single(t) => {
            return Err(format!("it must be {}, not `{}`", t.show(), v.show()));
        }
        (t, v) if !fits(t, v) => {
            return Err(format!("it must be {}, not `{}`", t.show(), v.show()));
        }
        (_, v) => Cell::Text(json(v)),
    })
}

/// Is everything inside a value of the right type? The compiler has made sure, except where
/// work that began with an older program writes to data that has another form by now.
fn fits(ty: &Type, v: &Value) -> bool {
    match (ty, v) {
        (Type::List(t), Value::List(items)) => items.iter().all(|v| fits(t, v)),
        (Type::Option(_), Value::Variant(n, None)) => n == "None",
        (Type::Option(t), Value::Variant(n, Some(v))) => n == "Some" && fits(t, v),
        (Type::List(_) | Type::Option(_), _) => false,
        (t, v) if is_single(t) => to_cell(t, v).is_ok(),
        _ => true,
    }
}

pub fn from_cell(ty: &Type, c: Cell) -> Result<Value, String> {
    let (ty, optional) = inner(ty);
    if let Cell::Null = c {
        return match optional {
            true => Ok(Value::none()),
            false => Err(format!(
                "it is empty in the database. Write `{}?` if it may be",
                ty.show()
            )),
        };
    }
    let v = match (ty, c) {
        (Type::Text, Cell::Text(s)) => Value::Text(s),
        // Another program may have saved a number where the program wants a text.
        (Type::Text, Cell::Integer(n)) => Value::Text(n.to_string()),
        (Type::Text, Cell::Real(n)) => Value::Text(n.to_string()),
        (Type::Person, Cell::Text(s)) => Value::Person(s),
        (Type::Person, Cell::Integer(n)) => Value::Person(n.to_string()),
        (Type::Id, Cell::Text(s)) => Value::Id(s),
        (Type::Id, Cell::Integer(n)) => Value::Id(n.to_string()),
        (Type::Int, Cell::Integer(n)) => Value::Int(n),
        (Type::Decimal, Cell::Integer(n)) => Value::Decimal(n.into()),
        (Type::Decimal, Cell::Real(n)) => exact(&n.to_string())?,
        (Type::Decimal, Cell::Text(s)) => match exact(&s) {
            Err(why) => match serde_json::from_str(&s) {
                // An older file has it as JSON, and then also the optional around it.
                Ok(v @ Value::Decimal(_)) => v,
                Ok(Value::Variant(_, None)) if optional => return Ok(Value::none()),
                Ok(v @ Value::Variant(_, Some(_))) if optional => return Ok(v),
                _ => return Err(why),
            },
            Ok(v) => v,
        },
        (Type::Duration, Cell::Integer(n)) => Value::Duration(n),
        (Type::Time, Cell::Integer(n)) => Value::Time(n),
        (Type::Bool, Cell::Integer(n)) => Value::Bool(n != 0),
        (Type::Data(name), c) => Value::Ref(name.clone(), id_from(c)?),
        (t, Cell::Text(s)) if !is_single(t) => {
            serde_json::from_str(&s).map_err(|e| format!("its saved value is damaged: {e}"))?
        }
        (t, _) => {
            return Err(format!(
                "the database holds something else than {}",
                t.show()
            ));
        }
    };
    Ok(if optional { Value::some(v) } else { v })
}

/// Reads a number with a point as it is written. Other programs also write `1e-7`.
fn number(s: &str) -> Option<Decimal> {
    let s = s.trim();
    let n = Decimal::from_str_exact(s).ok();
    n.or_else(|| {
        Decimal::from_scientific(s)
            .ok()
            .filter(|_| s.contains(['e', 'E']))
    })
}

fn exact(s: &str) -> Result<Value, String> {
    number(s).map(Value::Decimal).ok_or_else(|| {
        format!("the database holds `{s}`, which is no number that a Decimal can keep exactly")
    })
}

/// A number that is about to go into a column, after which it would be `there`. Fails if that
/// is another number.
pub fn kept(given: String, there: Cell) -> Result<String, String> {
    let there = match there {
        Cell::Integer(n) => n.to_string(),
        Cell::Real(n) => n.to_string(),
        _ => return Ok(given),
    };
    match (number(&given), number(&there)) {
        (Some(a), Some(b)) if a == b => Ok(given),
        _ => Err(format!(
            "the column can only keep {given} as {there}. Give it the type TEXT, or round the number first"
        )),
    }
}

/// The name under which SQLite knows `in_order`.
pub const NUMBERS: &str = "karta_decimal";

/// The order of numbers that are kept as texts: 9 comes before 10, and 3.0 is the same as 3.
pub fn in_order(a: &str, b: &str) -> Ordering {
    match (number(a), number(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}
