//! Times as the AI writes them: `2026-01-31T09:30:00+01:00`.

/// The time in milliseconds. Without an offset it is meant as UTC.
pub fn read_time(text: &str) -> Option<i64> {
    let (shown, offset) = read_parts(text)?;
    Some(shown - offset.unwrap_or(0))
}

/// What the clock shows, as if it were UTC, and how far it is ahead of UTC if the text says so.
pub fn read_parts(text: &str) -> Option<(i64, Option<i64>)> {
    let text = text.trim();
    let (date, rest) = text.split_at_checked(10)?;
    let mut parts = date.splitn(3, '-').map(number);
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=days).contains(&day) {
        return None;
    }
    let rest = rest.trim_start_matches(['T', 't', ' ']);
    let at = rest.find(['+', '-', 'Z', 'z', 'U']).unwrap_or(rest.len());
    let (clock, zone) = rest.split_at(at);
    let mut clock = clock.trim().split('.').next()?.splitn(3, ':');
    let mut next = |most: i64| match clock.next() {
        None | Some("") => Some(0),
        Some(n) => number(n).filter(|n| *n <= most),
    };
    let secs = next(23)? * 3600 + next(59)? * 60 + next(59)?;
    let shift = match zone.trim() {
        "" => None,
        "Z" | "z" | "UTC" => Some(0),
        zone => {
            let (sign, of) = zone.split_at(1);
            let of = of.replace(':', "");
            let n = number(&of)?;
            let minutes = match of.len() {
                2 => n * 60,
                4 => n / 100 * 60 + n % 100,
                _ => return None,
            };
            Some(if sign == "-" { -minutes } else { minutes } * 60_000)
        }
    };
    // Counted from March, so that the leap day comes last.
    let y = if month > 2 { year } else { year - 1 };
    let m = (month + 9) % 12;
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1 - 719_468;
    Some(((days * 86_400 + secs) * 1000, shift))
}

fn number(text: &str) -> Option<i64> {
    let good = (1..=4).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    good.then(|| text.parse().ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::read_time;
    use crate::value::show_time;

    #[test]
    fn times_are_read_with_their_offset() {
        let show = |t: &str| read_time(t).map(show_time);
        let is = |t: &str, s: &str| assert_eq!(show(t).as_deref(), Some(s), "{t}");
        is("2026-01-31T09:30:00+01:00", "2026-01-31 08:30:00 UTC");
        is("2024-02-29 23:59:59Z", "2024-02-29 23:59:59 UTC");
        is("2026-03-01", "2026-03-01 00:00:00 UTC");
        is("1969-12-31T19:00-0500", "1970-01-01 00:00:00 UTC");
        for bad in ["2026-02-29", "2026-13-01", "soon", "", "2026-01-31T25:00"] {
            assert_eq!(read_time(bad), None, "{bad}");
        }
    }
}
