//! Hunt-bank policy over the shared bank-row view.
//!
//! The isolate owns effect delivery and deadlines. This module owns the
//! frozen hunt choices and decides when a posted bank operation has settled.

use super::ops::{self, BankRow, Chunk};

/// Hunt's item-name comparison: ASCII case-insensitive, without Unicode folding.
pub fn name_matches(actual: &str, expected: &str) -> bool {
    actual.eq_ignore_ascii_case(expected)
}

/// Whether a row's posted name matches a hunt item name.
pub fn ascii_row_named<R: BankRow>(row: &R, name: &str) -> bool {
    row.name().is_some_and(|actual| name_matches(actual, name))
}

/// Total positive count of one item id, matching the hunt snapshot policy.
pub fn positive_count_id<R: BankRow>(rows: &[R], id: i32) -> i32 {
    rows.iter()
        .filter(|row| row.id() == id && row.count() > 0)
        .map(BankRow::count)
        .sum()
}

/// Total positive count of rows whose names match a hunt item name.
pub fn named_count<R: BankRow>(rows: &[R], name: &str) -> i32 {
    rows.iter()
        .filter(|row| row.count() > 0 && ascii_row_named(*row, name))
        .map(BankRow::count)
        .sum()
}

/// Whether a row has a posted, non-negative inventory slot.
pub fn is_slotted<R: BankRow>(row: &R) -> bool {
    row.slot().is_some_and(|slot| slot >= 0)
}

/// Positive-count rows with a posted inventory slot.
pub fn slotted<R: BankRow>(rows: &[R]) -> impl Iterator<Item = &R> {
    rows.iter()
        .filter(|row| row.count() > 0 && is_slotted(*row))
}

/// Total positive count of one id in slotted rows.
pub fn slotted_count_id<R: BankRow>(rows: &[R], id: i32) -> i32 {
    slotted(rows)
        .filter(|row| row.id() == id)
        .map(BankRow::count)
        .sum()
}

/// Whether any slotted row has this id.
pub fn slotted_has_id<R: BankRow>(rows: &[R], id: i32) -> bool {
    slotted(rows).any(|row| row.id() == id)
}

/// Total positive count of a name in slotted rows.
pub fn slotted_named_count<R: BankRow>(rows: &[R], name: &str) -> i32 {
    slotted(rows)
        .filter(|row| ascii_row_named(*row, name))
        .map(BankRow::count)
        .sum()
}

/// Whether any slotted row has this name.
pub fn slotted_has_name<R: BankRow>(rows: &[R], name: &str) -> bool {
    slotted(rows).any(|row| ascii_row_named(row, name))
}

/// Whether a positive-count row in an equipment page has this name.
pub fn equipped_has_name<R: BankRow>(rows: &[R], name: &str) -> bool {
    rows.iter()
        .any(|row| row.count() > 0 && ascii_row_named(row, name))
}

/// Whether an item is equipped, on the open bank-side page, or in a slotted pack row.
pub fn held_name<R: BankRow>(
    inventory: &[R],
    equipment: &[R],
    bank_side: &[R],
    name: &str,
) -> bool {
    equipped_has_name(equipment, name)
        || equipped_has_name(bank_side, name)
        || slotted_has_name(inventory, name)
}

/// The first positive-count, named bank row matching the hunt item name.
pub fn find_named<'a, R: BankRow>(rows: &'a [R], name: &str) -> Option<&'a R> {
    if name.is_empty() {
        return None;
    }
    rows.iter()
        .find(|row| row.count() > 0 && ascii_row_named(*row, name))
}

/// Whether any item action contains the hunt's Wear or Wield verb.
pub fn can_wear<R: BankRow>(row: &R) -> bool {
    (1..=row.op_len())
        .filter_map(|op| row.op_label(op))
        .any(|label| contains_ascii_case(label, "wear") || contains_ascii_case(label, "wield"))
}

fn contains_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// The frozen hunt withdraw action selected from its requested target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WithdrawAction<'a> {
    Fixed(&'static str),

    X { count: i32, action: &'a str },
}

/// Select the hunt bank's frozen next withdraw action for a held target.
pub fn next_withdraw_action<R: BankRow>(row: &R, have: i32, want: i32) -> WithdrawAction<'_> {
    match ops::next_chunk(f64::from(want) - f64::from(have)) {
        Some(Chunk::X(count)) => {
            let action = (1..=row.op_len())
                .filter_map(|op| row.op_label(op))
                .find(|label| ops::dash_space_eq(label, "Withdraw X"));
            match action {
                Some(action) => WithdrawAction::X {
                    count: (count.max(0.0) as i32).max(1),
                    action,
                },
                None => WithdrawAction::Fixed("Withdraw-10"),
            }
        }
        Some(Chunk::Op(action)) => WithdrawAction::Fixed(action),
        None => WithdrawAction::Fixed("Withdraw-1"),
    }
}

/// The kind of bank operation whose posted result is being observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationKind {
    Deposit,
    SlotFree,

    Withdraw,

    WithdrawX,

    Wear,

    CloseWear,
    CloseHeal,
    CloseFinal,
}

/// The facts captured before a hunt bank operation was emitted.
#[derive(Clone, Debug)]
pub struct Pending {
    /// The operation whose evidence is being checked.
    pub kind: OperationKind,
    /// The item name for a wear operation.
    pub name: String,
    pub fail_trip: bool,
    pub before_hp: i32,
    /// The item's object id.
    pub id: i32,
    /// Its slotted inventory count before the operation.
    pub before_inv: i32,
    /// Its bank count before the operation.
    pub before_bank: i32,
    /// Its bank-side count before the operation.
    pub before_side: i32,
    /// The bank operation result sequence before the operation.
    pub sequence: u64,
    /// The Withdraw-X result sequence before the operation.
    pub x_sequence: u64,
    /// The bank session generation before the operation.
    pub generation: u64,
}

/// Posted bank facts used to decide whether an operation has settled.
#[derive(Clone, Copy, Debug)]
pub struct OperationObservation<'a, R> {
    /// Whether the bank is open in the observed snapshot.
    pub bank_open: bool,
    /// The observed bank session generation.
    pub generation: u64,
    /// The observed regular operation result sequence.
    pub sequence: u64,
    /// Whether the latest regular operation succeeded.
    pub result: bool,
    /// The observed Withdraw-X result sequence.
    pub x_sequence: u64,
    /// Whether the latest Withdraw-X operation succeeded.
    pub x_result: bool,
    /// Inventory rows.
    pub inventory: &'a [R],
    /// Equipment rows.
    pub equipment: &'a [R],
    /// Bank rows.
    pub bank: &'a [R],
    /// Bank-side rows.
    pub bank_side: &'a [R],
}

/// The state of a posted operation in the current snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationState {
    Stale,

    Pending,

    Proved,
}
/// Decide whether one hunt bank operation is stale, pending, or proved.
pub fn operation_state<R: BankRow>(
    baseline: &Pending,
    observed: &OperationObservation<'_, R>,
) -> OperationState {
    if matches!(
        baseline.kind,
        OperationKind::Deposit
            | OperationKind::SlotFree
            | OperationKind::Withdraw
            | OperationKind::WithdrawX
    ) && observed.bank_open
        && observed.generation != baseline.generation
    {
        return OperationState::Stale;
    }

    let proved = match baseline.kind {
        OperationKind::CloseWear | OperationKind::CloseHeal | OperationKind::CloseFinal => {
            !observed.bank_open
        }
        OperationKind::Wear => equipped_has_name(observed.equipment, &baseline.name),
        OperationKind::Deposit | OperationKind::SlotFree => {
            observed.generation == baseline.generation
                && observed.result
                && observed.sequence > baseline.sequence
                && positive_count_id(observed.bank_side, baseline.id) < baseline.before_side
        }
        OperationKind::Withdraw => {
            let landed = slotted_count_id(observed.inventory, baseline.id) > baseline.before_inv
                || positive_count_id(observed.bank, baseline.id) < baseline.before_bank
                || observed
                    .bank_side
                    .iter()
                    .any(|row| row.id() == baseline.id && row.count() > 0)
                || slotted_has_id(observed.inventory, baseline.id);
            observed.generation == baseline.generation
                && observed.result
                && observed.sequence > baseline.sequence
                && landed
        }
        OperationKind::WithdrawX => {
            let landed = slotted_count_id(observed.inventory, baseline.id) > baseline.before_inv
                || positive_count_id(observed.bank, baseline.id) < baseline.before_bank;
            observed.generation == baseline.generation
                && observed.x_result
                && observed.x_sequence > baseline.x_sequence
                && landed
        }
    };
    if proved {
        OperationState::Proved
    } else {
        OperationState::Pending
    }
}
