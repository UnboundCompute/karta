//! JSON values: from a service to the program, and from the program to a service.

use serde_json::Value as Json;

use crate::value::Value;

/// Keeps saved values below the nesting that the reader of saved values accepts.
const MAX_DEPTH: usize = 40;

pub fn depth(j: &Json) -> usize {
    match j {
        Json::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
        Json::Object(map) => 1 + map.values().map(depth).max().unwrap_or(0),
        _ => 1,
    }
}

/// Number of parts, as a measure for its size.
pub fn parts(j: &Json) -> usize {
    match j {
        Json::String(s) => 1 + s.len() / 16,
        Json::Array(items) => 1 + items.iter().map(parts).sum::<usize>(),
        Json::Object(map) => {
            1 + map
                .iter()
                .map(|(k, v)| k.len() / 16 + parts(v))
                .sum::<usize>()
        }
        _ => 1,
    }
}

/// `None` if it is not JSON, or has too many levels.
pub fn read(bytes: &[u8]) -> Option<Json> {
    serde_json::from_slice(bytes)
        .ok()
        .filter(|j| depth(j) <= MAX_DEPTH)
}

/// A value of the program as JSON. Secrets are filled in only with `reveal`, which is for
/// something that is sent at this moment.
pub fn write(v: &Value, reveal: bool) -> Json {
    match v {
        Value::Unit => Json::Null,
        Value::Int(n) => (*n).into(),
        Value::Bool(b) => (*b).into(),
        Value::Duration(ms) => (*ms).into(),
        Value::Json(j) => j.clone(),
        Value::Hidden(h) if reveal => h.reveal().into(),
        Value::List(items) | Value::Context(items) => {
            items.iter().map(|v| write(v, reveal)).collect()
        }
        Value::Record(fields) => fields
            .iter()
            .map(|(n, v)| (n.clone(), write(v, reveal)))
            .collect(),
        Value::Map(all) => all
            .iter()
            .map(|(k, v)| (k.show(), write(v, reveal)))
            .collect(),
        Value::Decimal(d) => crate::ai::number(d),
        Value::Variant(n, None) if n == "None" => Json::Null,
        Value::Variant(n, Some(v)) if n == "Some" => write(v, reveal),
        Value::Variant(n, Some(v)) => {
            serde_json::json!({ "kind": n, "value": write(v, reveal) })
        }
        Value::Time(ms) => iso(*ms).into(),
        other => other.show().into(),
    }
}

/// `2026-01-31T09:30:00Z`, which is how JSON services write a moment.
fn iso(ms: i64) -> String {
    crate::value::show_time(ms)
        .replacen(' ', "T", 1)
        .replace(" UTC", "Z")
}

pub fn show(j: &Json) -> String {
    match j {
        Json::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn kind(j: &Json) -> &'static str {
    match j {
        Json::Null => "nothing",
        Json::Bool(_) => "true or false",
        Json::Number(_) => "a number",
        Json::String(_) => "a text",
        Json::Array(_) => "a list",
        Json::Object(_) => "an object",
    }
}

/// `.id`, `.text`, `.int`, `.bool`, `.list`, `.size` and `.is_null`.
pub fn field(j: Json, name: &str) -> Result<Value, String> {
    let wrong =
        |j: &Json, wanted: &str| Err(format!("The JSON value is {}, not {wanted}", kind(j)));
    Ok(match name {
        "is_null" => Value::Bool(j.is_null()),
        "id" => match j {
            Json::String(s) if !s.is_empty() => Value::Id(s),
            Json::Number(n) => Value::Id(n.to_string()),
            j => return wrong(&j, "an id"),
        },
        "text" => match j {
            Json::String(s) => Value::Text(s),
            j @ (Json::Number(_) | Json::Bool(_)) => Value::Text(j.to_string()),
            j => return wrong(&j, "a text"),
        },
        "int" => match j.as_i64() {
            Some(n) => Value::Int(n),
            None if j.is_number() => {
                return Err(format!(
                    "The JSON number {j} is not a whole number that fits"
                ));
            }
            None => return wrong(&j, "a number"),
        },
        "bool" => match j {
            Json::Bool(b) => Value::Bool(b),
            j => return wrong(&j, "true or false"),
        },
        "list" => match j {
            Json::Array(items) => Value::List(items.into_iter().map(Value::Json).collect()),
            j => return wrong(&j, "a list"),
        },
        "size" => {
            let n = match &j {
                Json::Array(items) => items.len(),
                Json::Object(map) => map.len(),
                j => return wrong(j, "a list"),
            };
            Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
        }
        _ => return Err(format!("A JSON value has no field `{name}`")),
    })
}

/// `value[i]`. Something that is missing is a failure that names it.
pub fn index(of: Value, i: &Value) -> Result<Value, String> {
    let text = match i {
        Value::Text(s) | Value::Id(s) => Some(s.as_str()),
        _ => None,
    };
    let place = |len: usize| match i {
        Value::Int(n) => usize::try_from(*n)
            .ok()
            .filter(|n| *n < len)
            .ok_or_else(|| format!("There is no item {n} in a list of {len}")),
        _ => Err("A list needs a number in `[...]`".into()),
    };
    match (of, text) {
        (Value::Json(Json::Object(mut map)), Some(k)) => map
            .remove(k)
            .map(Value::Json)
            .ok_or_else(|| format!("The JSON object has nothing called \"{k}\"")),
        (Value::Json(Json::Array(mut items)), None) => {
            let n = place(items.len())?;
            Ok(Value::Json(items.swap_remove(n)))
        }
        (Value::Json(j), Some(k)) => Err(format!(
            "The JSON value is {}, so it has nothing called \"{k}\"",
            kind(&j)
        )),
        (Value::Json(j), None) => Err(format!("The JSON value is {}, not a list", kind(&j))),
        // The headers of an answer. Their names are the same in small and capital letters.
        (Value::Record(fields), Some(k)) => fields
            .into_iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v)
            .ok_or_else(|| format!("There is nothing called \"{k}\"")),
        _ => Err("`[...]` does not work with this value".into()),
    }
}

/// `value.has("name")`: there, and not null.
/// Like `index`, but what the service has left out is `null`.
pub fn find(of: Value, i: &Value) -> Result<Value, String> {
    match (&of, i) {
        (Value::Json(Json::Null), _) => Ok(of),
        (Value::Json(Json::Object(map)), Value::Text(k) | Value::Id(k)) if !map.contains_key(k) => {
            Ok(Value::Json(Json::Null))
        }
        (Value::Json(Json::Array(items)), Value::Int(n))
            if usize::try_from(*n).is_ok_and(|n| n >= items.len()) =>
        {
            Ok(Value::Json(Json::Null))
        }
        _ => index(of, i),
    }
}

/// A field of a JSON value, or the value itself, which is `None` if it is `null`.
pub fn maybe(of: Value, name: Option<&str>) -> Result<Value, String> {
    Ok(match (of, name) {
        (Value::Json(Json::Null), _) => Value::none(),
        (Value::Json(j), Some(name)) => Value::some(field(j, name)?),
        (v, _) => Value::some(v),
    })
}

pub fn has(of: &Value, name: &str) -> bool {
    match of {
        Value::Json(j) => j.get(name).is_some_and(|v| !v.is_null()),
        Value::Record(fields) => fields.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)),
        _ => false,
    }
}

/// Has it few enough levels to be saved?
pub fn fits(j: &Json) -> bool {
    depth(j) <= MAX_DEPTH
}
