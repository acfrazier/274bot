//! Bounded withdraw chunks and the fill policy over posted action labels.

use super::*;

/// One frozen `nextWithdrawChunk` step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Chunk {
    /// Withdraw-X for this many.
    X(f64),
    /// `Withdraw-10` / `Withdraw-5` / `Withdraw-1`.
    Op(&'static str),
}

/// Frozen `nextWithdrawChunk(need)`: Withdraw-X above 10, else the 10/5/1
/// ladder; nothing for no need. This published compatibility policy is
/// deliberately not [`withdraw_click`]'s ladder (need 7 is Withdraw-5
/// here, Withdraw-X/7 there); the callers that chunk by it — compat
/// `withdrawTo` and the hunt bank — keep their recorded emits.
pub fn next_chunk(need: f64) -> Option<Chunk> {
    if need <= 0.0 {
        None
    } else if need > 10.0 {
        Some(Chunk::X(need))
    } else {
        Some(Chunk::Op(fixed_chunk(need)))
    }
}

pub(super) const FIXED_WITHDRAWS: [(i32, &str); 3] =
    [(10, "Withdraw-10"), (5, "Withdraw-5"), (1, "Withdraw-1")];

/// The fixed operation for a positive need when Withdraw-X is unavailable.
pub fn fixed_chunk(need: f64) -> &'static str {
    let [ten, five, one] = FIXED_WITHDRAWS;
    if need >= f64::from(ten.0) {
        ten.1
    } else if need >= f64::from(five.0) {
        five.1
    } else {
        one.1
    }
}

/// The 1-based op slot in `actions` whose normalized label equals
/// `wanted`, first match wins.
pub fn action_op_in(actions: &[Option<String>], wanted: &str) -> Option<i32> {
    actions
        .iter()
        .position(|label| label_is_normalized(label, wanted))
        .map(|index| index as i32 + 1)
}

/// Whether an action label normalizes to `wanted`.
fn label_is_normalized(label: &Option<String>, wanted: &str) -> bool {
    label
        .as_deref()
        .is_some_and(|label| normalized_action_eq(label, wanted))
}

/// The 1-based All slot in `actions`: the first label whose normalized
/// form contains `all`, no fallback ([`all_op`] over the slice).
pub fn all_op_in(actions: &[Option<String>]) -> Option<i32> {
    actions
        .iter()
        .position(|label| label.as_deref().is_some_and(contains_all))
        .map(|index| index as i32 + 1)
}

/// The slot of the label for exactly `count` (`Withdraw {count}`, any
/// separator spelling). The `-` of a negative count normalizes away, as
/// it does for a `Withdraw-10` label.
pub fn withdraw_count_op_in(actions: &[Option<String>], count: i32) -> Option<i32> {
    let mut digits = ['\0'; 10];
    let mut at = digits.len();
    let mut n = i64::from(count).unsigned_abs();
    loop {
        at -= 1;
        digits[at] = char::from_digit(u32::try_from(n % 10).unwrap_or(0), 10).unwrap_or('0');
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let digits = &digits[at..];
    actions
        .iter()
        .position(|label| label_is_withdraw_count(label, digits))
        .map(|index| index as i32 + 1)
}

/// Whether an action label normalizes to `withdraw` followed by `digits`.
fn label_is_withdraw_count(label: &Option<String>, digits: &[char]) -> bool {
    label.as_deref().is_some_and(|label| {
        normalized_action_chars(label).eq("withdraw".chars().chain(digits.iter().copied()))
    })
}

/// The compiled host fill policy (BankBudget's bounded fill): an exact
/// `Withdraw {count}` label, then
/// All only when the fill consumes the current stock, then the
/// Withdraw-X continuation. The boolean is "needs the amount dialog".
/// Distinct from [`load_click`], the compat `withdrawLoad` policy.
pub fn fill_click_in(actions: &[Option<String>], count: i32, stock: i32) -> Option<(i32, bool)> {
    withdraw_count_op_in(actions, count)
        .map(|op| (op, false))
        .or_else(|| fill_all_op_in(actions, count, stock))
        .or_else(|| Some((action_op_in(actions, "Withdraw X")?, true)))
}

/// The All op of a fill that consumes the whole stock; any other fill has none.
fn fill_all_op_in(actions: &[Option<String>], count: i32, stock: i32) -> Option<(i32, bool)> {
    if count != stock {
        return None;
    }
    all_op_in(actions).map(|op| (op, false))
}
