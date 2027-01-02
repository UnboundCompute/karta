//! Random numbers. What a case drew is remembered, so that it draws the same one after a
//! restart.

use super::frame::Frame;
use super::{Res, error};
use crate::value::Value;

/// `random(1, 6)`, or `list.random` if there is no range.
pub(super) fn random(f: &mut Frame, range: bool) -> Res<Value> {
    if range {
        let (to, from) = (f.pop()?, f.pop()?);
        let (Value::Int(from), Value::Int(to)) = (from, to) else {
            return error("`random` needs two whole numbers");
        };
        if from > to {
            return error(format!(
                "`random({from}, {to})` has no number to give: the first must not be larger than the second"
            ));
        }
        let n = i128::from(from) + below(i128::from(to) - i128::from(from) + 1)?;
        return Ok(Value::Int(i64::try_from(n).unwrap_or(to)));
    }
    let Value::List(mut l) = f.pop()? else {
        return error(super::values::NOT_A_LIST);
    };
    if l.is_empty() {
        return Ok(Value::none());
    }
    let size = i128::try_from(l.len()).unwrap_or(1);
    let at = usize::try_from(below(size)?).unwrap_or(0);
    Ok(Value::some(l.swap_remove(at)))
}

/// From 0 up to, but not with, `size`. Every number is as likely as the others.
fn below(size: i128) -> Res<i128> {
    let mut bytes = [0; 15];
    if aws_lc_rs::rand::fill(&mut bytes).is_err() {
        return error("There are no random numbers to be had");
    }
    // 120 bits against at most 64: what the rest of the division favours is too small to see.
    let n = bytes.iter().fold(0, |n, b| n << 8 | i128::from(*b));
    Ok(n % size.max(1))
}
