//! Values a running program works with, and the types the checker gives them.

mod types;

pub use types::Type;

use crate::ai::{FileRef, Question};
use crate::outside::{Hidden, json};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Value {
    #[default]
    Unit,
    Int(i64),
    Bool(bool),
    Text(String),
    /// Milliseconds.
    Duration(i64),
    /// Milliseconds since 1970, UTC.
    Time(i64),
    Person(String),
    Id(String),
    List(Vec<Value>),
    Record(Vec<(String, Value)>),
    /// `Some(x)`, `None`, `Done(r)`, `Blocked(why)` and so on.
    Variant(String, Option<Box<Value>>),
    /// What an AI call is given.
    Context(Vec<Value>),
    /// The agent's `role` as it stands in a `Context`. Only the compiler can mark it, so a
    /// message with the same words stays a message.
    Role(String),
    Decimal(Decimal),
    /// In the order in which the keys were first set.
    Map(Vec<(Value, Value)>),
    /// A picture or another file for the AI.
    File(FileRef),
    /// An answer that is asked for when it is sent, so that it can be seen being written.
    Stream(Box<Question>),
    /// What a service said.
    Json(serde_json::Value),
    /// A text that holds a secret. Never shown or saved.
    Hidden(Hidden),
    /// Points to a saved record: the name of its data, and its id.
    Ref(String, RowId),
}

/// Tells the records of one table apart. Only a table that Karta did not make has texts here.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RowId {
    Int(i64),
    Text(String),
}

impl RowId {
    /// An id as a service gave it. Most tables count their records with whole numbers.
    pub fn from_outside(id: &str, whole: bool) -> Option<RowId> {
        let id = id.trim();
        if whole {
            return id.parse().ok().map(RowId::Int);
        }
        (!id.is_empty()).then(|| RowId::Text(id.into()))
    }
}

impl std::fmt::Display for RowId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RowId::Int(n) => write!(f, "{n}"),
            RowId::Text(s) => write!(f, "{s}"),
        }
    }
}

/// The form in which a value is written.
#[derive(Clone, Copy, PartialEq)]
enum How {
    /// A line for each part, for what stands alone.
    Blocks,
    Line,
    /// On one line, inside another value.
    Inside,
}

impl Value {
    pub fn text(s: impl Into<String>) -> Value {
        Value::Text(s.into())
    }
    pub fn variant(name: &str, inner: Option<Value>) -> Value {
        Value::Variant(name.into(), inner.map(Box::new))
    }
    pub fn some(v: Value) -> Value {
        Value::variant("Some", Some(v))
    }
    pub fn none() -> Value {
        Value::variant("None", None)
    }
    pub fn field(&self, name: &str) -> Option<&Value> {
        match self {
            Value::Record(fields) => fields.iter().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        }
    }

    /// How a person or an AI reads the value inside a text.
    pub fn show(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, How::Blocks);
        out
    }

    /// How it reads in the middle of a text: a list or a map takes one line.
    pub fn line(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, How::Line);
        out
    }

    /// How an action or an AI call ended, in plain words that follow its name, for reports.
    pub fn ending(&self) -> String {
        let Value::Variant(name, inner) = self else {
            return format!("ended as {}", self.show());
        };
        match (name.as_str(), inner.as_deref()) {
            ("Blocked", Some(Value::Variant(why, limit))) if why == "Limit" => {
                match limit.as_deref() {
                    Some(Value::Variant(_, Some(free))) => {
                        format!("was blocked: a limit is reached until {}", free.show())
                    }
                    _ => "was blocked: a limit is reached, and waiting does not help".into(),
                }
            }
            ("Blocked", _) => "was blocked by the rules: one forbids it, or none allows it".into(),
            ("Failed", Some(why)) => format!("failed: {}", why.show()),
            ("Unknown", None) => "may or may not have happened".into(),
            ("Refused", None) => "was refused by the AI".into(),
            ("Cut", None) => "was cut off at its limit of tokens, which counts its thinking too. Raise `max_tokens` of the model, or `ai_max_tokens` in config.yaml".into(),
            ("Invalid", None) => "gave an answer that cannot be used".into(),
            _ => format!("ended as {}", self.show()),
        }
    }

    fn write(&self, out: &mut String, how: How) {
        // A list or a record inside something else needs its brackets to be seen.
        let inner = match how {
            How::Blocks => How::Blocks,
            _ => How::Inside,
        };
        let list = |out: &mut String, items: &[Value], sep: &str| {
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(sep);
                }
                v.write(out, inner);
            }
        };
        let _ = match self {
            Value::Unit | Value::Stream(_) => Ok(()),
            Value::File(file) => write!(out, "{}", file.name),
            Value::Int(n) => write!(out, "{n}"),
            Value::Bool(b) => write!(out, "{b}"),
            Value::Text(s) | Value::Person(s) | Value::Id(s) | Value::Role(s) => write!(out, "{s}"),
            Value::Json(j) => write!(out, "{}", json::show(j)),
            Value::Hidden(h) => write!(out, "{h}"),
            Value::Duration(ms) => write!(out, "{}", show_duration(*ms)),
            Value::Time(ms) => write!(out, "{}", show_time(*ms)),
            Value::List(items) => {
                match how {
                    How::Blocks => list(out, items, "\n"),
                    How::Line => list(out, items, ", "),
                    How::Inside => {
                        out.push('[');
                        list(out, items, ", ");
                        out.push(']');
                    }
                }
                Ok(())
            }
            Value::Context(items) => {
                list(out, items, "\n\n");
                Ok(())
            }
            Value::Record(fields) if fields.len() == 1 => {
                fields[0].1.write(out, how);
                Ok(())
            }
            Value::Record(_) if how == How::Inside => {
                out.push('(');
                self.write(out, How::Line);
                out.push(')');
                Ok(())
            }
            Value::Record(fields) => {
                for (i, (name, v)) in fields.iter().enumerate() {
                    let _ = write!(out, "{}{name}: ", if i > 0 { ", " } else { "" });
                    v.write(out, inner);
                }
                Ok(())
            }
            Value::Decimal(n) => write!(out, "{n}"),
            Value::Map(_) if how == How::Inside => {
                out.push('(');
                self.write(out, How::Line);
                out.push(')');
                Ok(())
            }
            Value::Map(items) => {
                for (i, (k, v)) in items.iter().enumerate() {
                    let sep = if how == How::Blocks { "\n" } else { ", " };
                    out.push_str(if i > 0 { sep } else { "" });
                    k.write(out, inner);
                    out.push_str(": ");
                    v.write(out, inner);
                }
                Ok(())
            }
            // Only seen when nobody looked the record up first.
            Value::Ref(name, id) => {
                write!(out, "{} {id}", name.rsplit('.').next().unwrap_or(name))
            }
            Value::Variant(name, None) => write!(out, "{name}"),
            Value::Variant(name, Some(v)) => {
                let _ = write!(out, "{name}(");
                // It has brackets already.
                v.write(out, if how == How::Blocks { how } else { How::Line });
                write!(out, ")")
            }
        };
    }
}

fn show_duration(ms: i64) -> String {
    for (unit, size) in [
        ("day", 86_400_000),
        ("hour", 3_600_000),
        ("minute", 60_000),
        ("second", 1000),
    ] {
        if ms != 0 && ms % size == 0 {
            let n = ms / size;
            return format!("{n} {unit}{}", if n.abs() == 1 { "" } else { "s" });
        }
    }
    format!("{ms} milliseconds")
}

/// `2026-01-31 09:30:00 UTC`.
pub fn show_time(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days since 1970 to a calendar date, counting years from March so that the leap day
    // comes last.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (h, m, s) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02} UTC")
}
