//! Immutable Path inventory ownership and per-stage held-item reservations.
//!
//! This module reads authored Path declarations and selected content facts only;
//! it never runs a step or derives inventory metadata from execution.

use super::{BankItem, CompileContext, CompileError, CompiledRecipeItem};
use crate::quester::path::{PathRoleDocument, QuestHeaderDocument, StepDocument};
use api::game_data::{GameItem, SelectedGameData};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

#[path = "inventory/loadout.rs"]
mod loadout;
#[path = "inventory/predicate.rs"]
mod predicate;
#[path = "inventory/scan.rs"]
mod scan;
#[path = "inventory/steps.rs"]
mod steps;

const DYNAMIC_HELD_TARGET: i32 = 28;
const MAX_INVENTORY_METADATA_ITEMS: usize = 4096;
const MAX_RECIPE_NESTING_DEPTH: usize = super::MAX_RECIPE_NESTING_DEPTH;

/// Sorted managed IDs and their carried-only subset.
pub(super) type ManagedItemSets = (Arc<[i32]>, Arc<[i32]>);

/// Items a single stage may need held, plus the equipment positions its authored
/// steps can alter or require. Item quantities are per-ID maxima, not sums.
pub(crate) struct StageInventory {
    pub items: Arc<[CompiledRecipeItem]>,
    pub equipment_slots: u16,
}

const _: () = assert!(std::mem::size_of::<StageInventory>() <= 24);
/// Whether a candidate can be worn without displacing Path-owned inventory.
///
/// `managed_ids` protects authored items already worn; `carried_ids` excludes
/// gear reserved for carried-only steps. `claimed_slots` excludes equipment
/// positions reserved by the current stage.
pub(crate) fn gear_allowed(
    selected: &SelectedGameData,
    id: i32,
    stock: api::stock::Stock<'_>,
    managed_ids: &[i32],
    carried_ids: &[i32],
    claimed_slots: u16,
) -> bool {
    if carried_ids.contains(&id) {
        return false;
    }
    let Some(item) = selected.item_by_id(id) else {
        return false;
    };
    let Some(mask) = wear_mask(item) else {
        return false;
    };
    mask & claimed_slots == 0
        && !stock.worn.into_iter().flatten().any(|row| {
            row.count > 0
                && row.def.id != id
                && managed_ids.contains(&row.def.id)
                && worn_overlaps(selected, row.def.id, mask)
        })
}

/// True when a managed item worn at `worn_id` shares a slot with `mask`, or
/// when its slots are unknown.
fn worn_overlaps(selected: &SelectedGameData, worn_id: i32, mask: u16) -> bool {
    selected
        .item_by_id(worn_id)
        .and_then(wear_mask)
        .is_none_or(|worn| mask & worn != 0)
}

fn wear_mask(item: &GameItem) -> Option<u16> {
    let mut mask = 0u16;
    for slot in [
        item.wear_position,
        item.wear_position_2,
        item.wear_position_3,
    ] {
        if slot >= 0 {
            mask |= 1u16.checked_shl(u32::try_from(slot).ok()?)?;
        }
    }
    (mask != 0).then_some(mask)
}

/// Combine Path reservations with every currently held ordinary food item.
///
/// This is built once when a capacity-deposit request is prepared, not during
/// polling. The inventory contributes at most 28 distinct rows.
pub(crate) fn capacity_keep_with_held_foods(
    stock: api::stock::Stock<'_>,
    keep_ids: &Arc<[i32]>,
    mut is_food: impl FnMut(i32) -> bool,
) -> Arc<[i32]> {
    let new_food = stock
        .pack
        .into_iter()
        .flatten()
        .any(|row| row.count > 0 && is_food(row.def.id) && !keep_ids.contains(&row.def.id));
    if !new_food {
        return Arc::clone(keep_ids);
    }
    let mut keep = Vec::with_capacity(keep_ids.len() + 28);
    keep.extend_from_slice(keep_ids);
    for row in stock.pack.into_iter().flatten() {
        if row.count > 0 && is_food(row.def.id) && !keep.contains(&row.def.id) {
            keep.push(row.def.id);
        }
    }
    Arc::from(keep)
}

/// How one item reference is kept: carried into the stage and reserved for it.
#[derive(Clone, Copy)]
struct Mark {
    carried: bool,
    reserve: bool,
}

impl Mark {
    const PLAIN: Self = Self {
        carried: false,
        reserve: false,
    };
    const RESERVE: Self = Self {
        carried: false,
        reserve: true,
    };
    const CARRIED_RESERVE: Self = Self {
        carried: true,
        reserve: true,
    };
}

/// The Path and compile context every inventory scan reads.
struct Source<'a, 'c> {
    header: &'a QuestHeaderDocument,
    cx: &'a CompileContext<'c>,
}

/// Recipe cycle and visit guards shared by one inventory scan.
#[derive(Default)]
struct Recipes {
    visited: HashSet<String>,
    active: Vec<String>,
}

struct ItemFacts {
    id: i32,
    name: Arc<str>,
    stackable: bool,
    wear_positions: [i32; 3],
}

impl ItemFacts {
    fn from_item(item: &GameItem, fallback: &str) -> Self {
        Self {
            id: item.id,
            name: Arc::from(item.name.as_deref().unwrap_or(fallback)),
            stackable: item.stackable,
            wear_positions: [
                item.wear_position,
                item.wear_position_2,
                item.wear_position_3,
            ],
        }
    }
}

struct Collector<'a> {
    selected: &'a SelectedGameData,
    managed: BTreeSet<i32>,
    carried: BTreeSet<i32>,
    stage: BTreeMap<i32, CompiledRecipeItem>,
    equipment_slots: u16,
    managed_mode: bool,
    stage_mode: bool,
}

impl<'a> Collector<'a> {
    fn managed(selected: &'a SelectedGameData) -> Self {
        Self {
            selected,
            managed: BTreeSet::new(),
            carried: BTreeSet::new(),
            stage: BTreeMap::new(),
            equipment_slots: 0,
            managed_mode: true,
            stage_mode: false,
        }
    }

    fn stage(selected: &'a SelectedGameData) -> Self {
        Self {
            selected,
            managed: BTreeSet::new(),
            carried: BTreeSet::new(),
            stage: BTreeMap::new(),
            equipment_slots: 0,
            managed_mode: false,
            stage_mode: true,
        }
    }

    fn add_item(&mut self, item: &ItemFacts, qty: i32, mark: Mark) -> Result<(), CompileError> {
        if self.managed_mode {
            self.managed.insert(item.id);
            if mark.carried {
                self.carried.insert(item.id);
            }
            if self.managed.len() > MAX_INVENTORY_METADATA_ITEMS
                || self.carried.len() > MAX_INVENTORY_METADATA_ITEMS
            {
                return Err(CompileError::code("too-many-managed-items"));
            }
        }
        if self.stage_mode && mark.reserve {
            let entry = self
                .stage
                .entry(item.id)
                .or_insert_with(|| CompiledRecipeItem {
                    item: BankItem {
                        id: item.id,
                        name: Arc::clone(&item.name),
                    },
                    qty: 0,
                    stackable: item.stackable,
                });
            entry.qty = entry.qty.max(qty.max(1));
            if self.stage.len() > MAX_INVENTORY_METADATA_ITEMS {
                return Err(CompileError::code("too-many-stage-inventory-items"));
            }
        }
        Ok(())
    }

    fn add_alias(&mut self, alias: &str, qty: i32, mark: Mark) -> Result<ItemFacts, CompileError> {
        let row = self
            .selected
            .item_by_alias(alias)
            .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
        let item = ItemFacts::from_item(row, alias);
        self.add_item(&item, qty, mark)?;
        Ok(item)
    }

    fn add_exact_id(&mut self, id: i32, qty: i32, mark: Mark) -> Result<ItemFacts, CompileError> {
        let row = self
            .selected
            .item_by_id(id)
            .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(id.to_string()))?;
        let item = ItemFacts::from_item(row, "");
        self.add_item(&item, qty, mark)?;
        Ok(item)
    }

    fn add_name(&mut self, name: &str, qty: i32, mark: Mark) -> Result<ItemFacts, CompileError> {
        let item = self
            .selected
            .resolve_item_name(name)
            .ok_or_else(|| CompileError::code("unresolved-loadout-item").with_detail(name))?;
        let facts = ItemFacts::from_item(item, name);
        self.add_item(&facts, qty, mark)?;
        Ok(facts)
    }

    fn add_raw_managed_id(&mut self, id: i32) -> Result<(), CompileError> {
        if self.managed_mode {
            self.managed.insert(id);
            if self.managed.len() > MAX_INVENTORY_METADATA_ITEMS {
                return Err(CompileError::code("too-many-managed-items"));
            }
        }
        Ok(())
    }

    fn claim_slot_name(&mut self, slot: &str) {
        let lower = slot.to_ascii_lowercase();
        if let Some(slot) = api::loadout::WornSlot::from_id(&lower) {
            self.claim_position(slot.wearpos());
        }
    }

    fn claim_all_loadout_slots(&mut self) {
        for slot in api::loadout::WornSlot::ALL {
            self.claim_position(slot.wearpos());
        }
    }

    fn claim_item_positions(&mut self, positions: &[i32; 3]) {
        for position in positions.iter().copied() {
            // The selected decoder also reports appearance-only positions.
            // Only actual loadout positions belong in this claim mask.
            if api::loadout::WornSlot::from_wearpos(position).is_some() {
                self.claim_position(position);
            }
        }
    }

    fn claim_position(&mut self, position: i32) {
        if let Ok(position) = u32::try_from(position) {
            if position < u16::BITS {
                self.equipment_slots |= 1u16 << position;
            }
        }
    }

    fn finish_managed(self) -> ManagedItemSets {
        (
            Arc::from(self.managed.into_iter().collect::<Vec<_>>()),
            Arc::from(self.carried.into_iter().collect::<Vec<_>>()),
        )
    }

    fn finish_stage(self) -> StageInventory {
        StageInventory {
            items: Arc::from(self.stage.into_values().collect::<Vec<_>>()),
            equipment_slots: self.equipment_slots,
        }
    }
}

/// Compile the narrow Path-owned item set and its carried-only subset.
pub(super) fn compile_managed_items(
    header: &QuestHeaderDocument,
    role: &PathRoleDocument,
    cx: &CompileContext<'_>,
) -> Result<ManagedItemSets, CompileError> {
    let mut collector = Collector::managed(cx.selected);
    let source = Source { header, cx };
    let mut recipes = Recipes::default();
    for item in &header.items {
        collector.add_alias(&item.obj, 1, Mark::PLAIN)?;
    }
    for tool in &header.tools {
        let alias = tool
            .strip_prefix("obj:")
            .ok_or_else(|| CompileError::code("invalid-tool"))?;
        collector.add_alias(alias, 1, Mark::PLAIN)?;
    }
    loadout::collect_header_loadouts(&mut collector, &source, false)?;

    for name in header.acquire.keys() {
        scan::scan_recipe(&mut collector, name, &source, &mut recipes, 0)?;
    }
    for step in role
        .prelude
        .iter()
        .chain(
            role.sequences
                .iter()
                .flat_map(|sequence| sequence.steps.iter()),
        )
        .chain(role.progress_reader.iter())
    {
        scan::scan_step(&mut collector, step, &source, &mut recipes, 0)?;
    }
    Ok(collector.finish_managed())
}

/// Build the exact immutable reservation for one compiled Path stage.
pub(crate) fn stage_inventory<'a>(
    steps: impl Iterator<Item = &'a StepDocument>,
    header: &QuestHeaderDocument,
    cx: &CompileContext<'_>,
) -> Result<StageInventory, CompileError> {
    let mut collector = Collector::stage(cx.selected);
    let source = Source { header, cx };
    let mut recipes = Recipes::default();
    for step in steps {
        scan::scan_step(&mut collector, step, &source, &mut recipes, 0)?;
    }
    Ok(collector.finish_stage())
}

/// Every acquire recipe and role step is finite under Path's established
/// recipe nesting limit. This keeps metadata allocation bounded independently
/// of the authored document's repeated references to the same recipe.
const _: () = assert!(MAX_INVENTORY_METADATA_ITEMS <= 1 << 16);
