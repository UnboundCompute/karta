//! Forms of an answer in plain words, and the answers that need no AI to be read.

use super::Shape;
use crate::value::{RowId, Value};

impl Shape {
    /// What a person is asked for.
    pub fn describe(&self) -> String {
        let fields = |all: &[(String, Shape)]| {
            let one = |(n, s): &(String, Shape)| format!("{n} ({})", s.describe());
            all.iter().map(one).collect::<Vec<_>>().join(", ")
        };
        match self {
            Shape::Text => "a text".into(),
            Shape::Int => "a whole number".into(),
            Shape::Decimal => "a number".into(),
            Shape::Bool => "yes or no".into(),
            Shape::Time => "a date and a time".into(),
            Shape::Id => "an id".into(),
            Shape::Row { short, .. } => {
                format!("one {short}, by its id or by what tells it apart from the others")
            }
            Shape::Person => "the name of a person".into(),
            Shape::Noted(_, of) => of.describe(),
            Shape::List(of) => format!("one or more of these: {}", of.describe()),
            Shape::Option(of) => format!("{}, or nothing", of.describe()),
            Shape::Record(all) => fields(all),
            Shape::Variant(all) => {
                let one = |(n, s): &(String, Option<Shape>)| match s {
                    Some(s) => format!("{n} with {}", s.describe()),
                    None => n.clone(),
                };
                let names: Vec<String> = all.iter().map(one).collect();
                format!("one of: {}", names.join(", "))
            }
        }
    }

    /// The data of all records that an answer can hold.
    pub fn rows(&self) -> Vec<&str> {
        match self {
            Shape::Row { data, .. } => vec![data],
            Shape::List(of) | Shape::Option(of) | Shape::Noted(_, of) => of.rows(),
            Shape::Record(all) => all.iter().flat_map(|(_, s)| s.rows()).collect(),
            Shape::Variant(all) => {
                let inner = all.iter().filter_map(|(_, s)| s.as_ref());
                inner.flat_map(Shape::rows).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Can code read an answer that is written as expected.
    pub fn is_plain(&self) -> bool {
        match self {
            Shape::Text | Shape::Int | Shape::Decimal | Shape::Bool | Shape::Row { .. } => true,
            Shape::Variant(all) => all.iter().all(|(_, s)| s.is_none()),
            Shape::Noted(_, of) => of.is_plain(),
            _ => false,
        }
    }

    /// Reads an answer of a person without an AI, if it is nothing but the value.
    pub fn read_plain(&self, text: &str) -> Option<Value> {
        let text = text.trim();
        let word = text.trim_end_matches(['.', '!']);
        match self {
            _ if text.is_empty() => None,
            Shape::Noted(_, of) => of.read_plain(text),
            Shape::Text => Some(Value::text(text)),
            Shape::Int => word.parse().ok().map(Value::Int),
            Shape::Decimal => text.parse().ok().map(Value::Decimal),
            Shape::Bool => match word.to_lowercase().as_str() {
                "yes" | "y" | "true" => Some(Value::Bool(true)),
                "no" | "n" | "false" => Some(Value::Bool(false)),
                _ => None,
            },
            // People also write `#12`.
            Shape::Row { data, text, .. } => {
                let id = word.strip_prefix('#').unwrap_or(word);
                let id = match text {
                    true => (!id.contains(char::is_whitespace)).then(|| RowId::Text(id.into())),
                    false => id.parse().ok().map(RowId::Int),
                };
                id.map(|id| Value::Ref(data.clone(), id))
            }
            Shape::Variant(all) => {
                let fits = |n: &str| n.to_lowercase() == word.to_lowercase();
                let (name, _) = all.iter().find(|(n, s)| s.is_none() && fits(n))?;
                Some(Value::variant(name, None))
            }
            _ => None,
        }
    }
}
