//! Overflow-checked integer steps shared by the replay passes.

use crate::combat::risk::UnknownWhy;

pub(super) fn add(a: i32, b: i32) -> Result<i32, UnknownWhy> {
    a.checked_add(b).ok_or(UnknownWhy::Overflow)
}

pub(super) fn mul(a: i32, b: i32) -> Result<i32, UnknownWhy> {
    a.checked_mul(b).ok_or(UnknownWhy::Overflow)
}

pub(super) fn ceil(n: i32, d: i32) -> Result<i32, UnknownWhy> {
    if n < 0 || d <= 0 {
        return Err(UnknownWhy::Overflow);
    }
    Ok(add(n, d - 1)? / d)
}
