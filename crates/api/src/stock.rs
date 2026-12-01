//! The planning kernel over a frame's item pages (design-bank-snapshot §2).
//!
//! One exact-id count, one slot policy, one tri-state. Every page is a
//! borrow and `None` until the host has posted it; the bank is `None` until
//! the account's memory is known. A note is another obj id (§2.2), so every
//! count here is noted-exact by construction and there is no by-name count:
//! a by-name caller resolves ids first and picks the form with [`Stock::forms`].
//!
//! `script::bank::ops` stays the transfer kernel over borrowed `BankRow`s
//! (compat rows included); this is the read side every planner shares.

use crate::bank_memory::{BankMemory, Origin};
use crate::obj_names::ObjNames;
use crate::selected::Truth;
use crate::snapshot::{GameSnapshot, ItemView};

/// A frame's item facts, all borrowed. Each page is `None` until posted.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stock<'a> {
    /// The posted pack (`SnapshotView::inventory`).
    pub pack: Option<&'a [ItemView]>,
    /// The pack's slot count once posted (`SnapshotView::inventory_capacity`).
    pub capacity: Option<i32>,
    /// The posted worn table (`SnapshotView::equipment`).
    pub worn: Option<&'a [ItemView]>,
    /// The account's bank memory (`SnapshotView::bank_memory`).
    pub bank: Option<&'a BankMemory>,
}

/// One id's withdraw toward a held target: `take` more from the bank
/// reaches `target` held; `0` when the pack already holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WithdrawPlan {
    pub target: i32,
    pub take: i32,
}

/// Why one id has no withdraw plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortage {
    /// The pack is unposted or the bank was never observed.
    Unknown,
    /// The known bank cannot cover the gap. `origin` says how final that is
    /// (design-bank-snapshot §2.4): `Hint` is advisory, `Session` is final.
    Short {
        held: i32,
        banked: i32,
        origin: Origin,
    },
}

/// The obj ids one item can take: the bank stores `unnoted`, a note
/// withdrawal lands as `noted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemForms {
    pub unnoted: i32,
    pub noted: Option<i32>,
}

/// Sum of `id` over posted rows, exact id. Posted rows are never empty;
/// a synthetic non-positive count contributes nothing.
fn count_id(rows: &[ItemView], id: i32) -> i32 {
    rows.iter()
        .filter(|row| row.def.id == id)
        .fold(0_i32, |total, row| total.saturating_add(row.count.max(0)))
}

/// Rows that take a slot: every row with a positive count.
fn occupied_rows(rows: &[ItemView]) -> i32 {
    i32::try_from(rows.iter().filter(|row| row.count > 0).count()).unwrap_or(i32::MAX)
}

fn truth(count: Option<i32>, qty: i32) -> Truth {
    match count {
        Some(count) if count >= qty => Truth::True,
        Some(_) => Truth::False,
        None => Truth::Unknown,
    }
}

impl<'a> Stock<'a> {
    /// The pack and worn pages of `snapshot` as posted, with no bank. This
    /// applies the page gates (`inventory_size > 0`, worn table posted) and
    /// nothing else; `SnapshotView::stock` adds the in-game gate and the
    /// bank memory.
    pub fn pages(snapshot: &'a GameSnapshot) -> Self {
        let capacity = snapshot.inventory_size();
        let posted = capacity > 0;
        Self {
            pack: posted.then(|| snapshot.inventory()),
            capacity: posted.then_some(capacity),
            worn: snapshot.equipment_posted().then(|| snapshot.equipment()),
            bank: None,
        }
    }

    // ---- counts: `None` is an unposted page / an unknown bank -------------

    /// Pack sum of the exact id.
    pub fn held(&self, id: i32) -> Option<i32> {
        self.pack.map(|rows| count_id(rows, id))
    }

    /// Worn sum of the exact id.
    pub fn worn(&self, id: i32) -> Option<i32> {
        self.worn.map(|rows| count_id(rows, id))
    }

    /// Held plus worn.
    pub fn carried(&self, id: i32) -> Option<i32> {
        Some(self.held(id)?.saturating_add(self.worn(id)?))
    }

    /// The bank memory's count: `None` while the bank is unknown, `Some(0)`
    /// for an id a known bank does not hold.
    pub fn banked(&self, id: i32) -> Option<i32> {
        self.bank?.count(id)
    }

    pub fn banked_origin(&self) -> Origin {
        self.bank.map_or(Origin::Unknown, BankMemory::origin)
    }

    /// Carried plus banked; `None` if any side is.
    pub fn total(&self, id: i32) -> Option<i32> {
        Some(self.carried(id)?.saturating_add(self.banked(id)?))
    }

    // ---- predicates: tri-state, never a guess -----------------------------

    /// Carried at least `qty`: kit, tools and quest items count worn.
    pub fn has(&self, id: i32, qty: i32) -> Truth {
        truth(self.carried(id), qty)
    }

    /// Held at least `qty`: consumables and hand-overs come from the pack.
    pub fn holds(&self, id: i32, qty: i32) -> Truth {
        truth(self.held(id), qty)
    }

    /// Any of `ids` worn.
    pub fn wears_any(&self, ids: &[i32]) -> Truth {
        match self.worn {
            Some(rows)
                if rows
                    .iter()
                    .any(|row| row.count > 0 && ids.contains(&row.def.id)) =>
            {
                Truth::True
            }
            Some(_) => Truth::False,
            None => Truth::Unknown,
        }
    }

    /// The known bank holds at least `qty`.
    pub fn bank_has(&self, id: i32, qty: i32) -> Truth {
        truth(self.banked(id), qty)
    }

    // ---- held-target planning --------------------------------------------

    /// What the pack is short of a final held count of `target`.
    pub fn shortfall(&self, id: i32, target: i32) -> Option<i32> {
        self.held(id).map(|held| target.saturating_sub(held).max(0))
    }

    /// The withdraw that reaches `target` held, or why there is none. A
    /// `Short` carries the bank's origin so the caller applies
    /// design-bank-snapshot §2.4 without a second lookup.
    pub fn plan_withdraw(&self, id: i32, target: i32) -> Result<WithdrawPlan, Shortage> {
        let (Some(held), Some(banked)) = (self.held(id), self.banked(id)) else {
            return Err(Shortage::Unknown);
        };
        let short = target.saturating_sub(held).max(0);
        let take = short.min(banked.max(0));
        if take < short {
            return Err(Shortage::Short {
                held,
                banked,
                origin: self.banked_origin(),
            });
        }
        Ok(WithdrawPlan { target, take })
    }

    // ---- slots: the one policy -------------------------------------------

    /// Taken pack slots: rows with a positive count.
    pub fn occupied(&self) -> Option<i32> {
        self.pack.map(occupied_rows)
    }

    pub fn free_slots(&self) -> Option<i32> {
        Some(self.capacity?.saturating_sub(self.occupied()?).max(0))
    }

    /// `None` while the capacity is unposted: an unknown capacity is neither
    /// full nor not full (the `ops::pack_full` guard).
    pub fn pack_full(&self) -> Option<bool> {
        Some(self.occupied()? >= self.capacity?)
    }

    /// Slots `count` of one item takes: one for any positive stackable
    /// count, one per item otherwise.
    pub fn slots_for(count: i32, stackable: bool) -> i32 {
        let count = count.max(0);
        if stackable {
            i32::from(count > 0)
        } else {
            count
        }
    }

    /// Slots a withdraw from `held` toward `target` adds to the pack, with
    /// the bank able to give at most `banked`.
    pub fn incoming_slots(held: i32, target: i32, stackable: bool, banked: i32) -> i32 {
        let take = target.saturating_sub(held).min(banked.max(0));
        Self::slots_for(held.saturating_add(take), stackable)
            .saturating_sub(Self::slots_for(held, stackable))
    }

    // ---- forms --------------------------------------------------------------

    /// Both obj ids of the item `id` names, whichever form `id` is. An id
    /// the table does not know is its own unnoted form with no note.
    pub fn forms(names: &ObjNames, id: i32) -> ItemForms {
        match names.item(id) {
            Some(def) if def.noted => ItemForms {
                unnoted: def.certificate_link,
                noted: Some(id),
            },
            Some(def) => ItemForms {
                unnoted: id,
                noted: (def.certificate_link >= 0).then_some(def.certificate_link),
            },
            None => ItemForms {
                unnoted: id,
                noted: None,
            },
        }
    }
}
