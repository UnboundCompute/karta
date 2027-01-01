//! The signature of a webhook: it proves who sent the event, and with a time also when.

use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::{constant_time, hmac};

use super::answer::{Answer, refuse};
use super::hex;
use super::request::Request;
use crate::outside::read_secret;
use crate::program::{Bit, Signed};

/// Checks the signature over the bytes as they came, before anything reads them.
pub(super) fn check(s: &Signed, r: &Request) -> Result<(), Answer> {
    let key = read_secret(&s.key).map_err(|_| refuse(500, "The key of this webhook is missing"))?;
    let given = r.header(&s.header.to_ascii_lowercase())?;
    let time = match &s.time {
        Some(name) => r.header(&name.to_ascii_lowercase())?,
        None => None,
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    match given {
        Some(given) => fits(s, key.as_bytes(), given, time, &r.body, now),
        None => Err("The signature is missing or wrong"),
    }
    .map_err(|why| refuse(401, why))
}

fn fits(
    s: &Signed,
    key: &[u8],
    given: &str,
    time: Option<&str>,
    body: &[u8],
    now: i64,
) -> Result<(), &'static str> {
    const WRONG: &str = "The signature is missing or wrong";
    let mut time = time.map(str::trim);
    let mut signs = Vec::new();
    if s.form.is_empty() {
        signs.push(given.strip_prefix("sha256=").unwrap_or(given));
    } else {
        // While a key is changed there can be a signature for each.
        for text in given.split(',').map(str::trim) {
            for part in &s.form {
                let inner = text.strip_prefix(part.before.as_str());
                match inner.and_then(|t| t.strip_suffix(part.after.as_str())) {
                    Some(t) if part.time => time = Some(t),
                    Some(t) => signs.push(t),
                    None => {}
                }
            }
        }
    }
    let mut over = Vec::new();
    for bit in &s.over {
        over.extend_from_slice(match bit {
            Bit::Text(t) => t.as_bytes(),
            Bit::Time => time.ok_or(WRONG)?.as_bytes(),
            Bit::Body => body,
            Bit::Sign => &[],
        });
    }
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let real = hmac::sign(&key, &over);
    let same = |a: &str, b: &str| {
        constant_time::verify_slices_are_equal(a.as_bytes(), b.as_bytes()).is_ok()
    };
    // Services write the same bytes in one of these two ways.
    let (hex, base64) = (hex(real.as_ref()), base64(real.as_ref()));
    let right = |sign: &&str| same(&sign.to_ascii_lowercase(), &hex) || same(sign, &base64);
    if !signs.iter().any(right) {
        return Err(WRONG);
    }
    if let Some(within) = s.within {
        let at: i64 = time.and_then(|t| t.parse().ok()).ok_or(WRONG)?;
        // Seconds, or milliseconds if the number is that large.
        let at = if at.unsigned_abs() < 100_000_000_000 {
            at * 1000
        } else {
            at
        };
        if now.abs_diff(at) > within.unsigned_abs() {
            return Err("The signature is too old, or from the future");
        }
    }
    Ok(())
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let n = (0..3).fold(0, |n, i| n << 8 | usize::from(*three.get(i).unwrap_or(&0)));
        for i in 0..4 {
            out.push(if i <= three.len() {
                char::from(LETTERS[n >> (18 - 6 * i) & 63])
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::SignPart;

    fn part(before: &str, time: bool) -> SignPart {
        SignPart {
            before: before.into(),
            after: String::new(),
            time,
        }
    }

    #[test]
    fn reads_a_header_with_the_time_in_it() {
        let s = Signed {
            header: "X-Sign".into(),
            key: "K".into(),
            form: vec![part("t=", true), part("v1=", false)],
            over: vec![Bit::Time, Bit::Text(".".into()), Bit::Body],
            time: None,
            within: Some(300_000),
        };
        let sign = |t: &str| {
            let key = hmac::Key::new(hmac::HMAC_SHA256, b"k");
            hex(hmac::sign(&key, format!("{t}.hello").as_bytes()).as_ref())
        };
        let try_it = |given: &str, now| fits(&s, b"k", given, None, b"hello", now);
        let good = format!("t=1000,v0=x,v1=old, v1={}", sign("1000"));
        assert!(try_it(&good, 1_200_000).is_ok());
        assert!(try_it(&good, 1_400_000).unwrap_err().contains("too old"));
        assert!(try_it(&good, 600_000).unwrap_err().contains("too old"));
        // A new time with an old signature.
        let moved = format!("t=1300,v1={}", sign("1000"));
        assert!(try_it(&moved, 1_400_000).is_err());
        assert!(try_it(&format!("v1={}", sign("1000")), 1_000_000).is_err());
        assert!(try_it("", 1_000_000).is_err());
    }

    #[test]
    fn writes_base64() {
        let pairs = [
            ("", ""),
            ("a", "YQ=="),
            ("ab", "YWI="),
            ("abc", "YWJj"),
            ("~~~?", "fn5+Pw=="),
        ];
        for (text, wanted) in pairs {
            assert_eq!(base64(text.as_bytes()), wanted);
        }
    }
}
