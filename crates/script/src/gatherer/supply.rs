//! Gatherer supply admission and immutable acquisition needs.
//!
//! The acquisition core owns bank planning and wear. This module prepares
//! selected supply facts, lists needs, and decides when a trip is due.

use super::card::Prepared;
use super::settings::{GathererSettings, Skill};
use super::technique;
use crate::acquire::{
    unbankable_index, FetchOptions, Need, NeedKind, Presence, SourceSet, UNBANKABLE_ALIASES,
};
use crate::native::{ActionError, ConfigError};
use api::game_data::{SelectedGameData, TeleportSpell};
use api::gather_methods::{known_rows, GatherCatalog, GatherMethod};
use api::selected::{Knowledge, SkillMinimum, Truth};
use api::snapshot::{ItemView, StatView};
use api::stock::Stock;
use std::sync::Arc;

const COINS_ID: i32 = 995;
const MAX_RESERVE_RUNES: usize = 3;
const MAX_PROTECTED_IDS: usize = 10 + UNBANKABLE_ALIASES.len();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupplyItemFact {
    pub id: i32,
    pub name: Arc<str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickKit {
    pub knife: SupplyItemFact,
    pub logs: SupplyItemFact,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuneCost {
    pub id: i32,
    pub name: Arc<str>,
    pub per_cast: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReserveSpell {
    pub name: Arc<str>,
    runes: [Option<RuneCost>; MAX_RESERVE_RUNES],
    rune_len: u8,
}

impl ReserveSpell {
    pub fn runes(&self) -> impl Iterator<Item = &RuneCost> {
        self.runes[..usize::from(self.rune_len)]
            .iter()
            .filter_map(Option::as_ref)
    }
}

/// Per-account facts resolved from the selected cache and gathering methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSupply {
    /// The selected object name and id used by Eat and food refills.
    pub food: Option<SupplyItemFact>,
    /// The selected method's single consumed bait item, when it consumes bait.
    pub bait: Option<SupplyItemFact>,
    /// Selected object name for the fixed coin id 995; absent if the cache has
    /// no coin name and no coin target was configured.
    pub coin_name: Option<Arc<str>>,
    /// Selected spell and its selected-cache rune costs; absent for `Off`.
    pub reserve: Option<ReserveSpell>,
    /// Fixed knife and normal-log kit, resolved without method applicability.
    pub tick_kit: Option<TickKit>,
}

impl PreparedSupply {
    pub fn prepare(
        settings: &mut GathererSettings,
        selected: &SelectedGameData,
        catalog: &GatherCatalog,
        methods: &[usize],
    ) -> Result<Self, ConfigError> {
        let food = resolve_food(settings, selected)?;
        let bait = resolve_bait(settings, selected, catalog, methods)?;
        let coin_name = selected
            .item_by_id(COINS_ID)
            .and_then(|item| item.name.as_deref())
            .filter(|name| !name.trim().is_empty())
            .map(Arc::from);
        if settings.coin_target > 0 && coin_name.is_none() {
            return Err(ConfigError::new(
                "coinTarget",
                "item-unavailable",
                "the selected cache has no named coins item",
            ));
        }
        let reserve = resolve_reserve(settings, selected)?;
        let tick_kit = resolve_tick_kit(settings, selected)?;
        Ok(Self {
            food,
            bait,
            coin_name,
            reserve,
            tick_kit,
        })
    }
}

fn resolve_tick_kit(
    settings: &GathererSettings,
    selected: &SelectedGameData,
) -> Result<Option<TickKit>, ConfigError> {
    if settings.tick_method != "Knife" {
        return Ok(None);
    }
    let resolve = |alias| {
        selected
            .resolve_item_name(alias)
            .and_then(|item| {
                item.name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .map(|name| SupplyItemFact {
                        id: item.id,
                        name: Arc::from(name),
                    })
            })
            .ok_or_else(|| {
                ConfigError::new(
                    "tickMethod",
                    "item-unavailable",
                    format!("the selected cache has no named {alias} item"),
                )
            })
    };
    Ok(Some(TickKit {
        knife: resolve("knife")?,
        logs: resolve("logs")?,
    }))
}

fn resolve_food(
    settings: &mut GathererSettings,
    selected: &SelectedGameData,
) -> Result<Option<SupplyItemFact>, ConfigError> {
    let requested = settings.food.as_str();
    if requested.is_empty() {
        return Ok(None);
    }
    let item = selected
        .resolve_item_name(requested)
        .filter(|item| {
            item.name
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty())
        })
        .ok_or_else(|| {
            ConfigError::new(
                "food",
                "unknown-item",
                format!("food {requested:?} is not a selected item alias or name"),
            )
        })?;
    let name = item.name.as_deref().expect("resolved named item");
    settings.food = name.to_string();
    Ok(Some(SupplyItemFact {
        id: item.id,
        name: Arc::from(name),
    }))
}

fn resolve_bait(
    settings: &GathererSettings,
    selected: &SelectedGameData,
    catalog: &GatherCatalog,
    methods: &[usize],
) -> Result<Option<SupplyItemFact>, ConfigError> {
    let mut bait_id = None;
    for &index in methods {
        let method = catalog.methods().get(index).ok_or_else(|| {
            ConfigError::new(
                settings.resources_field(),
                "method-index",
                "selected gathering method is unavailable",
            )
        })?;
        for amount in known_rows(&method.consumes) {
            if let Some(existing) = bait_id {
                if existing != amount.item {
                    return Err(ConfigError::new(
                        settings.resources_field(),
                        "unsupported-supplies",
                        "one Gatherer method cannot provision multiple consumed items",
                    ));
                }
            } else {
                bait_id = Some(amount.item);
            }
        }
    }
    bait_id
        .map(|id| selected_item(selected, id, settings.resources_field(), "consumed item"))
        .transpose()
}

fn selected_item(
    selected: &SelectedGameData,
    id: i32,
    field: &str,
    description: &str,
) -> Result<SupplyItemFact, ConfigError> {
    let name = selected
        .item_by_id(id)
        .and_then(|item| item.name.as_deref())
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| {
            ConfigError::new(
                field,
                "item-unavailable",
                format!("selected {description} id {id} has no object name"),
            )
        })?;
    Ok(SupplyItemFact {
        id,
        name: Arc::from(name),
    })
}

fn resolve_reserve(
    settings: &mut GathererSettings,
    selected: &SelectedGameData,
) -> Result<Option<ReserveSpell>, ConfigError> {
    let requested = settings.reserve_teleport.trim();
    if requested.eq_ignore_ascii_case("off") {
        settings.reserve_teleport = "Off".into();
        return Ok(None);
    }
    let spell = selected
        .teleports()
        .iter()
        .find(|spell| spell.available() && spell.name.eq_ignore_ascii_case(requested))
        .ok_or_else(|| {
            ConfigError::new(
                "reserveTeleport",
                "unknown-spell",
                format!("{requested:?} is not an available selected teleport spell"),
            )
        })?;
    settings.reserve_teleport.clone_from(&spell.name);
    Ok(Some(reserve_spell(spell)?))
}

fn reserve_spell(spell: &TeleportSpell) -> Result<ReserveSpell, ConfigError> {
    let mut runes: [Option<RuneCost>; MAX_RESERVE_RUNES] = std::array::from_fn(|_| None);
    let mut rune_len = 0_usize;
    for rune in &spell.runes {
        let per_cast = (rune.count > 0).then_some(rune.count);
        if rune.id < 0 || rune.name.trim().is_empty() || per_cast.is_none() {
            return Err(ConfigError::new(
                "reserveTeleport",
                "invalid-spell-facts",
                format!("{} has an invalid selected rune cost", spell.name),
            ));
        }
        let per_cast = per_cast.expect("checked above");
        if let Some(existing) = runes[..rune_len]
            .iter_mut()
            .filter_map(Option::as_mut)
            .find(|existing| existing.id == rune.id)
        {
            existing.per_cast = existing.per_cast.checked_add(per_cast).ok_or_else(|| {
                ConfigError::new(
                    "reserveTeleport",
                    "invalid-spell-facts",
                    format!("{} has an overflowing selected rune cost", spell.name),
                )
            })?;
            continue;
        }
        if rune_len == MAX_RESERVE_RUNES {
            return Err(ConfigError::new(
                "reserveTeleport",
                "unsupported-spell",
                format!("{} requires more than three rune types", spell.name),
            ));
        }
        runes[rune_len] = Some(RuneCost {
            id: rune.id,
            name: Arc::from(rune.name.as_str()),
            per_cast,
        });
        rune_len += 1;
    }
    if rune_len == 0 {
        return Err(ConfigError::new(
            "reserveTeleport",
            "invalid-spell-facts",
            format!("{} has no selected rune costs", spell.name),
        ));
    }
    Ok(ReserveSpell {
        name: Arc::from(spell.name.as_str()),
        runes,
        rune_len: rune_len as u8,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolChoice {
    pub id: i32,
    pub worn: bool,
}

/// Admission shares supply planning's tool and effective-stat rules. Quest Paths
/// own their selected quest-state gates; ordinary Gatherer revalidates on refusal.
/// A required item counts worn (`Stock::has`); consumed bait comes from the
/// pack (`Stock::holds`).
pub(crate) fn method_ready(
    snapshot: api::snapshot::SnapshotView<'_>,
    method: &GatherMethod,
    quest_owned: bool,
) -> Result<bool, &'static str> {
    let (Some(stats), Some(inventory), Some(equipment), Some(world)) = (
        snapshot.stats(),
        snapshot.inventory(),
        snapshot.equipment(),
        snapshot.world(),
    ) else {
        return Ok(false);
    };
    let stock = snapshot.stock();
    let Some(requirements) = super::settings::method_requirements(method, quest_owned) else {
        return Err("gather requirements are incomplete");
    };
    for requirement in requirements.iter() {
        match requirement.kind {
            api::selected::RequirementKind::Skill(minimum) => {
                if !stats
                    .value
                    .iter()
                    .any(|stat| stat.index == i32::from(minimum.skill))
                {
                    return Ok(false);
                }
                if !meets_gate(stats.value, minimum) {
                    return Err("gather level too low");
                }
            }
            api::selected::RequirementKind::MembersWorld if !world.value.members => {
                return Err("gather requires a members world");
            }
            api::selected::RequirementKind::MembersWorld => {}
            api::selected::RequirementKind::Item(item)
                if stock.has(item.item, amount(item.count)) != Truth::True =>
            {
                return Err("gather required item missing");
            }
            api::selected::RequirementKind::Item(_) => {}
            _ => return Err("gather requirement is not observed"),
        }
    }
    let (Knowledge::Known(tools), Knowledge::Known(consumes)) = (&method.tools, &method.consumes)
    else {
        return Err("gather supplies are incomplete");
    };
    if !tools.is_empty()
        && best_method_tool(method, stats.value, |id| {
            carried_tool(inventory.value, equipment.value, id)
        })
        .is_none()
    {
        return Err("gather usable tool missing");
    }
    if consumes
        .iter()
        .any(|item| stock.holds(item.item, amount(item.count)) != Truth::True)
    {
        return Err("gather bait missing");
    }
    Ok(true)
}

/// A selected item amount as a stock quantity; an amount no `i32` stack can
/// reach is never satisfied.
fn amount(count: u32) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}

pub(crate) fn method_tool_candidates<'a>(
    method: &'a GatherMethod,
    stats: &'a [StatView],
) -> impl Iterator<Item = &'a api::gather_methods::ToolUse> + 'a {
    known_rows(&method.tools)
        .iter()
        .filter(move |tool| tool.use_gate.is_none_or(|gate| meets_gate(stats, gate)))
}

/// Whether a positive row of `id` is in `rows`.
fn present(rows: &[ItemView], id: i32) -> bool {
    rows.iter().any(|row| row.def.id == id && row.count > 0)
}

/// `Some(worn)` when the tool `id` is held or worn.
fn carried_tool(inventory: &[ItemView], equipment: &[ItemView], id: i32) -> Option<bool> {
    let worn = present(equipment, id);
    (worn || present(inventory, id)).then_some(worn)
}

/// The best-first usable tool `owned` reports present: `owned(id)` is
/// `Some(worn)` for a tool that is there, `None` otherwise.
fn best_method_tool(
    method: &GatherMethod,
    stats: &[StatView],
    owned: impl Fn(i32) -> Option<bool>,
) -> Option<ToolChoice> {
    method_tool_candidates(method, stats).find_map(|tool| {
        owned(tool.item).map(|worn| ToolChoice {
            id: tool.item,
            worn,
        })
    })
}

/// Return the best-first supported tool that is already held or worn.
/// Wield eligibility is deliberately separate: an unwieldable higher-tier axe
/// in the pack is still the selected and protected tool.
pub fn best_tool(
    prepared: &Prepared,
    stats: &[StatView],
    inventory: &[ItemView],
    equipment: &[ItemView],
) -> Option<ToolChoice> {
    best_tool_where(prepared, stats, |id| carried_tool(inventory, equipment, id))
}

/// [`best_tool`] over any item source: `owned(id)` is `Some(worn)` when the
/// tool is there. The bank planners pass a banked count, never worn.
fn best_tool_where(
    prepared: &Prepared,
    stats: &[StatView],
    owned: impl Fn(i32) -> Option<bool>,
) -> Option<ToolChoice> {
    match prepared.settings.skill_kind() {
        Skill::Woodcutting => {
            best_static_tool(api::gather_tools::AXES, &prepared.selected, stats, &owned)
        }
        Skill::Mining => best_static_tool(
            api::gather_tools::PICKAXES,
            &prepared.selected,
            stats,
            &owned,
        ),
        Skill::Fishing => prepared.methods.iter().find_map(|&index| {
            best_method_tool(prepared.catalog.methods().get(index)?, stats, &owned)
        }),
    }
}

fn best_static_tool(
    candidates: &[api::gather_tools::GatherTool],
    selected: &SelectedGameData,
    stats: &[StatView],
    owned: impl Fn(i32) -> Option<bool>,
) -> Option<ToolChoice> {
    for candidate in candidates {
        if candidate.use_level.is_some_and(|level| {
            !candidate
                .use_skill
                .is_some_and(|skill| meets_named_gate(stats, skill, level))
        }) {
            continue;
        }
        let Some(item) = selected.item_by_alias(candidate.alias) else {
            continue;
        };
        if let Some(worn) = owned(item.id) {
            return Some(ToolChoice { id: item.id, worn });
        }
    }
    None
}

/// Test whether a held tool may be worn; this never decides which tool wins.
pub fn can_wield(
    prepared: &Prepared,
    tool_id: i32,
    inventory: &[ItemView],
    stats: &[StatView],
) -> bool {
    if !inventory
        .iter()
        .any(|row| row.def.id == tool_id && row.count > 0)
    {
        return false;
    }
    match prepared.settings.skill_kind() {
        Skill::Woodcutting => {
            static_wield_gate(api::gather_tools::AXES, &prepared.selected, tool_id, stats)
        }
        Skill::Mining => static_wield_gate(
            api::gather_tools::PICKAXES,
            &prepared.selected,
            tool_id,
            stats,
        ),
        Skill::Fishing => false,
    }
}

fn static_wield_gate(
    candidates: &[api::gather_tools::GatherTool],
    selected: &SelectedGameData,
    tool_id: i32,
    stats: &[StatView],
) -> bool {
    let Some(candidate) = candidates.iter().find(|candidate| {
        selected
            .item_by_alias(candidate.alias)
            .is_some_and(|item| item.id == tool_id)
    }) else {
        return false;
    };
    stats.iter().any(|stat| {
        stat.name.eq_ignore_ascii_case("attack") && stat.base >= candidate.wield_attack.unwrap_or(1)
    })
}

/// Content's `stat()` gate uses the current effective level, including boosts/drains.
pub(crate) fn meets_gate(stats: &[StatView], gate: SkillMinimum) -> bool {
    stats
        .iter()
        .any(|stat| stat.index == i32::from(gate.skill) && stat.effective >= i32::from(gate.level))
}

fn meets_named_gate(stats: &[StatView], skill: &str, level: i32) -> bool {
    stats
        .iter()
        .any(|stat| stat.name.eq_ignore_ascii_case(skill) && stat.effective >= level)
}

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
    pub(super) fn keep_unbankable(&mut self, selected: &SelectedGameData, inventory: &[ItemView]) {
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
    ids.push(COINS_ID);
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
        let gathering_tool = prepared.methods.iter().any(|&index| {
            known_rows(&prepared.catalog.methods()[index].tools)
                .iter()
                .any(|tool| tool.item == id)
        });
        if !gathering_tool || (id == tool_id && spare_active_tool) {
            ids.push(id);
        }
    }
    Arc::from(ids)
}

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
    ) -> Result<Arc<[crate::acquire::Need]>, crate::native::ActionError> {
        Self::build_with_optional_bank_trip_fruit(prepared, stats, stock, members, false)
    }

    /// Include the optional cure item in the supply phase of an open bank trip.
    pub fn build_for_bank_trip(
        prepared: &Prepared,
        stats: &[StatView],
        stock: Stock<'_>,
        members: Option<bool>,
    ) -> Result<Arc<[crate::acquire::Need]>, crate::native::ActionError> {
        Self::build_with_optional_bank_trip_fruit(prepared, stats, stock, members, true)
    }

    fn build_with_optional_bank_trip_fruit(
        prepared: &Prepared,
        stats: &[StatView],
        stock: Stock<'_>,
        members: Option<bool>,
        include_optional_bank_trip_fruit: bool,
    ) -> Result<Arc<[crate::acquire::Need]>, crate::native::ActionError> {
        let tool = tool_need(prepared, stats, stock, members)?;
        let mut needs = Vec::with_capacity(7 + MAX_RESERVE_RUNES);
        if let Some(tool) = tool {
            needs.push(tool);
        }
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
        if include_optional_bank_trip_fruit {
            if let Some(fruit) = prepared
                .selected
                .item_by_alias(crate::survival::cure::STRANGE_FRUIT_ALIAS)
            {
                if stock
                    .pack
                    .is_some_and(|pack| crate::bank::ops::count_id(pack, fruit.id) == 0)
                {
                    let name = fruit
                        .name
                        .as_deref()
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or("Strange fruit");
                    needs.push(Need {
                        item: fruit.id,
                        name: Arc::from(name),
                        target: 1,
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

        if prepared.settings.reserve_casts > 0 {
            if let Some(reserve) = &prepared.supply.reserve {
                if !can_afford_cast(reserve, stock) {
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
                }
            }
        }
        if let Some(kit) = &prepared.supply.tick_kit {
            // The technique kit is optional: it is withdrawn only when the held
            // and banked counts can complete it, so a missing half never blocks
            // the run and never leaves a lone Knife or lone Logs in the pack.
            if tick_kit_reachable(kit, stock) {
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
        }
        Ok(Arc::from(needs))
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
    let scope = technique::technique_scope(prepared, members);
    let tried_last = alternatives
        .iter()
        .enumerate()
        .fold(0_u16, |mask, (index, &id)| {
            if index < u16::BITS as usize && technique::tier_void(prepared, &scope, id) {
                mask | (1_u16 << index)
            } else {
                mask
            }
        });
    let fallback = alternatives
        .iter()
        .copied()
        .find(|&id| wield_gate_met(prepared, id, stats))
        .unwrap_or(first);
    let carried = match (stock.pack, stock.worn) {
        (Some(inventory), Some(equipment)) => best_tool(prepared, stats, inventory, equipment),
        _ => None,
    };
    let selected = carried.or_else(|| {
        best_tool_where(prepared, stats, |id| {
            stock
                .banked(id)
                .is_some_and(|count| count > 0)
                .then_some(false)
        })
    });
    let item = selected.map_or(fallback, |tool| tool.id);
    let name = prepared
        .selected
        .item_by_id(item)
        .and_then(|item| item.name.as_deref())
        .filter(|name| !name.trim().is_empty())
        .map(Arc::from)
        .ok_or_else(|| {
            ActionError::Unavailable(Arc::from(format!(
                "selected cache has no name for gathering item {item}"
            )))
        })?;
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
        Skill::Fishing => {
            for &index in prepared.methods.iter() {
                let Some(method) = prepared.catalog.methods().get(index) else {
                    continue;
                };
                for tool in method_tool_candidates(method, stats) {
                    if prepared.selected.item_by_id(tool.item).is_some() {
                        push_tool_id(&mut ids, tool.item);
                    }
                }
            }
        }
    }
    ids
}

fn append_static_tool_ids(
    ids: &mut Vec<i32>,
    candidates: &[api::gather_tools::GatherTool],
    selected: &SelectedGameData,
    stats: &[StatView],
) {
    for candidate in candidates {
        if candidate.use_level.is_some_and(|level| {
            !candidate
                .use_skill
                .is_some_and(|skill| meets_named_gate(stats, skill, level))
        }) {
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

/// One knife and one log are reachable from the pack and a known bank.
fn tick_kit_reachable(kit: &TickKit, stock: Stock<'_>) -> bool {
    let held = |id| stock.held(id).unwrap_or(0).max(0);
    let banked = |id| {
        stock
            .bank
            .filter(|bank| bank.known())
            .and_then(|bank| bank.count(id))
            .unwrap_or(0)
            .max(0)
    };
    held(kit.knife.id).saturating_add(banked(kit.knife.id)) >= 1
        && held(kit.logs.id).saturating_add(banked(kit.logs.id)) >= 1
}

fn tick_kit_due(kit: &TickKit, stock: Stock<'_>) -> bool {
    let (Some(knife), Some(logs)) = (stock.held(kit.knife.id), stock.held(kit.logs.id)) else {
        return false;
    };
    if knife >= 1 && logs >= 1 {
        return false;
    }
    stock.bank.filter(|bank| bank.known()).is_none_or(|bank| {
        (knife >= 1 || bank.count(kit.knife.id).is_some_and(|count| count >= 1))
            && (logs >= 1 || bank.count(kit.logs.id).is_some_and(|count| count >= 1))
    })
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

fn wield_gate_met(prepared: &Prepared, tool_id: i32, stats: &[StatView]) -> bool {
    match prepared.settings.skill_kind() {
        Skill::Woodcutting => {
            static_wield_gate(api::gather_tools::AXES, &prepared.selected, tool_id, stats)
        }
        Skill::Mining => static_wield_gate(
            api::gather_tools::PICKAXES,
            &prepared.selected,
            tool_id,
            stats,
        ),
        Skill::Fishing => false,
    }
}
