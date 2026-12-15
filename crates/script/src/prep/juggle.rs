//! Inventory juggling and `must_keep` item protection (`juggle`).
//!
//! Protects non-recoverable or step-critical quest items (e.g. Death Plateau's
//! `IOU`, quest keys) from accidental deposit, deposits safe surplus items when
//! free slots are needed, and remembers stashed items against the live bank
//! snapshot so later steps can cleanly re-withdraw them.

use crate::acquire::unbankable_index;
use api::game_data::SelectedGameData;
use api::snapshot::ItemView;
use api::stock::Stock;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
#[path = "juggle_tests.rs"]
mod tests;

/// Backpack capacity in rev 274/289/377.
pub const PACK_CAPACITY: usize = 28;

/// Policy describing what the current quest step needs in the backpack and
/// what must never be deposited.
#[derive(Debug, Clone, Default)]
pub struct JugglePolicy {
    /// Item IDs that must NEVER be deposited or dropped (e.g. Death Plateau IOU).
    pub must_keep: BTreeSet<i32>,
    /// Items required in the backpack right now (`obj_id -> min_qty`).
    pub needed_now: BTreeMap<i32, i32>,
    /// Free backpack slots required *after* any needed withdrawals land.
    pub min_free_slots: usize,
}

impl JugglePolicy {
    pub fn with_must_keep(mut self, id: i32) -> Self {
        self.must_keep.insert(id);
        self
    }

    pub fn with_need(mut self, id: i32, qty: i32) -> Self {
        let entry = self.needed_now.entry(id).or_insert(0);
        *entry = (*entry).max(qty.max(1));
        self
    }

    pub fn with_min_free(mut self, slots: usize) -> Self {
        self.min_free_slots = slots.min(PACK_CAPACITY);
        self
    }
}

/// Per-quest/per-run ledger of items intentionally stashed in the bank while
/// making room for an intermediate step, reconciled with live bank snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JuggleLedger {
    stashed: BTreeMap<i32, i32>,
}

impl JuggleLedger {
    /// Record that we deposited `qty` of `obj_id` to free pack space.
    pub fn note_stashed(&mut self, obj_id: i32, qty: i32) {
        if qty > 0 {
            let entry = self.stashed.entry(obj_id).or_insert(0);
            *entry = (*entry).saturating_add(qty);
        }
    }

    /// Record that we withdrew `qty` of `obj_id` back from the bank.
    pub fn note_reclaimed(&mut self, obj_id: i32, qty: i32) {
        if let Some(held) = self.stashed.get_mut(&obj_id) {
            *held = held.saturating_sub(qty.max(0));
            if *held == 0 {
                self.stashed.remove(&obj_id);
            }
        }
    }

    /// Reconcile ledger counts against a real known bank snapshot so we never
    /// think a vanished item is still stashed.
    pub fn reconcile(&mut self, stock: &Stock<'_>) {
        let Some(bank) = stock.bank.filter(|b| b.known()) else {
            return;
        };
        self.stashed.retain(|&id, qty| {
            let banked = bank.count(id).unwrap_or(0);
            *qty = (*qty).min(banked);
            *qty > 0
        });
    }

    pub fn stashed_qty(&self, obj_id: i32) -> i32 {
        self.stashed.get(&obj_id).copied().unwrap_or(0)
    }

    pub fn all_stashed(&self) -> &BTreeMap<i32, i32> {
        &self.stashed
    }
}

/// Resulting inventory juggle plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JugglePlan {
    /// Pack already holds every `needed_now` item and meets `min_free_slots`.
    Ready,
    /// Visit a bank: deposit `deposit` first (in order), then withdraw `withdraw`.
    BankTransfer {
        deposit: Vec<(i32, i32)>,
        withdraw: Vec<(i32, i32)>,
    },
    /// Cannot satisfy the policy with the current pack + bank contents.
    Blocked { reason: String },
}

fn slots_needed_for_item(
    data: &SelectedGameData,
    obj_id: i32,
    qty: i32,
    already_held: i32,
) -> usize {
    if qty <= 0 {
        return 0;
    }
    let stackable = data
        .item_by_id(obj_id)
        .is_some_and(|item| item.stackable || item.certificate_template != -1);
    if stackable {
        usize::from(already_held == 0)
    } else {
        qty as usize
    }
}

fn plan_needed_withdrawals(
    policy: &JugglePolicy,
    stock: &Stock<'_>,
    data: &SelectedGameData,
) -> Result<(Vec<(i32, i32)>, usize), String> {
    let mut withdraw = Vec::new();
    let mut extra_slots = 0_usize;
    for (&id, &want) in &policy.needed_now {
        let held = stock.held(id).unwrap_or(0);
        if held >= want {
            continue;
        }
        let deficit = want - held;
        let Some(banked) = stock.banked(id) else {
            return Err(format!("bank unknown; need {deficit}x item {id}"));
        };
        if banked < deficit {
            return Err(format!(
                "short {}x item {id} (held {held}, banked {banked})",
                deficit - banked
            ));
        }
        extra_slots += slots_needed_for_item(data, id, deficit, held);
        withdraw.push((id, deficit));
    }
    Ok((withdraw, extra_slots))
}

fn plan_surplus_deposits(
    policy: &JugglePolicy,
    pack: &[ItemView],
    stock: &Stock<'_>,
    data: &SelectedGameData,
    slots_to_free: usize,
) -> Result<Vec<(i32, i32)>, String> {
    let mut deposited: BTreeMap<i32, i32> = BTreeMap::new();
    let mut freed = 0_usize;
    for row in pack.iter().filter(|r| r.count > 0) {
        if freed >= slots_to_free {
            break;
        }
        let id = row.def.id;
        if policy.must_keep.contains(&id) || unbankable_index(data, row).is_some() {
            continue;
        }
        let needed = policy.needed_now.get(&id).copied().unwrap_or(0);
        let held = stock.held(id).unwrap_or(0);
        let planned = deposited.get(&id).copied().unwrap_or(0);
        let surplus = held.saturating_sub(needed).saturating_sub(planned);
        if surplus >= row.count {
            *deposited.entry(id).or_insert(0) += row.count;
            freed += 1;
        }
    }
    if freed < slots_to_free {
        return Err(format!(
            "need {slots_to_free} free slot(s) but only {freed} non-protected slot(s) can be banked"
        ));
    }
    Ok(deposited.into_iter().collect())
}

/// Compute a safe bank deposit/withdraw plan that satisfies `policy` without
/// ever depositing `must_keep`, `needed_now`, or unbankable items.
pub fn plan_juggle(
    policy: &JugglePolicy,
    stock: &Stock<'_>,
    data: &SelectedGameData,
) -> JugglePlan {
    let Some(pack) = stock.pack else {
        return JugglePlan::Blocked {
            reason: "inventory snapshot unavailable".to_owned(),
        };
    };
    let capacity = stock.capacity.unwrap_or(PACK_CAPACITY as i32).max(0) as usize;
    let occupied = pack.iter().filter(|r| r.count > 0).count();
    let free_now = capacity.saturating_sub(occupied);

    let (withdraw, extra_slots) = match plan_needed_withdrawals(policy, stock, data) {
        Ok(res) => res,
        Err(reason) => return JugglePlan::Blocked { reason },
    };
    let slots_to_free = (extra_slots + policy.min_free_slots).saturating_sub(free_now);
    if slots_to_free == 0 && withdraw.is_empty() {
        return JugglePlan::Ready;
    }
    let deposit = if slots_to_free > 0 {
        match plan_surplus_deposits(policy, pack, stock, data, slots_to_free) {
            Ok(rows) => rows,
            Err(reason) => return JugglePlan::Blocked { reason },
        }
    } else {
        Vec::new()
    };
    JugglePlan::BankTransfer { deposit, withdraw }
}
