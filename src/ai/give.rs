//! A value as the AI gets it from a tool.

use serde_json::{Map, Value as Json, json};

use crate::value::{RowId, Value};

/// A text stays as it is, and everything else becomes JSON in the same form in which the AI
/// gives values back.
pub fn give(v: &Value) -> String {
    match v {
        Value::Unit => "Done.".into(),
        Value::Text(s) => s.clone(),
        other => plain(other).to_string(),
    }
}

/// A number, or a text if JSON would change it.
pub fn number(d: &rust_decimal::Decimal) -> Json {
    match d.to_string().parse::<f64>() {
        Ok(n) if n.to_string() == d.normalize().to_string() => json!(n),
        _ => json!(d.to_string()),
    }
}

fn plain(v: &Value) -> Json {
    match v {
        Value::Unit => Json::Null,
        Value::Int(n) => json!(n),
        Value::Bool(b) => json!(b),
        Value::Decimal(d) => number(d),
        Value::Map(all) => {
            let one = |(k, v): &(Value, Value)| (k.show(), plain(v));
            Json::Object(all.iter().map(one).collect())
        }
        Value::List(items) | Value::Context(items) => items.iter().map(plain).collect(),
        Value::Record(fields) => {
            let all: Map<String, Json> =
                fields.iter().map(|(n, v)| (n.clone(), plain(v))).collect();
            Json::Object(all)
        }
        Value::Variant(name, None) if name == "None" => Json::Null,
        Value::Variant(name, Some(v)) if name == "Some" => plain(v),
        Value::Variant(name, None) => json!(name),
        Value::Variant(name, Some(v)) => json!({ "kind": name, "value": plain(v) }),
        // By its id, as the AI gives one back.
        Value::Ref(_, RowId::Int(n)) => json!(n),
        Value::Ref(_, RowId::Text(s)) => json!(s),
        other => json!(other.show()),
    }
}
