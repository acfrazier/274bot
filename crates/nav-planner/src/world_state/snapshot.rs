//! Snapshot extraction helpers for building a [`WorldState`] from a
//! [`GameSnapshot`].

use std::collections::{HashMap, HashSet};

use api::prereq_steps::proves;
use api::selected::{QuestGate, StageWindow};
use api::snapshot::GameSnapshot;

use super::map_storage_bound;
use super::WorldState;

/// Which observation families a snapshot has loaded.
#[derive(Clone, Copy)]
pub(super) struct ObservationReadiness {
    pub(super) inventory_ready: bool,
    pub(super) equipment_ready: bool,
}

/// Checked storage bound of the state's owned hash tables: aligned entry
/// buckets, one control byte per bucket, and the trailing control group.
pub(super) fn owned_table_storage_bound(state: &WorldState) -> Option<usize> {
    let mut bytes: usize = 0;
    for table_bytes in [
        map_storage_bound(
            state.inv.capacity(),
            std::mem::size_of::<(i32, i32)>(),
            std::mem::align_of::<(i32, i32)>(),
        ),
        map_storage_bound(
            state.worn.capacity(),
            std::mem::size_of::<i32>(),
            std::mem::align_of::<i32>(),
        ),
        map_storage_bound(
            state.stats.capacity(),
            std::mem::size_of::<(i32, i32)>(),
            std::mem::align_of::<(i32, i32)>(),
        ),
        map_storage_bound(
            state.varps.capacity(),
            std::mem::size_of::<(i32, i32)>(),
            std::mem::align_of::<(i32, i32)>(),
        ),
        map_storage_bound(
            state.quests.capacity(),
            std::mem::size_of::<String>(),
            std::mem::align_of::<String>(),
        ),
    ] {
        bytes = bytes.checked_add(table_bytes?)?;
    }
    Some(bytes)
}

/// Held-item stacks from the snapshot's inventory, saturating per id.
pub(super) fn snapshot_inventory(s: &GameSnapshot) -> HashMap<i32, i32> {
    let mut inv = HashMap::new();
    for &(id, n) in s.inv() {
        let held = inv.entry(id).or_insert(0i32);
        *held = held.saturating_add(n);
    }
    inv
}

/// Def ids of equipment rows with a positive count.
pub(super) fn worn_equipment_ids(s: &GameSnapshot) -> HashSet<i32> {
    s.equipment()
        .iter()
        .filter(|it| it.count > 0)
        .map(|it| it.def.id)
        .collect()
}

/// Base-stat combat level from the snapshot's base stats; `None` unless all
/// seven families are present and positive.
pub(super) fn base_combat_level(s: &GameSnapshot) -> Option<i32> {
    let mut base = [0i64; 7];
    for stat in s.stats() {
        if let Ok(index) = usize::try_from(stat.index) {
            if index < base.len() {
                base[index] = i64::from(stat.base);
            }
        }
    }
    base.iter().all(|&level| level > 0).then(|| {
        let [attack, defence, strength, hitpoints, ranged, prayer, magic] = base;
        let style = (attack + strength)
            .max(ranged / 2 + ranged)
            .max(magic / 2 + magic);
        // Integer arithmetic preserves the engine's floor, without
        // rounding boosted/effective levels into this base-stat fact.
        ((10 * (defence + hitpoints + prayer / 2) + 13 * style) / 40) as i32
    })
}

/// Whether one of the established prerequisite windows proves `gate`.
pub(super) fn establishable_proves(windows: &[StageWindow], gate: &QuestGate) -> bool {
    windows.iter().any(|established| proves(established, gate))
}
