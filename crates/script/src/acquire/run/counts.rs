//! The live counts of an acquisition run: the held, worn and banked stock the
//! planner reads from the posted scene.

use super::*;

pub(super) struct LiveCounts<'a> {
    pub(super) stock: Stock<'a>,
    pub(super) rows: &'a [ItemView],
}

/// The wall clock as whole Unix seconds; zero before the epoch.
fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

impl Counts for LiveCounts<'_> {
    fn held(&self, id: i32) -> Option<i32> {
        self.stock.held(id)
    }
    fn worn(&self, id: i32) -> Option<i32> {
        self.stock.worn(id)
    }
    fn banked(&self, id: i32) -> Option<i32> {
        Some(
            self.rows
                .iter()
                .filter(|row| row.def.id == id)
                .fold(0_i32, |count, row| count.saturating_add(row.count.max(0))),
        )
    }
    fn banked_origin(&self) -> Origin {
        Origin::Session
    }
    fn bank_seen(&self) -> Option<BankSeen> {
        let observed_at_unix = self
            .stock
            .bank
            .and_then(|bank| bank.observed_at())
            .map_or_else(now_unix_secs, |at| at.unix_secs);
        Some(BankSeen {
            origin: Origin::Session,
            observed_at_unix,
            rows: u16::try_from(self.rows.iter().filter(|row| row.count > 0).count())
                .unwrap_or(u16::MAX),
            count: 0,
        })
    }
    fn free_slots(&self) -> Option<i32> {
        self.stock.free_slots()
    }
}
