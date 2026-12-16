//! Snapshot-level survival guards for native handlers.

use api::snapshot::{ItemView, SnapshotView, StatView};

use crate::bank::ops::item_offers;

/// Effective Hitpoints from the stat table, or `None` when the row is absent.
/// Callers map the unknown case to their own policy.
pub fn hitpoints(snapshot: &SnapshotView<'_>) -> Option<i32> {
    snapshot
        .stats()
        .map(|rows| rows.value)
        .and_then(|rows| stat_value(rows, 3))
        .map(|row| row.effective)
}

/// The first held item that offers `Eat`, matching `eatSelectedFood`'s
/// slot-exact scan (`offered_bite`).
pub fn edible_item<'a>(snapshot: &SnapshotView<'a>) -> Option<&'a ItemView> {
    snapshot
        .inventory()?
        .value
        .iter()
        .find(|row| row.count > 0 && item_offers(*row, "Eat"))
}

fn stat_value(rows: &[StatView], index: i32) -> Option<&StatView> {
    rows.iter().find(|row| row.index == index)
}
