//! The form an answer of the AI must have: as a JSON schema for the service, and as a check
//! of what came back. The check is always made. A service promises the form, but only some do,
//! and a cut or changed answer must never reach the program.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use jiff::tz::TimeZone;
use rust_decimal::Decimal;

use crate::clock;
use crate::program::DataDef;
use crate::records::private::Pairs;
use crate::value::{RowId, Type, Value};

/// The name around an answer, because services want an object at the top.
const ANSWER: &str = "answer";
/// In a variant that carries something.
const KIND: &str = "kind";
const VALUE: &str = "value";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    /// Plain text, asked for without any schema.
    #[default]
    Text,
    Int,
    Decimal,
    Bool,
    Time,
    Id,
    /// By name, as the chat service knows them.
    Person,
    List(Box<Shape>),
    Option(Box<Shape>),
    Record(Vec<(String, Shape)>),
    Variant(Vec<(String, Option<Shape>)>),
    /// A saved record, by its id. `Turn::check_refs` looks whether it is there.
    Row {
        data: String,
        short: String,
        /// Is the id a text. In a table of Karta it is a number.
        text: bool,
    },
    /// With what it means, as the writer of the program says.
    Noted(String, Box<Shape>),
}

impl Shape {
    pub fn is_text(&self) -> bool {
        *self == Shape::Text
    }

    /// The form of a type, or the part of it that the AI cannot give.
    ///
    /// A new type of the language needs one line here, one in `schema` and one in `read`.
    pub fn of(ty: &Type, data: &[DataDef]) -> Result<Shape, Type> {
        Ok(match ty {
            Type::Text => Shape::Text,
            Type::Int => Shape::Int,
            Type::Decimal => Shape::Decimal,
            Type::Bool => Shape::Bool,
            Type::Time => Shape::Time,
            Type::Id => Shape::Id,
            Type::Union(_, all) => {
                let one = |(n, t): &(String, Option<Type>)| {
                    Ok((
                        n.clone(),
                        t.as_ref().map(|t| Shape::of(t, data)).transpose()?,
                    ))
                };
                Shape::Variant(all.iter().map(one).collect::<Result<_, Type>>()?)
            }
            Type::Person => Shape::Person,
            Type::List(of) => Shape::List(Box::new(Shape::of(of, data)?)),
            Type::Option(of) => Shape::Option(Box::new(Shape::of(of, data)?)),
            Type::Record(_, fields) => {
                let all = fields
                    .iter()
                    .map(|(n, t)| Ok((n.clone(), Shape::of(t, data)?)));
                Shape::Record(all.collect::<Result<_, Type>>()?)
            }
            Type::Data(name) => match data.iter().find(|d| d.name == *name) {
                Some(def) => Shape::Row {
                    data: name.clone(),
                    short: def.short().into(),
                    text: def.always("id") == Some(Type::Text),
                },
                None => return Err(ty.clone()),
            },
            other => return Err(other.clone()),
        })
    }

    /// The form of a tool's inputs. The compiler lets only types through that have one.
    pub fn inputs(all: &[(String, Type)], data: &[DataDef]) -> Shape {
        let one = |(n, t): &(String, Type)| (n.clone(), Shape::of(t, data).unwrap_or_default());
        Shape::Record(all.iter().map(one).collect())
    }

    /// The schema of this form. Only what every service accepts is used: no limits on numbers
    /// or lengths, every field required, and "or nothing" as a choice with `null`.
    pub fn schema(&self) -> Json {
        match self {
            Shape::Text | Shape::Person | Shape::Id => json!({ "type": "string" }),
            Shape::Time => json!({
                "type": "string",
                "description": "A time as in 2026-01-31T09:30:00+01:00, always with the offset"
            }),
            Shape::Decimal => json!({ "type": "number" }),
            Shape::Int => json!({ "type": "integer" }),
            Shape::Bool => json!({ "type": "boolean" }),
            Shape::Row { short, text, .. } => {
                let kind = if *text { "string" } else { "integer" };
                json!({ "type": kind, "description": format!("The id of the {short}") })
            }
            Shape::Noted(text, of) => super::notes::describe(of.schema(), text),
            Shape::List(of) => json!({ "type": "array", "items": of.schema() }),
            Shape::Option(of) => json!({ "anyOf": [of.schema(), { "type": "null" }] }),
            Shape::Record(fields) => object(fields.iter().map(|(n, s)| (&**n, s.schema()))),
            Shape::Variant(all) if all.iter().all(|(_, s)| s.is_none()) => {
                let names: Vec<&String> = all.iter().map(|(n, _)| n).collect();
                json!({ "type": "string", "enum": names })
            }
            Shape::Variant(all) => {
                let one = |(name, of): &(String, Option<Shape>)| {
                    let kind = (KIND, json!({ "type": "string", "enum": [name] }));
                    object(
                        [kind]
                            .into_iter()
                            .chain(of.iter().map(|s| (VALUE, s.schema()))),
                    )
                };
                json!({ "anyOf": all.iter().map(one).collect::<Vec<_>>() })
            }
        }
    }

    /// The schema of a whole answer.
    pub fn answer_schema(&self) -> Json {
        object([(ANSWER, self.schema())])
    }

    /// Reads a whole answer. The error says what is wrong in words that the AI can act on.
    /// Stand-ins for private values are replaced by the values.
    pub fn read_answer(&self, text: &str, pairs: &Pairs, zone: &TimeZone) -> Result<Value, String> {
        if self.is_text() {
            return Ok(Value::Text(pairs.restore(text)));
        }
        let mut all: Json = serde_json::from_str(text.trim())
            .map_err(|_| "It is not one JSON value".to_string())?;
        pairs.restore_json(&mut all);
        match all.get(ANSWER) {
            Some(answer) => self.read(answer, ANSWER, zone),
            None => Err(format!("It is not an object with the field `{ANSWER}`")),
        }
    }

    /// `place` is where in the answer this stands, for the error. A time without an offset is
    /// one in `zone`.
    pub fn read(&self, v: &Json, place: &str, zone: &TimeZone) -> Result<Value, String> {
        let wrong = |wanted: &str| Err(format!("`{place}` must be {wanted}"));
        match self {
            Shape::Text => v
                .as_str()
                .map_or_else(|| wrong("a text"), |t| Ok(Value::Text(t.into()))),
            Shape::Person => match v.as_str() {
                Some(name) if !name.trim().is_empty() => Ok(Value::Person(name.into())),
                _ => wrong("the name of a person"),
            },
            Shape::Row { data, short, text } => {
                let id = match v {
                    Json::String(s) if *text && !s.is_empty() => Some(RowId::Text(s.clone())),
                    Json::Number(n) if !*text => n.as_i64().map(RowId::Int),
                    // Some services write numbers as texts.
                    Json::String(s) if !*text => s.trim().parse().ok().map(RowId::Int),
                    _ => None,
                };
                match id {
                    Some(id) => Ok(Value::Ref(data.clone(), id)),
                    None => wrong(&format!("the id of a {short}")),
                }
            }
            Shape::Int => v
                .as_i64()
                // A stand-in for a private number is a text until it is put back.
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                .map_or_else(|| wrong("a whole number"), |n| Ok(Value::Int(n))),
            Shape::Time => v.as_str().and_then(|t| clock::read(t, zone)).map_or_else(
                || wrong("a time as in 2026-01-31T09:30:00+01:00"),
                |ms| Ok(Value::Time(ms)),
            ),
            Shape::Id => match v.as_str() {
                Some(id) if !id.is_empty() => Ok(Value::Id(id.into())),
                _ => wrong("an ID"),
            },
            Shape::Decimal => {
                let text = match v {
                    Json::Number(n) => n.to_string(),
                    Json::String(s) => s.trim().into(),
                    _ => return wrong("a number"),
                };
                let exact = text.parse::<Decimal>();
                match exact.or_else(|_| Decimal::from_scientific(&text)) {
                    Ok(d) => Ok(Value::Decimal(d)),
                    Err(_) => wrong("a number with at most 28 digits"),
                }
            }
            Shape::Bool => v
                .as_bool()
                .map_or_else(|| wrong("true or false"), |b| Ok(Value::Bool(b))),
            Shape::Noted(_, of) => of.read(v, place, zone),
            Shape::List(of) => {
                let Some(items) = v.as_array() else {
                    return wrong("a list");
                };
                let each = items.iter().enumerate();
                let all = each.map(|(i, v)| of.read(v, &format!("{place}[{i}]"), zone));
                Ok(Value::List(all.collect::<Result<_, _>>()?))
            }
            Shape::Option(_) if v.is_null() => Ok(Value::none()),
            Shape::Option(of) => Ok(Value::some(of.read(v, place, zone)?)),
            Shape::Record(fields) => {
                let Some(given) = v.as_object() else {
                    return wrong("an object");
                };
                let extra = given.keys().find(|k| !fields.iter().any(|(n, _)| n == *k));
                if let Some(name) = extra {
                    return Err(format!(
                        "`{place}` has a field `{name}` that does not belong there"
                    ));
                }
                let read = |(name, of): &(String, Shape)| {
                    let place = format!("{place}.{name}");
                    let v = given
                        .get(name)
                        .ok_or_else(|| format!("`{place}` is missing"))?;
                    Ok((name.clone(), of.read(v, &place, zone)?))
                };
                Ok(Value::Record(
                    fields.iter().map(read).collect::<Result<_, String>>()?,
                ))
            }
            Shape::Variant(all) => {
                let name = v.as_str().or_else(|| v[KIND].as_str()).unwrap_or("");
                match all.iter().find(|(n, _)| n == name) {
                    Some((name, None)) => Ok(Value::variant(name, None)),
                    Some((name, Some(of))) => {
                        let inner = of.read(&v[VALUE], &format!("{place}.{VALUE}"), zone)?;
                        Ok(Value::variant(name, Some(inner)))
                    }
                    None => {
                        let names: Vec<&str> = all.iter().map(|(n, _)| &**n).collect();
                        wrong(&format!("one of {}", names.join(", ")))
                    }
                }
            }
        }
    }
}

/// An object with exactly these fields.
pub fn object<'a>(fields: impl IntoIterator<Item = (&'a str, Json)>) -> Json {
    let fields: Map<String, Json> = fields.into_iter().map(|(n, s)| (n.into(), s)).collect();
    let names: Vec<&String> = fields.keys().collect();
    json!({
        "type": "object",
        "required": names,
        "properties": fields,
        "additionalProperties": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order() -> Shape {
        Shape::Record(vec![
            ("item".into(), Shape::Text),
            ("count".into(), Shape::Int),
            ("note".into(), Shape::Option(Box::new(Shape::Text))),
        ])
    }

    #[test]
    fn a_record_is_read_and_checked() {
        let good = r#"{"answer":{"item":"tea","count":2,"note":null}}"#;
        let v = order()
            .read_answer(good, &Pairs::default(), &TimeZone::UTC)
            .unwrap();
        assert_eq!(v.field("count"), Some(&Value::Int(2)));
        let bad = r#"{"answer":{"item":"tea","count":"two","note":null}}"#;
        let why = order()
            .read_answer(bad, &Pairs::default(), &TimeZone::UTC)
            .unwrap_err();
        assert_eq!(why, "`answer.count` must be a whole number");
        assert!(
            order()
                .read_answer(
                    r#"{"answer":{"item":"tea"}}"#,
                    &Pairs::default(),
                    &TimeZone::UTC
                )
                .is_err()
        );
        assert!(
            order()
                .read_answer("tea", &Pairs::default(), &TimeZone::UTC)
                .is_err()
        );
    }

    #[test]
    fn variants_are_names_or_objects() {
        let plain = Shape::Variant(vec![("Small".into(), None), ("Big".into(), None)]);
        assert_eq!(plain.schema()["enum"], json!(["Small", "Big"]));
        let v = plain
            .read_answer(r#"{"answer":"Big"}"#, &Pairs::default(), &TimeZone::UTC)
            .unwrap();
        assert_eq!(v, Value::variant("Big", None));
        let rich = Shape::Variant(vec![
            ("Small".into(), None),
            ("Big".into(), Some(Shape::Int)),
        ]);
        let v = rich.read_answer(
            r#"{"answer":{"kind":"Big","value":3}}"#,
            &Pairs::default(),
            &TimeZone::UTC,
        );
        assert_eq!(v, Ok(Value::variant("Big", Some(Value::Int(3)))));
        assert!(
            rich.read_answer(
                r#"{"answer":{"kind":"Big"}}"#,
                &Pairs::default(),
                &TimeZone::UTC
            )
            .is_err()
        );
        assert!(
            rich.read_answer(r#"{"answer":"Huge"}"#, &Pairs::default(), &TimeZone::UTC)
                .is_err()
        );
    }
}
