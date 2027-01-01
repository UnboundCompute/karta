//! When an `every` is due, by the clock of a time zone.

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, civil};

use crate::program::When;

/// The zone of `config.yaml`. The list of zones is part of the program.
pub fn find(name: &str) -> Option<TimeZone> {
    TimeZone::get(name).ok()
}

/// The next time after `after`, in milliseconds. `last` is when it was due before.
///
/// A time that the clock skips in spring comes as much later as the clock jumps. One that
/// comes twice in autumn counts only the first time.
pub fn next(when: &When, last: i64, after: i64, zone: &TimeZone) -> Option<i64> {
    match when {
        When::Each(ms) => {
            let passed = after.saturating_sub(last).max(0) / ms;
            last.checked_add(passed.checked_add(1)?.checked_mul(*ms)?)
        }
        When::At { days, minute } => {
            let today = Timestamp::from_millisecond(after).ok()?;
            let today = zone.to_datetime(today).date();
            let (hour, minute) = (minute / 60, minute % 60);
            let time = civil::time(hour as i8, minute as i8, 0, 0);
            // Eight days reach the same day of the next week.
            (0..=8).find_map(|n| {
                let date = today.checked_add(i64::from(n).days()).ok()?;
                let day = date.weekday().to_monday_zero_offset();
                if !days.is_empty() && !days.contains(&(day as u8)) {
                    return None;
                }
                // Takes the later side of a gap and the earlier one of a fold.
                let at = date
                    .to_datetime(time)
                    .to_zoned_datetime(zone.clone())
                    .ok()?;
                let at = at.timestamp().as_millisecond();
                (at > after).then_some(at)
            })
        }
    }
}

pub const DAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

pub fn day(name: &str) -> Option<u8> {
    (0..7).find(|n| DAYS[usize::from(*n)] == name)
}
