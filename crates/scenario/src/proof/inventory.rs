//! Inventory checks for [`Proof`] predicates.

use api::obj_names::ObjNames;
use api::snapshot::GameSnapshot;

use super::checks::baseline_delta_row;
use super::{DeltaBaseline, DeltaBaselineKind, Proof};

impl Proof {
    /// Inventory-family checks. `names` resolves `Item` predicates; the
    /// delta baselines back `ProductDelta` and `InputConsumed`.
    pub(super) fn check_inventory(
        &self,
        snap: &GameSnapshot,
        names: Option<&ObjNames>,
        delta_baselines: Option<&[DeltaBaseline]>,
    ) -> bool {
        match self {
            Proof::Item { name, count } => {
                // Sum every inv stack whose def name matches. `by_name`
                // returns the *lowest* id (a stub "Coins" at id 0/1), so
                // a 5000-stack of obj 995 would fail closed.
                inv_name_total(snap, names, name).is_some_and(|got| got >= *count)
            }
            Proof::ItemAtMost { name, count } => {
                // Same name resolution as `Item`: fail closed without an
                // obj table, never a fake 0 (a run with no table could
                // otherwise "consume" everything).
                inv_name_total(snap, names, name).is_some_and(|got| got <= *count)
            }
            Proof::ItemId { id, count } => inv_id_count(snap, *id) >= *count,
            Proof::ItemIdAtMost { id, count } => inv_id_count(snap, *id) <= *count,
            Proof::ProductDelta { id, count } => {
                let Some(baseline) =
                    baseline_delta_row(delta_baselines, DeltaBaselineKind::InventoryItem, *id)
                else {
                    return false;
                };
                snap.ingame()
                    && snap.scene_state() == 2
                    && snap.inventory_ready()
                    && inv_id_count(snap, *id).saturating_sub(baseline.value) >= *count
            }
            Proof::InputConsumed { id, count } => {
                let Some(baseline) =
                    baseline_delta_row(delta_baselines, DeltaBaselineKind::InventoryItem, *id)
                else {
                    return false;
                };
                snap.ingame()
                    && snap.scene_state() == 2
                    && snap.inventory_ready()
                    && baseline.value.saturating_sub(inv_id_count(snap, *id)) >= *count
            }
            Proof::ItemIdAny { ids, count } => {
                ids.iter().map(|id| inv_id_count(snap, *id)).sum::<i32>() >= *count
            }
            Proof::ItemIdInFullPack { id, count } => {
                let capacity = snap.inventory_size();
                capacity > 0
                    && snap.inv().len() >= capacity as usize
                    && inv_id_count(snap, *id) >= *count
            }
            Proof::ClueReplaced { seeded } => clue_replaced(snap, names, *seeded),
            _ => false,
        }
    }
}

/// Sum of inv stacks whose def name resolves to `name` (`None` without an
/// obj table).
fn inv_name_total(snap: &GameSnapshot, names: Option<&ObjNames>, name: &str) -> Option<i32> {
    let names = names?;
    Some(
        snap.inv()
            .iter()
            .filter(|(id, _)| names.name(*id) == Some(name))
            .map(|(_, n)| *n)
            .sum(),
    )
}

/// Total inv count across stacks with obj id `id`.
pub(super) fn inv_id_count(snap: &GameSnapshot, id: i32) -> i32 {
    snap.inv()
        .iter()
        .filter(|(item_id, _)| *item_id == id)
        .map(|(_, count)| *count)
        .sum()
}

/// Whether the seeded clue was replaced by another clue scroll or casket
/// while in-game.
fn clue_replaced(snap: &GameSnapshot, names: Option<&ObjNames>, seeded: i32) -> bool {
    if !snap.ingame() || snap.scene_state() != 2 {
        return false;
    }
    let Some(names) = names else {
        return false;
    };
    if inv_id_count(snap, seeded) > 0 {
        return false;
    }
    snap.inv().iter().any(|(id, count)| {
        *count > 0
            && *id != seeded
            && matches!(names.name(*id), Some("Clue scroll") | Some("Casket"))
    })
}
