//! Times as people read them: the parts of one and its text, by the clock of a time zone.

use jiff::fmt::strtime;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime, civil};

use crate::ai::read_parts;
use crate::value::{Value, show_time};
use crate::zone::DAYS;

const TOO_FAR: &str = "This time is too far away for a calendar";

fn zoned(ms: i64, zone: &TimeZone) -> Result<ZonedDateTime, String> {
    let at = Timestamp::from_millisecond(ms).map_err(|_| TOO_FAR)?;
    Ok(at.to_zoned_datetime(zone.clone()))
}

/// The first time that a clock shows this. One that the clock skips comes as much later as
/// the clock jumps.
fn at(when: civil::DateTime, zone: &TimeZone) -> Option<i64> {
    let at = when.to_zoned_datetime(zone.clone()).ok()?;
    Some(at.timestamp().as_millisecond())
}

/// `time.hour` and so on.
pub fn part(ms: i64, name: &str, zone: &TimeZone) -> Result<Value, String> {
    let t = zoned(ms, zone)?;
    Ok(Value::Int(match name {
        "year" => t.year().into(),
        "month" => t.month().into(),
        "day" => t.day().into(),
        "hour" => t.hour().into(),
        "minute" => t.minute().into(),
        "second" => t.second().into(),
        "weekday" => {
            let n = t.weekday().to_monday_zero_offset();
            let day = usize::try_from(n).ok().and_then(|n| DAYS.get(n).copied());
            return Ok(Value::text(day.ok_or(TOO_FAR)?));
        }
        _ => return Err(format!("A time has nothing called `{name}`")),
    }))
}

/// `time.format("%d.%m.%Y %H:%M")`.
pub fn format(ms: i64, form: &str, zone: &TimeZone) -> Result<String, String> {
    strtime::format(form, &zoned(ms, zone)?).map_err(|e| bad_form(form, &e))
}

/// What is wrong with the form of a time, if something is.
pub fn form_error(form: &str) -> Option<String> {
    format(0, form, &TimeZone::UTC).err()
}

fn bad_form(form: &str, e: &jiff::Error) -> String {
    let why = e.to_string();
    let why = why
        .strip_prefix("strftime formatting failed: ")
        .unwrap_or(&why);
    format!("`{form}` is no form of a time: {why}")
}

/// `Time(2026, 1, 31, 9, 30)`. What is left out is the first there is.
pub fn from_parts(parts: &[i64], zone: &TimeZone) -> Result<i64, String> {
    let n = |i: usize, other: i64| parts.get(i).copied().unwrap_or(other);
    let small = |n: i64| i8::try_from(n).ok();
    let found = (|| {
        let year = i16::try_from(n(0, 1)).ok()?;
        let date = civil::Date::new(year, small(n(1, 1))?, small(n(2, 1))?).ok()?;
        let time = civil::Time::new(small(n(3, 0))?, small(n(4, 0))?, small(n(5, 0))?, 0);
        at(date.to_datetime(time.ok()?), zone)
    })();
    found.ok_or_else(|| {
        let parts: Vec<String> = parts.iter().map(i64::to_string).collect();
        format!(
            "There is no `Time({})`. It takes a year, month, day, hour, minute and second",
            parts.join(", ")
        )
    })
}

/// How a time reads inside a text: `2026-01-31 09:30:00 +01:00`, or with `UTC` at the end.
/// `read` takes it back.
pub fn show(ms: i64, zone: &TimeZone) -> String {
    if *zone == TimeZone::UTC {
        return show_time(ms);
    }
    match zoned(ms, zone) {
        // Before there were time zones, a town could be ahead by some seconds.
        Ok(at) if at.offset().seconds() % 60 == 0 => {
            at.strftime("%Y-%m-%d %H:%M:%S %:z").to_string()
        }
        _ => show_time(ms),
    }
}

pub fn has_time(v: &Value) -> bool {
    match v {
        Value::Time(_) => true,
        Value::List(all) | Value::Context(all) => all.iter().any(has_time),
        Value::Record(all) => all.iter().any(|(_, v)| has_time(v)),
        Value::Map(all) => all.iter().any(|(k, v)| has_time(k) || has_time(v)),
        Value::Variant(_, Some(v)) => has_time(v),
        _ => false,
    }
}

/// The value as people read it in this zone: each time in it becomes a text.
pub fn local(v: Value, zone: &TimeZone) -> Value {
    let all = |all: Vec<Value>| all.into_iter().map(|v| local(v, zone)).collect();
    match v {
        Value::Time(ms) => Value::Text(show(ms, zone)),
        Value::List(items) => Value::List(all(items)),
        Value::Context(items) => Value::Context(all(items)),
        Value::Record(fields) => {
            let one = |(n, v)| (n, local(v, zone));
            Value::Record(fields.into_iter().map(one).collect())
        }
        Value::Map(items) => {
            let one = |(k, v)| (local(k, zone), local(v, zone));
            Value::Map(items.into_iter().map(one).collect())
        }
        Value::Variant(name, Some(v)) => Value::variant(&name, Some(local(*v, zone))),
        other => other,
    }
}

/// `text.to_time`: `2026-01-31`, `2026-01-31 09:30`, also with an offset.
pub fn read(text: &str, zone: &TimeZone) -> Option<i64> {
    let (shown, offset) = read_parts(text)?;
    match offset {
        Some(offset) => Some(shown - offset),
        None => {
            let shown = Timestamp::from_millisecond(shown).ok()?;
            at(TimeZone::UTC.to_datetime(shown), zone)
        }
    }
}

/// `text.to_time("%d.%m.%Y")`.
pub fn read_form(text: &str, form: &str, zone: &TimeZone) -> Result<Option<i64>, String> {
    if let Some(e) = form_error(form) {
        return Err(e);
    }
    let Ok(t) = strtime::parse(form, text.trim()) else {
        return Ok(None);
    };
    // One with an offset does not depend on the zone.
    if let Ok(t) = t.to_timestamp() {
        return Ok(Some(t.as_millisecond()));
    }
    let Ok(date) = t.to_date() else {
        if t.year().is_none() || t.month().is_none() || t.day().is_none() {
            return Err(format!(
                "`{form}` does not say which day it is. Use `%Y`, `%m` and `%d` in it"
            ));
        }
        return Ok(None);
    };
    let time = match t.hour() {
        None => civil::Time::midnight(),
        Some(hour) => {
            let (minute, second) = (t.minute().unwrap_or(0), t.second().unwrap_or(0));
            match civil::Time::new(hour, minute, second, 0) {
                Ok(time) => time,
                Err(_) => return Ok(None),
            }
        }
    };
    Ok(at(date.to_datetime(time), zone))
}
