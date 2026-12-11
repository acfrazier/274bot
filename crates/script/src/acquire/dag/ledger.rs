//! Virtual stock shared by every branch of one search, so two branches that
//! want the same coal, coin or hammer never count it twice.

use super::model::Supply;

/// Item id of coins.
pub(super) const COINS: i32 = crate::acquire::plan::COINS_ITEM_ID;

#[derive(Debug, Clone, Copy)]
struct Row {
    id: i32,
    pack: i32,
    bank: i32,
    /// Bank units already claimed, so they become a withdrawal.
    withdrawn: i32,
}

/// What one take claimed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Taken {
    pub pack: i32,
    pub bank: i32,
}

impl Taken {
    pub(super) fn total(self) -> i32 {
        self.pack.saturating_add(self.bank)
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Ledger {
    rows: Vec<Row>,
    /// Tools in the pack.
    tools: Vec<i32>,
    /// Tools worn.
    worn: Vec<i32>,
}

/// The starting `(pack, bank)` counts of an item.
pub(super) type Seed<'a> = &'a dyn Fn(i32) -> (i32, i32);

impl Ledger {
    fn row(&mut self, id: i32, seed: Seed<'_>) -> &mut Row {
        if let Some(index) = self.rows.iter().position(|row| row.id == id) {
            return &mut self.rows[index];
        }
        let (pack, bank) = seed(id);
        self.rows.push(Row {
            id,
            pack: pack.max(0),
            bank: bank.max(0),
            withdrawn: 0,
        });
        let last = self.rows.len() - 1;
        &mut self.rows[last]
    }

    /// Claim up to `want` units: the pack first, then the bank.
    pub(super) fn take(&mut self, id: i32, want: i32, seed: Seed<'_>) -> Taken {
        let row = self.row(id, seed);
        let pack = want.clamp(0, row.pack);
        let bank = (want - pack).clamp(0, row.bank);
        row.pack -= pack;
        row.bank -= bank;
        row.withdrawn += bank;
        Taken { pack, bank }
    }

    /// Put produced or returned units into the pack.
    pub(super) fn add(&mut self, id: i32, count: i32, seed: Seed<'_>) {
        let row = self.row(id, seed);
        row.pack = row.pack.saturating_add(count);
    }

    /// Declare the units of `id` the request already counted in the pack.
    pub(super) fn exclude_pack(&mut self, id: i32, counted: i32, seed: Seed<'_>) {
        let row = self.row(id, seed);
        row.pack = (row.pack - counted).max(0);
    }

    /// What is left of the pack and the bank.
    pub(super) fn remaining(&mut self, id: i32, seed: Seed<'_>) -> (i32, i32) {
        let row = self.row(id, seed);
        (row.pack, row.bank)
    }

    /// Whether the tool is already in hand, in the pack or worn.
    pub(super) fn tool_ready(&self, id: i32) -> bool {
        self.tools.contains(&id) || self.worn.contains(&id)
    }

    /// The bank visit between two trips: whatever the pack still holds apart
    /// from coins goes into the bank, where the next trip claims it again.
    pub(super) fn bank_between_trips(&mut self) {
        for row in self.rows.iter_mut().filter(|row| row.id != COINS) {
            row.bank = row.bank.saturating_add(row.pack);
            row.pack = 0;
        }
    }

    /// A tool the pack carries from here on.
    pub(super) fn ready_tool(&mut self, id: i32) {
        if !self.tool_ready(id) {
            self.tools.push(id);
        }
    }

    /// A tool the player wields: it uses no pack slot.
    pub(super) fn ready_worn_tool(&mut self, id: i32) {
        if !self.tool_ready(id) {
            self.worn.push(id);
        }
    }

    /// Tools that occupy a pack slot on every later trip.
    pub(super) fn carried_tools(&self) -> impl Iterator<Item = i32> + '_ {
        self.tools.iter().copied()
    }

    /// Bank units claimed so far, `(id, units)` in claim order.
    pub(super) fn withdrawals(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.rows
            .iter()
            .filter(|row| row.withdrawn > 0)
            .map(|row| (row.id, row.withdrawn))
    }
}

/// The starting counts of `id` under the request's sources: the pack's own
/// units and the bank's. Worn equipment is not here: a worn item is neither an
/// ingredient nor something `opheldu` can use, so only [`worn_count`] reads it.
pub(super) fn seed_counts(
    counts: &dyn crate::acquire::plan::Counts,
    sources: crate::acquire::SourceSet,
    bank_ok: bool,
    id: i32,
) -> (i32, i32) {
    use crate::acquire::SourceSet;
    let pack = if sources.contains(SourceSet::PACK) {
        counts.held(id).unwrap_or(0)
    } else {
        0
    };
    let bank = if bank_ok {
        counts.banked(id).unwrap_or(0)
    } else {
        0
    };
    (pack.max(0), bank.max(0))
}

/// Units of `id` worn, when the request allows worn items.
pub(super) fn worn_count(
    counts: &dyn crate::acquire::plan::Counts,
    sources: crate::acquire::SourceSet,
    id: i32,
) -> i32 {
    if sources.contains(crate::acquire::SourceSet::WORN) {
        counts.worn(id).unwrap_or(0).max(0)
    } else {
        0
    }
}

/// Item name for a withdrawal row.
pub(super) fn label(supply: &dyn Supply, id: i32) -> std::sync::Arc<str> {
    if id == COINS {
        return std::sync::Arc::from("coins");
    }
    match supply.item(id) {
        Some(item) => std::sync::Arc::from(item.alias),
        None => std::sync::Arc::from(format!("item {id}")),
    }
}
