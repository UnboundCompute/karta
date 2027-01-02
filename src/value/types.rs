//! The types of values.

use serde::{Deserialize, Serialize};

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
    /// A type of the program that holds itself, by its name, where it stands inside a type.
    Own(String),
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
            Type::Union(name, _) | Type::Own(name) => name.clone(),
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
            (Type::Union(a, _) | Type::Own(a), Type::Union(b, _) | Type::Own(b))
            | (Type::Own(a), Type::Record(b, _))
            | (Type::Record(a, _), Type::Own(b)) => a == b,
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
