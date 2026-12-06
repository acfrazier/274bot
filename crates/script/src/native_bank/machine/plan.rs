//! Validates a bank request's exact plan, and snapshots the pack counts a
//! transfer must leave protected.

use crate::bank::ops::{self, BankRow, KeepRule, MAX_DEPOSITS, MAX_MEMO};
use crate::native::{ActionContext, ActionError};
use crate::native_bank::request::{BankAction, BankCount, Withdrawal};
use std::sync::Arc;

const CAPACITY_PACK_SLOTS: usize = 28;

/// The protected pack counts a transfer checks against: the keep set's counts
/// for a product sweep, or the capacity plan's bounded inline row snapshot.
pub(super) enum ProtectedCounts {
    Products(Vec<BankCount>),
    // Zero-count entries are empty. The complete keep set stays in the request.
    Capacity([BankCount; CAPACITY_PACK_SLOTS]),
}

// Measured at 232 B; the 64 B headroom retains the bounded inline 28-row
// protected-count snapshot without per-check allocation.
const _: () = assert!(std::mem::size_of::<ProtectedCounts>() <= 296);

fn unavailable(message: &'static str) -> ActionError {
    ActionError::Unavailable(Arc::from(message))
}

/// Checks the request's plan and snapshots the counts it protects. Rejects
/// a plan the bank cannot execute exactly before any click is sent.
pub(super) fn protected_counts(
    action: &BankAction,
    cx: &ActionContext<'_>,
) -> Result<ProtectedCounts, ActionError> {
    match action {
        BankAction::DepositProducts { products, keep } => product_counts(products, keep, cx),
        BankAction::DepositCapacity {
            keep,
            extra_keep,
            slots,
        } => capacity_counts(keep, *extra_keep, *slots, cx),
        BankAction::WithdrawTo { withdrawals } => {
            withdrawal_plan(withdrawals)?;
            Ok(ProtectedCounts::Products(Vec::new()))
        }
        BankAction::DepositAll { keep } if keep.len() > MAX_MEMO => {
            Err(unavailable("bank keep set exceeds 64 items"))
        }
        _ => Ok(ProtectedCounts::Products(Vec::new())),
    }
}

fn product_counts(
    products: &[i32],
    keep: &[KeepRule],
    cx: &ActionContext<'_>,
) -> Result<ProtectedCounts, ActionError> {
    if products.len() + keep.len() > MAX_MEMO {
        return Err(unavailable("bank product/keep set exceeds 64 items"));
    }
    let snapshot = cx.snapshot();
    let inventory = snapshot
        .inventory()
        .ok_or_else(|| unavailable("inventory unavailable"))?;
    let mut before: Vec<BankCount> = Vec::with_capacity(keep.len());
    for id in keep.iter().map(|rule| rule.id()) {
        if before.iter().any(|row| row.id == id) {
            continue;
        }
        before.push(BankCount {
            id,
            count: ops::count_id(inventory.value, id),
        });
    }
    Ok(ProtectedCounts::Products(before))
}

fn capacity_counts(
    keep: &[i32],
    extra_keep: Option<i32>,
    slots: u8,
    cx: &ActionContext<'_>,
) -> Result<ProtectedCounts, ActionError> {
    if slots == 0 || slots > MAX_DEPOSITS {
        return Err(unavailable("invalid exact bank capacity deposit plan"));
    }
    let snapshot = cx.snapshot();
    let inventory = snapshot
        .inventory()
        .ok_or_else(|| unavailable("inventory unavailable"))?;
    if inventory.value.len() > CAPACITY_PACK_SLOTS {
        return Err(unavailable(
            "inventory exceeds bank capacity snapshot bound",
        ));
    }
    let mut before = [BankCount { id: 0, count: 0 }; CAPACITY_PACK_SLOTS];
    let mut used = 0;
    for row in inventory.value {
        let id = row.def.id;
        if row.count <= 0
            || !(keep.contains(&id) || extra_keep == Some(id))
            || before[..used].iter().any(|prior| prior.id == id)
        {
            continue;
        }
        before[used] = BankCount {
            id,
            count: ops::count_id(inventory.value, id),
        };
        used += 1;
    }
    Ok(ProtectedCounts::Capacity(before))
}

/// The exact withdrawal plan: non-negative targets with names, no repeats.
fn withdrawal_plan(withdrawals: &[Withdrawal]) -> Result<(), ActionError> {
    if withdrawals.len() > MAX_MEMO
        || withdrawals
            .iter()
            .any(|row| row.target < 0 || row.name.is_empty())
    {
        return Err(unavailable("invalid exact bank withdrawal plan"));
    }
    if has_duplicate_id(withdrawals) {
        return Err(unavailable("duplicate item in exact bank withdrawal plan"));
    }
    Ok(())
}

fn has_duplicate_id(withdrawals: &[Withdrawal]) -> bool {
    withdrawals
        .iter()
        .enumerate()
        .any(|(index, row)| has_prior_id(&withdrawals[..index], row.id))
}

fn has_prior_id(prior: &[Withdrawal], id: i32) -> bool {
    prior.iter().any(|row| row.id == id)
}

impl ProtectedCounts {
    /// Whether the protected rows still hold their counts in `inventory`;
    /// `None` before the pack posts.
    pub(super) fn unchanged<R: BankRow>(
        &self,
        action: &BankAction,
        inventory: Option<&[R]>,
    ) -> Option<bool> {
        let inventory = inventory?;
        Some(match self {
            Self::Products(before) => products_unchanged(before, action, inventory),
            Self::Capacity(before) => capacity_unchanged(before, action, inventory),
        })
    }
}

fn products_unchanged<R: BankRow>(
    before: &[BankCount],
    action: &BankAction,
    inventory: &[R],
) -> bool {
    let keep: &[KeepRule] = match action {
        BankAction::DepositProducts { keep, .. } => keep.as_ref(),
        _ => &[],
    };
    before
        .iter()
        .all(|row| products_row_holds(row, keep, inventory))
}

/// A product row holds when its count is unchanged, or at least its keep
/// rule's minimum when the rule carries one.
fn products_row_holds<R: BankRow>(before: &BankCount, keep: &[KeepRule], inventory: &[R]) -> bool {
    let current = ops::count_id(inventory, before.id);
    let minimum = keep
        .iter()
        .filter(|rule| rule.id() == before.id)
        .find_map(|rule| rule.minimum_count());
    minimum.map_or(current == before.count, |minimum| current >= minimum)
}

fn capacity_unchanged<R: BankRow>(
    before: &[BankCount; CAPACITY_PACK_SLOTS],
    action: &BankAction,
    inventory: &[R],
) -> bool {
    let BankAction::DepositCapacity {
        keep, extra_keep, ..
    } = action
    else {
        unreachable!("capacity counts belong to a capacity request");
    };
    before
        .iter()
        .filter(|row| row.count > 0)
        .all(|row| ops::count_id(inventory, row.id) == row.count)
        && inventory
            .iter()
            .filter(|row| {
                row.count() > 0 && (keep.contains(&row.id()) || *extra_keep == Some(row.id()))
            })
            .all(|row| was_protected(before, row.id()))
}

fn was_protected(before: &[BankCount], id: i32) -> bool {
    before.iter().any(|prior| prior.count > 0 && prior.id == id)
}
