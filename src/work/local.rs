//! What a person or an AI reads, by the clock of the settings. What is saved stays as it is.

use jiff::tz::TimeZone;

use super::Desk;
use crate::value::Value;
use crate::{clock, zone};

impl Desk<'_> {
    /// The settings name only zones that exist.
    pub fn zone(&self) -> TimeZone {
        zone::find(&self.settings.time_zone).unwrap_or(TimeZone::UTC)
    }

    /// The value with its times written out. Only for what is shown.
    pub fn local(&self, v: Value) -> Value {
        match clock::has_time(&v) {
            true => clock::local(v, &self.zone()),
            false => v,
        }
    }

    pub fn local_time(&self, ms: i64) -> String {
        clock::show(ms, &self.zone())
    }

    /// How an action or an AI call ended, as `Value::ending`.
    pub fn ending(&self, v: &Value) -> String {
        self.local(v.clone()).ending()
    }
}
