//! Secrets inside a running program.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

const HIDDEN: &str = "[hidden]";
/// Hiding something shorter would also hide innocent words.
const SHORTEST: usize = 6;

/// A text that holds a secret. Everything that prints or saves values goes through `Debug`,
/// `Display` or `Serialize`, and those give `[hidden]`. Only `reveal` gives the real text, at
/// the moment something is sent.
#[derive(Clone, PartialEq)]
pub struct Hidden(String);

impl Hidden {
    pub fn new(text: String) -> Hidden {
        Hidden(text)
    }
    pub(super) fn reveal(&self) -> &str {
        &self.0
    }
    /// A text built from several parts, some of them secret.
    pub fn join(parts: Vec<crate::value::Value>) -> Hidden {
        use crate::value::Value;
        let parts = parts.into_iter().map(|p| match p {
            Value::Hidden(h) => h.0,
            other => other.show(),
        });
        Hidden(parts.collect())
    }
}

impl std::fmt::Debug for Hidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(HIDDEN)
    }
}
impl std::fmt::Display for Hidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(HIDDEN)
    }
}
impl Serialize for Hidden {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(HIDDEN)
    }
}
impl<'de> Deserialize<'de> for Hidden {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Hidden)
    }
}

/// Reads a secret from the environment.
pub fn read(name: &str) -> Result<String, String> {
    match std::env::var(name) {
        Ok(text) if !text.is_empty() => Ok(text),
        _ => Err(format!(
            "The secret `{name}` is not set. Put it in the environment before starting karta"
        )),
    }
}

/// The second defence: a service may send a secret back in its answer or its error. Takes it
/// out of everything that leaves the code of an action.
#[derive(Clone, Default)]
pub struct Cleaner(Vec<String>);

impl Cleaner {
    pub fn new(names: &[String]) -> Cleaner {
        let mut found: Vec<String> = names
            .iter()
            .filter_map(|n| std::env::var(n).ok())
            .filter(|s| s.len() >= SHORTEST)
            .collect();
        // One secret may hold another.
        found.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Cleaner(found)
    }

    pub fn text(&self, text: String) -> String {
        self.0.iter().fold(text, |t, s| {
            if t.contains(s.as_str()) {
                t.replace(s.as_str(), HIDDEN)
            } else {
                t
            }
        })
    }

    pub fn value(&self, v: crate::value::Value) -> crate::value::Value {
        use crate::value::Value as V;
        if self.0.is_empty() {
            return v;
        }
        let all = |items: Vec<V>| items.into_iter().map(|v| self.value(v)).collect();
        match v {
            V::Text(s) => V::Text(self.text(s)),
            V::Id(s) => V::Id(self.text(s)),
            V::Person(s) => V::Person(self.text(s)),
            V::List(items) => V::List(all(items)),
            V::Context(items) => V::Context(all(items)),
            V::Map(items) => V::Map(
                items
                    .into_iter()
                    .map(|(k, v)| (self.value(k), self.value(v)))
                    .collect(),
            ),
            V::Record(fields) => V::Record(
                fields
                    .into_iter()
                    .map(|(n, v)| (n, self.value(v)))
                    .collect(),
            ),
            V::Variant(n, v) => V::Variant(n, v.map(|v| Box::new(self.value(*v)))),
            V::Json(j) => V::Json(self.json(j)),
            other => other,
        }
    }

    fn json(&self, j: serde_json::Value) -> serde_json::Value {
        use serde_json::Value as J;
        match j {
            J::String(s) => J::String(self.text(s)),
            J::Array(items) => J::Array(items.into_iter().map(|j| self.json(j)).collect()),
            J::Object(map) => map
                .into_iter()
                .map(|(k, v)| (self.text(k), self.json(v)))
                .collect(),
            other => other,
        }
    }
}
