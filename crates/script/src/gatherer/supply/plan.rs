//! Gatherer supply admission (`due`) and the acquisition needs it produces
//! over the acquisition core.

use super::admission::{
    best_tool, best_tool_where, can_wield, method_tool_candidates, static_use_gate_met,
    wield_gate_met,
};
use super::{PreparedSupply, ReserveSpell, TickKit, ToolChoice, COINS_ID, MAX_RESERVE_RUNES};
use crate::acquire::{FetchOptions, Need, NeedKind, Presence, SourceSet};
use crate::gatherer::card::Prepared;
use crate::gatherer::settings::{GathererSettings, Skill};
use crate::gatherer::technique;
use crate::native::ActionError;
use api::game_data::{GameItem, SelectedGameData};
use api::gather_tools::GatherTool;
use api::selected::Truth;
use api::snapshot::StatView;
use api::stock::Stock;
use std::sync::Arc;

/// Gatherer supply admission and need production over the acquisition core.
pub struct SupplyPlan;

impl SupplyPlan {
    /// Return whether posted pack and worn pages require an acquisition trip.
    ///
    /// Coins never admit a trip. Bank knowledge does not admit a trip. An
    /// unworn selected tool admits a trip only when its own wield gate passes.
    pub fn due(prepared: &Prepared, stats: &[StatView], stock: Stock<'_>) -> bool {
        let (Some(inventory), Some(equipment)) = (stock.pack, stock.worn) else {
            return false;
        };
        let selected_tool = best_tool(prepared, stats, inventory, equipment);
        selected_tool.is_none()
            || selected_tool
                .is_some_and(|tool| !tool.worn && can_wield(prepared, tool.id, inventory, stats))
            || supplies_due(&prepared.supply, &prepared.settings, stock)
    }

    /// The optional technique kit cannot reach one knife and one log from the
    /// pack and the bank. It never becomes a gating missing item or a trip by
    /// itself. An unknown bank count reads as none.
    pub fn tick_kit_missing(prepared: &Prepared, stock: Stock<'_>) -> bool {
        prepared
            .supply
            .tick_kit
            .as_ref()
            .is_some_and(|kit| !tick_kit_reachable(kit, stock))
    }

    /// Only an observed members world activates method-specific tool ordering.
    pub(crate) fn build_with_members(
        prepared: &Prepared,
        stats: &[StatView],
        stock: Stock<'_>,
        members: Option<bool>,
    ) -> Result<Arc<[Need]>, ActionError> {
        Self::build_with_optional_bank_trip_fruit(prepared, stats, stock, members, false)
    }

    /// Include the optional cure item in the supply phase of an open bank trip.
    pub fn build_for_bank_trip(
        prepared: &Prepared,
        stats: &[StatView],
        stock: Stock<'_>,
        members: Option<bool>,
    ) -> Result<Arc<[Need]>, ActionError> {
        Self::build_with_optional_bank_trip_fruit(prepared, stats, stock, members, true)
    }

    fn build_with_optional_bank_trip_fruit(
        prepared: &Prepared,
        stats: &[StatView],
        stock: Stock<'_>,
        members: Option<bool>,
        include_optional_bank_trip_fruit: bool,
    ) -> Result<Arc<[Need]>, ActionError> {
        let tool = tool_need(prepared, stats, stock, members)?;
        let mut needs = Vec::with_capacity(7 + MAX_RESERVE_RUNES);
        needs.extend(tool);
        consumable_needs(&mut needs, prepared);
        if include_optional_bank_trip_fruit {
            needs.extend(bank_trip_fruit_need(prepared, stock));
        }
        reserve_needs(&mut needs, prepared, stock)?;
        tick_kit_needs(&mut needs, prepared, stock);
        Ok(Arc::from(needs))
    }
}

/// Bait, food and coins: the consumables a run keeps held.
fn consumable_needs(needs: &mut Vec<Need>, prepared: &Prepared) {
    if let Some(bait) = &prepared.supply.bait {
        needs.push(Need {
            item: bait.id,
            name: Arc::clone(&bait.name),
            target: prepared.settings.bait_target,
            minimum: 1,
            presence: Presence::Held,
            kind: NeedKind::Required,
            sources: purchase_sources(prepared, SourceSet::PACK | SourceSet::BANK),
            alternatives: Arc::<[i32]>::from([]),
            fetch: FetchOptions::default(),
        });
    }
    if prepared.settings.food_target > 0 {
        if let Some(food) = &prepared.supply.food {
            needs.push(Need {
                item: food.id,
                name: Arc::clone(&food.name),
                target: prepared.settings.food_target,
                minimum: 1,
                presence: Presence::Held,
                kind: NeedKind::Required,
                sources: SourceSet::PACK | SourceSet::BANK,
                alternatives: Arc::<[i32]>::from([]),
                fetch: FetchOptions::default(),
            });
        }
    }
    if prepared.settings.coin_target > 0 {
        if let Some(name) = prepared.supply.coin_name.as_ref() {
            needs.push(Need {
                item: COINS_ID,
                name: Arc::clone(name),
                target: prepared.settings.coin_target,
                minimum: 0,
                presence: Presence::Held,
                kind: NeedKind::Optional,
                sources: SourceSet::PACK | SourceSet::BANK,
                alternatives: Arc::<[i32]>::from([]),
                fetch: FetchOptions::default(),
            });
        }
    }
}

/// The optional strange fruit, wanted on a bank trip while the pack holds none.
fn bank_trip_fruit_need(prepared: &Prepared, stock: Stock<'_>) -> Option<Need> {
    let fruit = prepared
        .selected
        .item_by_alias(crate::survival::cure::STRANGE_FRUIT_ALIAS)?;
    if !stock
        .pack
        .is_some_and(|pack| crate::bank::ops::count_id(pack, fruit.id) == 0)
    {
        return None;
    }
    let name = fruit
        .name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("Strange fruit");
    Some(Need {
        item: fruit.id,
        name: Arc::from(name),
        target: 1,
        minimum: 0,
        presence: Presence::Held,
        kind: NeedKind::Optional,
        sources: SourceSet::PACK | SourceSet::BANK,
        alternatives: Arc::<[i32]>::from([]),
        fetch: FetchOptions::default(),
    })
}

/// One reserve-rune need per rune when the pack cannot pay a cast.
fn reserve_needs(
    needs: &mut Vec<Need>,
    prepared: &Prepared,
    stock: Stock<'_>,
) -> Result<(), ActionError> {
    if prepared.settings.reserve_casts == 0 {
        return Ok(());
    }
    let Some(reserve) = &prepared.supply.reserve else {
        return Ok(());
    };
    if can_afford_cast(reserve, stock) {
        return Ok(());
    }
    for rune in reserve.runes() {
        let target = rune
            .per_cast
            .checked_mul(prepared.settings.reserve_casts)
            .ok_or_else(|| {
                ActionError::Unavailable(Arc::from(format!(
                    "reserve rune target overflows for {}",
                    rune.name
                )))
            })?;
        needs.push(Need {
            item: rune.id,
            name: Arc::clone(&rune.name),
            target,
            minimum: rune.per_cast,
            presence: Presence::Held,
            kind: NeedKind::Required,
            sources: SourceSet::PACK | SourceSet::BANK,
            alternatives: Arc::<[i32]>::from([]),
            fetch: FetchOptions::default(),
        });
    }
    Ok(())
}

/// The optional technique kit, requested only when it is reachable.
fn tick_kit_needs(needs: &mut Vec<Need>, prepared: &Prepared, stock: Stock<'_>) {
    let Some(kit) = &prepared.supply.tick_kit else {
        return;
    };
    // The technique kit is optional: it is withdrawn only when the held
    // and banked counts can complete it, so a missing half never blocks
    // the run and never leaves a lone Knife or lone Logs in the pack.
    if !tick_kit_reachable(kit, stock) {
        return;
    }
    for (item, target) in [(&kit.knife, 1), (&kit.logs, 3)] {
        needs.push(Need {
            item: item.id,
            name: Arc::clone(&item.name),
            target,
            minimum: 1,
            presence: Presence::Held,
            kind: NeedKind::Optional,
            sources: SourceSet::PACK | SourceSet::BANK,
            alternatives: Arc::<[i32]>::from([]),
            fetch: FetchOptions::default(),
        });
    }
}

fn tool_need(
    prepared: &Prepared,
    stats: &[StatView],
    stock: Stock<'_>,
    members: Option<bool>,
) -> Result<Option<Need>, ActionError> {
    let alternatives = usable_tool_ids(prepared, stats);
    let Some(&first) = alternatives.first() else {
        return Ok(None);
    };
    let tried_last = tried_last_mask(prepared, members, &alternatives);
    let fallback = alternatives
        .iter()
        .copied()
        .find(|&id| wield_gate_met(prepared, id, stats))
        .unwrap_or(first);
    let carried = match (stock.pack, stock.worn) {
        (Some(inventory), Some(equipment)) => best_tool(prepared, stats, inventory, equipment),
        _ => None,
    };
    let selected = carried.or_else(|| banked_best_tool(prepared, stats, stock));
    let item = selected.map_or(fallback, |tool| tool.id);
    let name = tool_name(prepared, item)?;
    Ok(Some(Need {
        item,
        name,
        target: 1,
        minimum: 1,
        presence: if wield_gate_met(prepared, item, stats) {
            Presence::Wielded
        } else {
            Presence::Carried
        },
        kind: NeedKind::Required,
        sources: purchase_sources(
            prepared,
            SourceSet::PACK | SourceSet::WORN | SourceSet::BANK,
        ),
        alternatives: Arc::from(alternatives),
        fetch: FetchOptions { tried_last },
    }))
}

/// Bit `index` is set when alternative `index` is tier-void for this technique scope.
fn tried_last_mask(prepared: &Prepared, members: Option<bool>, alternatives: &[i32]) -> u16 {
    let scope = technique::technique_scope(prepared, members);
    let mut mask = 0_u16;
    for (index, &id) in alternatives.iter().enumerate() {
        if index < u16::BITS as usize && technique::tier_void(prepared, &scope, id) {
            mask |= 1_u16 << index;
        }
    }
    mask
}

/// The best banked tool, when no pack or worn copy is held.
fn banked_best_tool(
    prepared: &Prepared,
    stats: &[StatView],
    stock: Stock<'_>,
) -> Option<ToolChoice> {
    best_tool_where(prepared, stats, |id| banked_tool(stock, id))
}

/// `Some(false)` when the bank holds at least one of `id`.
fn banked_tool(stock: Stock<'_>, id: i32) -> Option<bool> {
    stock
        .banked(id)
        .is_some_and(|count| count > 0)
        .then_some(false)
}

/// The display name of a gathering item from the selected cache.
fn tool_name(prepared: &Prepared, item: i32) -> Result<Arc<str>, ActionError> {
    prepared
        .selected
        .item_by_id(item)
        .and_then(named_item)
        .map(Arc::from)
        .ok_or_else(|| {
            ActionError::Unavailable(Arc::from(format!(
                "selected cache has no name for gathering item {item}"
            )))
        })
}

fn named_item(item: &GameItem) -> Option<&str> {
    item.name.as_deref().filter(|name| !name.trim().is_empty())
}

fn purchase_sources(prepared: &Prepared, carried: SourceSet) -> SourceSet {
    if prepared.settings.buy_tools {
        carried | SourceSet::SHOP
    } else {
        carried
    }
}

fn usable_tool_ids(prepared: &Prepared, stats: &[StatView]) -> Vec<i32> {
    let mut ids = Vec::new();
    match prepared.settings.skill_kind() {
        Skill::Woodcutting => {
            append_static_tool_ids(&mut ids, api::gather_tools::AXES, &prepared.selected, stats)
        }
        Skill::Mining => append_static_tool_ids(
            &mut ids,
            api::gather_tools::PICKAXES,
            &prepared.selected,
            stats,
        ),
        Skill::Fishing => append_method_tool_ids(&mut ids, prepared, stats),
    }
    ids
}

/// The usable tools of every selected method that the selected cache names.
fn append_method_tool_ids(ids: &mut Vec<i32>, prepared: &Prepared, stats: &[StatView]) {
    for &index in prepared.methods.iter() {
        let Some(method) = prepared.catalog.methods().get(index) else {
            continue;
        };
        for tool in method_tool_candidates(method, stats) {
            if prepared.selected.item_by_id(tool.item).is_some() {
                push_tool_id(ids, tool.item);
            }
        }
    }
}

fn append_static_tool_ids(
    ids: &mut Vec<i32>,
    candidates: &[GatherTool],
    selected: &SelectedGameData,
    stats: &[StatView],
) {
    for candidate in candidates {
        if !static_use_gate_met(candidate, stats) {
            continue;
        }
        if let Some(item) = selected.item_by_alias(candidate.alias) {
            push_tool_id(ids, item.id);
        }
    }
}

fn push_tool_id(ids: &mut Vec<i32>, id: i32) {
    if !ids.contains(&id) {
        ids.push(id);
    }
}

fn supplies_due(supply: &PreparedSupply, settings: &GathererSettings, stock: Stock<'_>) -> bool {
    let lacks = |id| stock.holds(id, 1) == Truth::False;
    supply.bait.as_ref().is_some_and(|bait| lacks(bait.id))
        || (settings.food_target > 0 && supply.food.as_ref().is_some_and(|food| lacks(food.id)))
        || (settings.reserve_casts > 0
            && supply
                .reserve
                .as_ref()
                .is_some_and(|reserve| !can_afford_cast(reserve, stock)))
        || supply
            .tick_kit
            .as_ref()
            .is_some_and(|kit| tick_kit_due(kit, stock))
}

/// The pack count of `id`, with an unknown count read as none.
fn held_count(stock: Stock<'_>, id: i32) -> i32 {
    stock.held(id).unwrap_or(0).max(0)
}

/// The bank count of `id` when the bank memory is known, else none.
fn banked_count(stock: Stock<'_>, id: i32) -> i32 {
    stock
        .bank
        .filter(|bank| bank.known())
        .and_then(|bank| bank.count(id))
        .unwrap_or(0)
        .max(0)
}

/// One knife and one log are reachable from the pack and a known bank.
fn tick_kit_reachable(kit: &TickKit, stock: Stock<'_>) -> bool {
    held_count(stock, kit.knife.id).saturating_add(banked_count(stock, kit.knife.id)) >= 1
        && held_count(stock, kit.logs.id).saturating_add(banked_count(stock, kit.logs.id)) >= 1
}

fn tick_kit_due(kit: &TickKit, stock: Stock<'_>) -> bool {
    let (Some(knife), Some(logs)) = (stock.held(kit.knife.id), stock.held(kit.logs.id)) else {
        return false;
    };
    if knife >= 1 && logs >= 1 {
        return false;
    }
    let Some(bank) = stock.bank.filter(|bank| bank.known()) else {
        return true;
    };
    (knife >= 1 || bank.count(kit.knife.id).is_some_and(|count| count >= 1))
        && (logs >= 1 || bank.count(kit.logs.id).is_some_and(|count| count >= 1))
}

/// Runes are consumed from the pack; worn runes never pay a cast.
fn can_afford_cast(reserve: &ReserveSpell, stock: Stock<'_>) -> bool {
    let mut has_cost = false;
    for rune in reserve.runes() {
        has_cost = true;
        if stock.holds(rune.id, rune.per_cast) != Truth::True {
            return false;
        }
    }
    has_cost
}
