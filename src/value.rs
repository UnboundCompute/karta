//! Values a running program works with, and the types the checker gives them.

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

impl std::fmt::Display for RowId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RowId::Int(n) => write!(f, "{n}"),
            RowId::Text(s) => write!(f, "{s}"),
        }
    }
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
        self.write(&mut out);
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
            ("Cut", None) => "was cut off before the answer was complete".into(),
            ("Invalid", None) => "gave an answer that cannot be used".into(),
            _ => format!("ended as {}", self.show()),
        }
    }

    fn write(&self, out: &mut String) {
        let list = |out: &mut String, items: &[Value], sep: &str| {
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(sep);
                }
                v.write(out);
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
                list(out, items, "\n");
                Ok(())
            }
            Value::Context(items) => {
                list(out, items, "\n\n");
                Ok(())
            }
            Value::Record(fields) if fields.len() == 1 => {
                fields[0].1.write(out);
                Ok(())
            }
            Value::Record(fields) => {
                for (i, (name, v)) in fields.iter().enumerate() {
                    let _ = write!(out, "{}{name}: ", if i > 0 { ", " } else { "" });
                    v.write(out);
                }
                Ok(())
            }
            Value::Decimal(n) => write!(out, "{n}"),
            Value::Map(items) => {
                for (i, (k, v)) in items.iter().enumerate() {
                    out.push_str(if i > 0 { "\n" } else { "" });
                    k.write(out);
                    out.push_str(": ");
                    v.write(out);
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
                v.write(out);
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Type {
    /// Unknown, after an error or for an empty list. Fits everywhere, and is tested when run.
    Any,
    Unit,
    /// Code that never gets this far, such as a block that ends with `return`.
    Never,
    Text,
    Int,
    Bool,
    Duration,
    Time,
    Person,
    Id,
    Sent,
    /// For the AI. Both hold a `Value::File`.
    Image,
    File,
    /// A text that is still being written.
    Stream,
    Json,
    /// A text with a secret in it.
    Secret,
    Context,
    List(Box<Type>),
    Option(Box<Type>),
    Record(String, Vec<(String, Type)>),
    /// A record of this `data`. Holds only the name, because records can point in circles.
    Data(String),
    /// How an action ended.
    Action(Box<Type>),
    /// How an AI call ended.
    Think(Box<Type>),
    Why,
    Decimal,
    Map(Box<Type>, Box<Type>),
    /// A type of the program that is one of several things.
    Union(String, Vec<(String, Option<Type>)>),
}

impl Type {
    pub fn list(t: Type) -> Type {
        Type::List(Box::new(t))
    }
    pub fn option(t: Type) -> Type {
        Type::Option(Box::new(t))
    }

    pub fn map(k: Type, v: Type) -> Type {
        Type::Map(Box::new(k), Box::new(v))
    }

    pub fn show(&self) -> String {
        match self {
            Type::Map(k, v) => format!("Map<{}, {}>", k.show(), v.show()),
            Type::Union(name, _) => name.clone(),
            Type::Any => "unknown".into(),
            Type::Unit => "nothing".into(),
            Type::Never => "nothing".into(),
            Type::List(t) => format!("List<{}>", t.show()),
            Type::Option(t) => format!("Option<{}>", t.show()),
            Type::Record(name, _) if !name.is_empty() => name.clone(),
            Type::Record(_, fields) => {
                let fs: Vec<String> = fields
                    .iter()
                    .map(|(n, t)| format!("{n}: {}", t.show()))
                    .collect();
                format!("{{ {} }}", fs.join(", "))
            }
            Type::Json => "JSON value".into(),
            Type::Secret => "text with a secret".into(),
            Type::Data(name) => name.rsplit('.').next().unwrap_or(name).into(),
            Type::Action(_) => "the result of an action".into(),
            Type::Think(_) => "the result of an AI call".into(),
            Type::Why => "the reason an action was blocked".into(),
            Type::Stream => "Stream<Text>".into(),
            other => format!("{other:?}"),
        }
    }

    pub fn fits(&self, other: &Type) -> bool {
        match (self, other) {
            (Type::Any | Type::Never, _) | (_, Type::Any | Type::Never) => true,
            (Type::List(a), Type::List(b))
            | (Type::Option(a), Type::Option(b))
            | (Type::Action(a), Type::Action(b))
            | (Type::Think(a), Type::Think(b)) => a.fits(b),
            (Type::Map(a, b), Type::Map(c, d)) => a.fits(c) && b.fits(d),
            (Type::Union(a, _), Type::Union(b, _)) => a == b,
            (Type::Record(m, _), Type::Record(n, _))
                if !m.is_empty() && !n.is_empty() && m != n =>
            {
                false
            }
            (Type::Record(_, a), Type::Record(_, b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|((n, t), (m, u))| n == m && t.fits(u))
            }
            (a, b) => a == b,
        }
    }

    /// Prefers the more exact of two types that fit each other.
    pub fn join(self, other: Type) -> Type {
        match (self, other) {
            (Type::Any | Type::Never, t) | (t, Type::Any | Type::Never) => t,
            (Type::List(a), Type::List(b)) => Type::list(a.join(*b)),
            (Type::Option(a), Type::Option(b)) => Type::option(a.join(*b)),
            (Type::Map(a, b), Type::Map(c, d)) => Type::map(a.join(*c), b.join(*d)),
            (Type::Record(n, _), t @ Type::Record(..)) if n.is_empty() => t,
            (a, _) => a,
        }
    }

    /// Depth and number of parts. Both are limited, so that types and saved values stay small.
    pub fn size(&self) -> (usize, usize) {
        let all = |parts: &mut dyn Iterator<Item = &Type>| {
            parts.fold((1, 1), |(d, n), t| {
                let (td, tn) = t.size();
                (d.max(td + 1), n + tn)
            })
        };
        match self {
            Type::Map(k, v) => all(&mut [&**k, &**v].into_iter()),
            Type::Union(_, vs) => all(&mut vs.iter().filter_map(|(_, t)| t.as_ref())),
            Type::List(t) | Type::Option(t) | Type::Action(t) | Type::Think(t) => {
                let (d, n) = t.size();
                (d + 1, n + 1)
            }
            Type::Record(_, fields) => all(&mut fields.iter().map(|(_, t)| t)),
            _ => (1, 1),
        }
    }

    /// Is there a secret anywhere inside?
    pub fn has_secret(&self) -> bool {
        match self {
            Type::Secret => true,
            Type::List(t) | Type::Option(t) | Type::Action(t) | Type::Think(t) => t.has_secret(),
            Type::Map(k, v) => k.has_secret() || v.has_secret(),
            Type::Record(_, fields) => fields.iter().any(|(_, t)| t.has_secret()),
            Type::Union(_, all) => all
                .iter()
                .any(|(_, t)| t.as_ref().is_some_and(Type::has_secret)),
            _ => false,
        }
    }

    /// The ways a value of this type can look, for `match`.
    pub fn variants(&self) -> Option<Vec<(String, Option<Type>)>> {
        let fixed = match self {
            Type::Union(_, all) => return Some(all.clone()),
            Type::Option(t) => vec![("Some", Some((**t).clone())), ("None", None)],
            Type::Action(t) => vec![
                ("Done", Some((**t).clone())),
                ("Failed", Some(Type::Text)),
                ("Blocked", Some(Type::Why)),
                ("Unknown", None),
            ],
            Type::Think(t) => vec![
                ("Answer", Some((**t).clone())),
                ("Refused", None),
                ("Cut", None),
                ("Invalid", None),
                ("Failed", Some(Type::Text)),
            ],
            Type::Why => vec![("Limit", Some(Type::option(Type::Time))), ("Rule", None)],
            _ => return None,
        };
        let named = fixed.into_iter().map(|(n, t)| (n.to_string(), t));
        Some(named.collect())
    }
}
