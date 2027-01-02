//! Is a value that was saved by an older program still what the newest one expects.

use crate::ai::Shape;
use crate::program::Program;
use crate::value::{RowId, Type, Value};

pub(crate) fn fits(v: &Value, ty: &Type, of: &Program) -> bool {
    let data = &of.data;
    let inner = |v: &Value, ty: &Type| fits(v, ty, of);
    match (ty, v) {
        (Type::Any, _) => true,
        (Type::Unit | Type::Never, Value::Unit) => true,
        (Type::Text, Value::Text(_) | Value::Role(_)) => true,
        (Type::Int, Value::Int(_)) => true,
        (Type::Bool, Value::Bool(_)) => true,
        (Type::Decimal, Value::Decimal(_)) => true,
        (Type::Duration, Value::Duration(_)) => true,
        (Type::Time, Value::Time(_)) => true,
        (Type::Person, Value::Person(_)) => true,
        (Type::Id, Value::Id(_)) => true,
        (Type::Image | Type::File, Value::File(_)) => true,
        (Type::Stream, Value::Stream(_)) => true,
        (Type::Json, Value::Json(_)) => true,
        (Type::Secret, Value::Hidden(_)) => true,
        (Type::Context, Value::Context(_)) => true,
        (Type::List(t), Value::List(all)) => all.iter().all(|v| inner(v, t)),
        (Type::Option(t), Value::Variant(n, of)) => match (&**n, of) {
            ("None", None) => true,
            ("Some", Some(v)) => inner(v, t),
            _ => false,
        },
        (Type::Record(_, fields), Value::Record(all)) => {
            fields.len() == all.len()
                && fields
                    .iter()
                    .all(|(n, t)| all.iter().any(|(m, v)| m == n && inner(v, t)))
        }
        (Type::Data(name), Value::Ref(of, _)) => name == of && data.iter().any(|d| d.name == *name),
        (Type::Own(name), _) => of.types.iter().any(|(n, t)| n == name && inner(v, t)),
        (Type::Map(k, t), Value::Map(all)) => all.iter().all(|(a, b)| inner(a, k) && inner(b, t)),
        (Type::Union(_, all), Value::Variant(n, of)) => all.iter().any(|(m, t)| {
            m == n
                && match (t, of) {
                    (None, None) => true,
                    (Some(t), Some(v)) => inner(v, t),
                    _ => false,
                }
        }),
        (Type::Action(t) | Type::Think(t), Value::Variant(n, Some(v)))
            if matches!(&**n, "Done" | "Answer") =>
        {
            inner(v, t)
        }
        (Type::Action(_) | Type::Think(_), Value::Variant(..)) => true,
        // These have only one form, which no program can change.
        (Type::Sent | Type::Why, _) => true,
        _ => false,
    }
}

/// The same for the answer of an AI or a person.
pub(super) fn fits_shape(v: &Value, shape: &Shape) -> bool {
    match (shape, v) {
        (Shape::Text, Value::Text(_))
        | (Shape::Int, Value::Int(_))
        | (Shape::Decimal, Value::Decimal(_))
        | (Shape::Bool, Value::Bool(_))
        | (Shape::Time, Value::Time(_))
        | (Shape::Id, Value::Id(_))
        | (Shape::Person, Value::Person(_)) => true,
        (Shape::Noted(_, of), v) => fits_shape(v, of),
        (Shape::List(of), Value::List(all)) => all.iter().all(|v| fits_shape(v, of)),
        (Shape::Option(of), Value::Variant(n, v)) => match v {
            None => n == "None",
            Some(v) => n == "Some" && fits_shape(v, of),
        },
        (Shape::Record(fields), Value::Record(all)) => {
            fields.len() == all.len()
                && fields
                    .iter()
                    .all(|(n, s)| all.iter().any(|(m, v)| m == n && fits_shape(v, s)))
        }
        (Shape::Variant(all), Value::Variant(n, v)) => all.iter().any(|(m, s)| {
            m == n
                && match (s, v) {
                    (None, None) => true,
                    (Some(s), Some(v)) => fits_shape(v, s),
                    _ => false,
                }
        }),
        (Shape::Row { data, text, .. }, Value::Ref(of, id)) => {
            data == of && *text == matches!(id, RowId::Text(_))
        }
        _ => false,
    }
}
