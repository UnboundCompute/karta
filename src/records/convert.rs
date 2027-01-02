//! Brings saved values into the form that a changed program gives them.

use rusqlite::{Connection, params};
use rust_decimal::{Decimal, prelude::ToPrimitive};

use super::log::Past;
use super::shape::{Source, fail};
use super::table::Row;
use crate::program::DataDef;
use crate::store::{Fault, json, unjson};
use crate::value::{Type, Value};

type Res<T> = Result<T, Fault>;

/// The value of a field of the new form, for one record.
pub(super) fn value(
    row: &Row,
    old: &DataDef,
    new: &DataDef,
    field: usize,
    source: &mut Source,
    now: i64,
) -> Res<Value> {
    let (name, ty) = &new.fields[field];
    let had = source.from.map(|i| (&old.fields[i].1, &row.values[i]));
    if let Some((from, v)) = had
        && let Some(v) = convert(from, ty, v)
    {
        return Ok(v);
    }
    let Some(start) = new.start_value(field, now) else {
        let short = new.short();
        return fail(match had {
            None => format!(
                "`{short}` has saved records, and the new field `{name}` has no value for them. Give it a default, as in `{name}: {} = ...`, or make it optional with `{}?`",
                ty.show(),
                ty.show()
            ),
            Some((_, v)) => format!(
                "The saved value `{}` of `{name}` in `{short}` is not {}. Give the field a default, or make it optional with `{}?`",
                v.show(),
                ty.show(),
                ty.show()
            ),
        });
    };
    // An empty value takes the default, which loses nothing.
    source.lost += i64::from(had.is_some_and(|(_, v)| *v != Value::none()));
    Ok(start)
}

/// The same value as another type, if nothing of it is lost.
fn convert(from: &Type, to: &Type, v: &Value) -> Option<Value> {
    if from == to {
        return Some(v.clone());
    }
    let text = |v: &Value| match v {
        Value::Text(s) | Value::Person(s) | Value::Id(s) => Some(s.clone()),
        Value::Int(n) => Some(n.to_string()),
        Value::Decimal(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    };
    match (from, to, v) {
        (Type::Option(_), Type::Option(_), Value::Variant(_, None)) => Some(Value::none()),
        (Type::Option(a), _, Value::Variant(_, Some(v))) => convert(a, to, v),
        (Type::Option(_), _, _) => None,
        (_, Type::Option(b), v) => convert(from, b, v).map(Value::some),
        (Type::List(a), Type::List(b), Value::List(items)) => {
            let items = items.iter().map(|v| convert(a, b, v));
            items.collect::<Option<Vec<_>>>().map(Value::List)
        }
        (_, Type::List(b), v) => convert(from, b, v).map(|v| Value::List(vec![v])),
        (_, Type::Text, v) => text(v).map(Value::Text),
        (_, Type::Person, v) => text(v).map(Value::Person),
        (_, Type::Id, v) => text(v).map(Value::Id),
        (_, Type::Decimal, Value::Int(n)) => Some(Value::Decimal((*n).into())),
        (_, Type::Decimal, Value::Text(s)) => {
            Decimal::from_str_exact(s.trim()).ok().map(Value::Decimal)
        }
        (_, Type::Int, Value::Decimal(n)) if n.is_integer() => n.to_i64().map(Value::Int),
        (_, Type::Int, Value::Text(s)) => s.trim().parse().ok().map(Value::Int),
        _ => None,
    }
}

/// What the log remembers of the records gets the new form too.
pub(super) fn change_log(conn: &Connection, old: &DataDef, new: &DataDef, now: i64) -> Res<()> {
    let anew = |text: Option<String>| -> Res<Option<String>> {
        let Some(text) = text else {
            return Ok(None);
        };
        let past: Past = unjson(&text)?;
        let was = past.values(old, now);
        let mut values = Vec::new();
        for (i, (name, ty)) in new.fields.iter().enumerate() {
            let before = new.more.fields.get(i).and_then(|m| m.was.as_ref());
            let from = old.field(name).or_else(|| old.field(before?));
            let v = from.and_then(|f| convert(&old.fields[f].1, ty, &was[f]));
            let v = v.or_else(|| new.start_value(i, now));
            values.push((name.clone(), v.unwrap_or_else(Value::none)));
        }
        Ok(Some(json(&Past { values, ..past })))
    };
    let mut after = 0;
    loop {
        type Entry = (i64, Option<String>, Option<String>);
        let some: Vec<Entry> = conn
            .prepare_cached(
                "SELECT seq, old, new FROM karta_changes WHERE data = ?1 AND seq > ?2
                 ORDER BY seq LIMIT 1000",
            )?
            .query_map(params![new.name, after], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        let Some(last) = some.last() else {
            return Ok(());
        };
        after = last.0;
        for (seq, old, new) in some {
            conn.prepare_cached("UPDATE karta_changes SET old = ?2, new = ?3 WHERE seq = ?1")?
                .execute(params![seq, anew(old)?, anew(new)?])?;
        }
    }
}
