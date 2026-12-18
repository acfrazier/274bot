/// Frozen `withdrawOp` amounts (`api/bank/bankOps.ts:5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WithdrawAmount {
    All,
    Ten,
    Five,
    X,
    One,
    Any,
}

impl WithdrawAmount {
    /// The frozen `switch (amount)` cases; anything else matches none.
    pub fn parse(amount: &str) -> Option<Self> {
        Some(match amount {
            "all" => Self::All,
            "10" => Self::Ten,
            "5" => Self::Five,
            "x" => Self::X,
            "1" => Self::One,
            "any" => Self::Any,
            _ => return None,
        })
    }
}

const WITHDRAW: &str = "withdraw";

fn after_withdraw(op: &str, at: usize) -> Option<&str> {
    let word = op.get(at..at + WITHDRAW.len())?;
    word.eq_ignore_ascii_case(WITHDRAW)
        .then(|| op[at + WITHDRAW.len()..].trim_start_matches(is_withdraw_gap))
}

fn is_withdraw_gap(c: char) -> bool {
    c.is_whitespace() || c == '-'
}

fn withdraw_anywhere(op: &str, rest_ok: fn(&str) -> bool) -> bool {
    (0..op.len()).any(|at| after_withdraw(op, at).is_some_and(rest_ok))
}

fn rest_is_all(rest: &str) -> bool {
    rest.get(..3)
        .is_some_and(|all| all.eq_ignore_ascii_case("all"))
}

fn rest_is_five(rest: &str) -> bool {
    rest.strip_prefix('5')
        .is_some_and(|tail| !starts_word_char(tail))
}

fn starts_word_char(tail: &str) -> bool {
    tail.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn rest_is_x(rest: &str) -> bool {
    rest.starts_with('x') || rest.starts_with('X')
}

fn rest_starts_ten(rest: &str) -> bool {
    rest.starts_with("10")
}

/// Frozen `withdrawOp(ops, amount)` (`api/bank/bankOps.ts:5-21`): the index
/// of the first op whose label matches the amount's pattern, read off the
/// row's own ops. Unanchored patterns match `withdraw` anywhere in the label.
pub fn withdraw_op<'a>(
    ops: impl IntoIterator<Item = &'a str>,
    amount: WithdrawAmount,
) -> Option<usize> {
    ops.into_iter().position(|op| match amount {
        WithdrawAmount::All => withdraw_anywhere(op, rest_is_all),
        WithdrawAmount::Ten => withdraw_anywhere(op, rest_starts_ten),
        WithdrawAmount::Five => withdraw_anywhere(op, rest_is_five),
        WithdrawAmount::X => withdraw_anywhere(op, rest_is_x),
        WithdrawAmount::One => after_withdraw(op, 0) == Some("1"),
        WithdrawAmount::Any => after_withdraw(op, 0).is_some(),
    })
}
