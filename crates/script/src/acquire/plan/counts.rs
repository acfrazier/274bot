//! Pack, worn and bank counts behind every acquisition decision.

use super::*;
use api::stock::Stock;

pub(crate) const COINS_ITEM_ID: i32 = 995;

pub trait Counts {
    fn held(&self, id: i32) -> Option<i32>;
    fn worn(&self, id: i32) -> Option<i32>;
    fn banked(&self, id: i32) -> Option<i32>;
    fn banked_origin(&self) -> Origin;
    fn bank_seen(&self) -> Option<BankSeen>;
    fn free_slots(&self) -> Option<i32>;
}

impl Counts for Stock<'_> {
    fn held(&self, id: i32) -> Option<i32> {
        Stock::held(self, id)
    }
    fn worn(&self, id: i32) -> Option<i32> {
        Stock::worn(self, id)
    }
    fn banked(&self, id: i32) -> Option<i32> {
        Stock::banked(self, id)
    }
    fn banked_origin(&self) -> Origin {
        Stock::banked_origin(self)
    }
    fn bank_seen(&self) -> Option<BankSeen> {
        let bank = self.bank?;
        Some(BankSeen {
            origin: bank.origin(),
            observed_at_unix: bank.observed_at()?.unix_secs,
            rows: u16::try_from(bank.rows().len()).unwrap_or(u16::MAX),
            count: 0,
        })
    }
    fn free_slots(&self) -> Option<i32> {
        Stock::free_slots(self)
    }
}

pub(super) fn held(counts: &dyn Counts, need: &Need, id: i32) -> i32 {
    if need.sources.contains(SourceSet::PACK) {
        counts.held(id).unwrap_or(0).max(0)
    } else {
        0
    }
}

pub(crate) fn worn(counts: &dyn Counts, need: &Need, id: i32) -> i32 {
    if need.presence != Presence::Held && need.sources.contains(SourceSet::WORN) {
        counts.worn(id).unwrap_or(0).max(0)
    } else {
        0
    }
}

pub(crate) fn present(counts: &dyn Counts, need: &Need, id: i32) -> i32 {
    held(counts, need, id).saturating_add(worn(counts, need, id))
}

pub(crate) fn looked(counts: &dyn Counts, need: &Need, id: i32) -> Looked {
    Looked {
        pack: held(counts, need, id),
        worn: worn(counts, need, id),
        bank: need
            .sources
            .contains(SourceSet::BANK)
            .then(|| counts.bank_seen())
            .flatten()
            .map(|mut bank| {
                bank.count = counts.banked(id).unwrap_or(0);
                bank
            }),
        ..Looked::default()
    }
}

pub(crate) fn purchase_coins(counts: &dyn Counts, policy: CoinPolicy) -> (i32, i32, bool) {
    let held = counts.held(COINS_ITEM_ID).unwrap_or(0).max(0);
    let CoinPolicy::ForPurchase { sources } = policy else {
        return (held, 0, false);
    };
    if !sources.contains(SourceSet::BANK) {
        return (held, 0, false);
    }
    match counts.banked_origin() {
        Origin::Session | Origin::Hint => match counts.banked(COINS_ITEM_ID) {
            Some(banked) => (held, banked.max(0), false),
            None => (held, 0, true),
        },
        Origin::Unknown => (held, 0, true),
    }
}
