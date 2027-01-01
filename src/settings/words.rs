//! How single values are written: times, whole numbers, prices.

const SECOND: i64 = 1000;

/// `500ms`, `10s`, `30m`, `24h` or `7d`, in milliseconds.
pub(super) fn time(text: &str) -> Option<i64> {
    let split = text.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = text.split_at(split);
    let unit = match unit.trim_start() {
        "ms" => 1,
        "s" => SECOND,
        "m" => 60 * SECOND,
        "h" => 3600 * SECOND,
        "d" => 24 * 3600 * SECOND,
        _ => return None,
    };
    number.parse::<i64>().ok()?.checked_mul(unit)
}

/// A whole number, also with `_` between digits.
pub(super) fn whole(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let good = digits.starts_with(|c: char| c.is_ascii_digit())
        && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
    if !good {
        return None;
    }
    text.replace('_', "").parse().ok()
}

/// A number with a point, times ten to the power of `places`. No binary fraction is involved,
/// so that 0.1 is exactly a tenth. `None` also when it has more places than that.
pub(super) fn scaled(text: &str, places: usize) -> Option<i64> {
    let (before, after) = text.split_once('.').unwrap_or((text, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if before.is_empty() || !digits(before) || !digits(after) || after.len() > places {
        return None;
    }
    format!("{before}{after:0<places$}").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_need_a_unit() {
        assert_eq!(time("10s"), Some(10_000));
        assert_eq!(time("24h"), Some(86_400_000));
        assert_eq!(time("10"), None);
        assert_eq!(time("s"), None);
        assert_eq!(time("1 week"), None);
    }

    #[test]
    fn prices_are_exact() {
        assert_eq!(scaled("0.1", 6), Some(100_000));
        assert_eq!(scaled("15", 6), Some(15_000_000));
        assert_eq!(scaled("0.0000001", 6), None);
        assert_eq!(scaled("-1", 6), None);
        assert_eq!(scaled("1.", 6), Some(1_000_000));
    }
}
