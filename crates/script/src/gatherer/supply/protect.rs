//! The per-boundary keep set and the deposit ids a bank trip may give up.

use super::MAX_PROTECTED_IDS;
use crate::acquire::unbankable_index;
use crate::gatherer::card::Prepared;
use api::domain::COINS_ITEM_ID;
use api::game_data::SelectedGameData;
use api::gather_methods::{known_rows, GatherMethod};
use api::snapshot::ItemView;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectedIds {
    ids: [i32; MAX_PROTECTED_IDS],
    len: u8,
}

impl ProtectedIds {
    fn new() -> Self {
        Self {
            ids: [-1; MAX_PROTECTED_IDS],
            len: 0,
        }
    }

    fn push(&mut self, id: i32) {
        if id < 0 || self.as_slice().contains(&id) {
            return;
        }
        assert!(usize::from(self.len) < MAX_PROTECTED_IDS);
        self.ids[usize::from(self.len)] = id;
        self.len += 1;
    }

    pub fn as_slice(&self) -> &[i32] {
        &self.ids[..usize::from(self.len)]
    }

    /// Bank keeps also include content-refused items actually held this trip.
    pub(in crate::gatherer) fn keep_unbankable(
        &mut self,
        selected: &SelectedGameData,
        inventory: &[ItemView],
    ) {
        for item in inventory {
            if item.count > 0 && unbankable_index(selected, item).is_some() {
                self.push(item.def.id);
            }
        }
    }
}

/// Rebuild the small per-boundary keep set from the current selected tool and
/// prepared supply facts. Alternate tools are not protected as carried gear.
pub fn protected_ids(prepared: &Prepared, tool_id: i32) -> ProtectedIds {
    let mut ids = ProtectedIds::new();
    ids.push(tool_id);
    if let Some(bait) = &prepared.supply.bait {
        ids.push(bait.id);
    }
    if let Some(food) = &prepared.supply.food {
        ids.push(food.id);
    }
    ids.push(COINS_ITEM_ID);
    if prepared.settings.reserve_casts > 0 {
        if let Some(reserve) = &prepared.supply.reserve {
            for rune in reserve.runes() {
                ids.push(rune.id);
            }
        }
    }
    if let Some(kit) = &prepared.supply.tick_kit {
        ids.push(kit.knife.id);
        ids.push(kit.logs.id);
    }
    ids
}

/// Return every observed positive-count inventory item ID except gathering
/// tools, prepared supplies, held antipoison doses and content-defined
/// unbankable items. A duplicate copy of the selected active tool is eligible
/// for count-bounded deposit; alternate tools remain protected. The runner
/// keeps one held cure fruit through a separate counted rule.
pub fn bank_deposit_ids(prepared: &Prepared, tool_id: i32, inventory: &[ItemView]) -> Arc<[i32]> {
    let mut protected = protected_ids(prepared, tool_id);
    protected.keep_unbankable(&prepared.selected, inventory);
    let spare_active_tool = crate::bank::ops::count_id(inventory, tool_id) > 1;
    let tables = crate::combat::guard::shared_tables_ref();
    let mut ids = Vec::with_capacity(inventory.len());
    for item in inventory {
        let id = item.def.id;
        if id < 0
            || item.count <= 0
            || ids.contains(&id)
            || (protected.as_slice().contains(&id) && !(id == tool_id && spare_active_tool))
        {
            continue;
        }
        if tables.is_some_and(|tables| crate::survival::cure::is_antipoison_dose(tables, id)) {
            continue;
        }
        let gathering_tool = prepared
            .methods
            .iter()
            .any(|&index| method_tools_contain(&prepared.catalog.methods()[index], id));
        if !gathering_tool || (id == tool_id && spare_active_tool) {
            ids.push(id);
        }
    }
    Arc::from(ids)
}

fn method_tools_contain(method: &GatherMethod, id: i32) -> bool {
    known_rows(&method.tools).iter().any(|tool| tool.item == id)
}
