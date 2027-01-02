//! Times by the clock of the settings: their parts, their text, and times made from either.

use super::methods::method;
use super::{Res, Turn, error};
use crate::clock;
use crate::value::Value;
use crate::zone;

impl Turn<'_> {
    /// What needs the clock of the settings. Gives `None` for everything else.
    pub(super) fn clocked(&self, of: &Value, name: &str, args: &[Value]) -> Option<Res<Value>> {
        let zone = || {
            let name = &self.desk.settings.time_zone;
            zone::find(name).ok_or_else(|| format!("There is no time zone `{name}`"))
        };
        let given = match (of, name, args) {
            (Value::Time(ms), "format", [Value::Text(form)]) => {
                zone().and_then(|z| clock::format(*ms, form, &z).map(Value::Text))
            }
            (Value::Time(ms), _, []) if name != "as_json" => {
                zone().and_then(|z| clock::part(*ms, name, &z))
            }
            (Value::Text(text), "to_time", []) => zone().map(|z| maybe(clock::read(text, &z))),
            (Value::Text(text), "to_time", [Value::Text(form)]) => {
                zone().and_then(|z| clock::read_form(text, form, &z).map(maybe))
            }
            (Value::List(parts), "to_time", []) => zone().and_then(|z| {
                let parts: Vec<i64> = parts.iter().filter_map(whole).collect();
                clock::from_parts(&parts, &z).map(Value::Time)
            }),
            (Value::List(_), "join", _) if clock::has_time(of) => {
                return Some(method(self.desk.local(of.clone()), name, args));
            }
            _ => return None,
        };
        Some(given.or_else(error))
    }
}

fn maybe(ms: Option<i64>) -> Value {
    ms.map_or_else(Value::none, |ms| Value::some(Value::Time(ms)))
}

fn whole(v: &Value) -> Option<i64> {
    match v {
        Value::Int(n) => Some(*n),
        _ => None,
    }
}
