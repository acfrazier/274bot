//! Best-owned legal equipment selection (`equip_best`).
//!
//! Scans the account's real [`Stock`] (worn + pack + optional known bank),
//! filters candidates against live base skill levels, completed quests, and
//! membership via the selected revision's [`WearRequirement`] / [`ItemCombatBonus`]
//! / [`RangedWeaponFact`] / [`WeaponStyleFact`] tables, and picks the strongest
//! legal setup per [`WornSlot`] while respecting locked and forbidden slots.

use crate::acquire::dag::QuestProgress;
use api::game_data::{
    GameItem, ItemCombatBonus, RangedAmmoFamily, RangedWeaponFact, SelectedGameData,
    WearRequirement,
};
use api::loadout::WornSlot;
use api::snapshot::StatView;
use api::stock::Stock;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
#[path = "gear_tests.rs"]
mod tests;

/// Combat style that guides weapon, ammo, and armour scoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GearStyle {
    Melee,
    Ranged,
    Magic,
    Unarmed,
}

/// Request for selecting the best legal owned gear per slot.
#[derive(Debug, Clone, Default)]
pub struct GearRequest {
    pub style: Option<GearStyle>,
    /// Slots pinned to a specific obj id (e.g. `LeftHand` -> Dragonfire shield).
    pub locked_slots: BTreeMap<WornSlot, i32>,
    /// Slots that must remain empty (e.g. Entrana / no-armour restrictions).
    pub forbid_slots: BTreeSet<WornSlot>,
    /// Whether known bank items may be withdrawn and equipped.
    pub include_bank: bool,
}

impl GearRequest {
    pub fn for_style(style: GearStyle) -> Self {
        Self {
            style: Some(style),
            include_bank: true,
            ..Self::default()
        }
    }

    pub fn with_locked(mut self, slot: WornSlot, obj_id: i32) -> Self {
        self.locked_slots.insert(slot, obj_id);
        self
    }

    pub fn effective_style(&self) -> GearStyle {
        self.style.unwrap_or(GearStyle::Melee)
    }
}

/// Live account facts used to evaluate wear legality.
#[derive(Clone, Copy)]
pub struct GearWorld<'a> {
    pub data: &'a SelectedGameData,
    pub stats: &'a [StatView],
    pub quests: Option<&'a dyn QuestProgress>,
    pub members: bool,
}

/// Resulting best-owned equipment plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GearPlan {
    /// Target item id per slot.
    pub desired: BTreeMap<WornSlot, i32>,
    /// Items currently only in bank that must be withdrawn (`(obj_id, qty)`).
    pub withdraw: Vec<(i32, i32)>,
    /// Items not currently worn that should be equipped once held.
    pub wear: Vec<i32>,
    /// Currently worn slots that must be unequipped (forbidden or displaced by 2H).
    pub unequip: Vec<WornSlot>,
    /// Locked slot items not owned anywhere in worn/pack/bank.
    pub missing_locked: Vec<(WornSlot, i32)>,
}

impl GearPlan {
    pub fn ready(&self) -> bool {
        self.missing_locked.is_empty()
    }

    pub fn is_noop(&self) -> bool {
        self.withdraw.is_empty() && self.wear.is_empty() && self.unequip.is_empty()
    }
}

/// Convert a content `wear_position` integer to a [`WornSlot`].
pub fn slot_from_wearpos(wearpos: i32) -> Option<WornSlot> {
    WornSlot::ALL
        .iter()
        .copied()
        .find(|slot| (*slot as i32) == wearpos)
}

/// Whether equipping `item` occupies `LeftHand` as a secondary slot (two-handed).
pub fn is_two_handed(item: &GameItem) -> bool {
    let lh = WornSlot::LeftHand as i32;
    item.wear_position_2 == lh || item.wear_position_3 == lh
}

pub(super) fn base_level(stats: &[StatView], skill: &str) -> i32 {
    stats
        .iter()
        .find(|row| row.name.eq_ignore_ascii_case(skill))
        .map_or(1, |row| row.base.max(1))
}

fn meets_wear_requirement(req: &WearRequirement, world: GearWorld<'_>) -> bool {
    if base_level(world.stats, "attack") < i32::from(req.attack)
        || base_level(world.stats, "defence") < i32::from(req.defence)
        || base_level(world.stats, "strength") < i32::from(req.strength)
        || base_level(world.stats, "ranged") < i32::from(req.ranged)
        || base_level(world.stats, "magic") < i32::from(req.magic)
    {
        return false;
    }
    let Some(varp) = req.quest_varp.as_deref() else {
        return true;
    };
    world.quests.and_then(|q| q.complete(varp)).unwrap_or(false)
}

fn meets_fallback_weapon_gates(obj_id: i32, world: GearWorld<'_>) -> bool {
    if let Some(tier) = world.data.melee_weapon_tier(obj_id) {
        if tier.quest_gated && world.data.wear_requirement(obj_id).is_none() {
            return false;
        }
        if base_level(world.stats, "attack") < i32::from(tier.tier)
            || base_level(world.stats, "strength") < i32::from(tier.strength)
        {
            return false;
        }
    }
    if let Some(rw) = world
        .data
        .ranged_weapons()
        .iter()
        .find(|row| row.obj_id == obj_id)
    {
        if base_level(world.stats, "ranged") < i32::from(rw.levelrequire) {
            return false;
        }
    }
    true
}

/// Whether the account can legally equip `item` right now.
pub fn can_wear(item: &GameItem, world: GearWorld<'_>) -> bool {
    if item.certificate_template != -1 || item.stack_variant {
        return false;
    }
    if item.members && !world.members {
        return false;
    }
    if slot_from_wearpos(item.wear_position).is_none() {
        return false;
    }
    if let Some(req) = world.data.wear_requirement(item.id) {
        if !meets_wear_requirement(req, world) {
            return false;
        }
    }
    meets_fallback_weapon_gates(item.id, world)
}

fn defence_sum(bonus: ItemCombatBonus) -> i32 {
    i32::from(bonus.stabdefence)
        + i32::from(bonus.slashdefence)
        + i32::from(bonus.crushdefence)
        + i32::from(bonus.rangedefence)
        + i32::from(bonus.magicdefence) / 2
}

fn best_melee_attack(bonus: ItemCombatBonus) -> i32 {
    i32::from(bonus.stabattack)
        .max(i32::from(bonus.slashattack))
        .max(i32::from(bonus.crushattack))
}

fn weapon_attack_rate(data: &SelectedGameData, obj_id: i32) -> i32 {
    data.weapon_styles()
        .iter()
        .find(|row| row.obj_id == obj_id && row.attackrate > 0)
        .map_or(4, |row| i32::from(row.attackrate))
}

/// Score a wearable item for `slot` under `style`. Higher is better.
pub fn score_item(data: &SelectedGameData, slot: WornSlot, style: GearStyle, obj_id: i32) -> i32 {
    let Some(bonus) = data.item_combat_bonus(obj_id) else {
        return 0;
    };
    if slot == WornSlot::RightHand {
        return score_weapon(data, style, obj_id, bonus);
    }
    match style {
        GearStyle::Melee | GearStyle::Unarmed => {
            bonus.strengthbonus * 12 + best_melee_attack(bonus) * 4 + defence_sum(bonus)
        }
        GearStyle::Ranged => {
            i32::from(bonus.rangeattack) * 12 + bonus.rangebonus * 10 + defence_sum(bonus)
        }
        GearStyle::Magic => i32::from(bonus.magicattack) * 14 + defence_sum(bonus),
    }
}

fn score_weapon(
    data: &SelectedGameData,
    style: GearStyle,
    obj_id: i32,
    bonus: ItemCombatBonus,
) -> i32 {
    let rate = weapon_attack_rate(data, obj_id).max(2);
    match style {
        GearStyle::Melee => {
            let raw = bonus.strengthbonus * 14 + best_melee_attack(bonus) * 6;
            (raw * 4) / rate + defence_sum(bonus)
        }
        GearStyle::Ranged => {
            let raw = i32::from(bonus.rangeattack) * 12 + bonus.rangebonus * 12;
            (raw * 4) / rate
        }
        GearStyle::Magic => {
            let is_staff = data.staves().iter().any(|s| s.id == obj_id);
            i32::from(bonus.magicattack) * 16 + if is_staff { 120 } else { 0 }
        }
        GearStyle::Unarmed => i32::MIN / 2,
    }
}

fn owned_item_ids(stock: &Stock<'_>, include_bank: bool) -> BTreeMap<i32, i32> {
    let mut owned: BTreeMap<i32, i32> = BTreeMap::new();
    for rows in [stock.worn, stock.pack].into_iter().flatten() {
        for row in rows.iter().filter(|row| row.count > 0) {
            let entry = owned.entry(row.def.id).or_insert(0_i32);
            *entry = (*entry).saturating_add(row.count);
        }
    }
    if include_bank {
        if let Some(bank) = stock.bank.filter(|b| b.known()) {
            for &(id, count) in bank.rows() {
                if count > 0 {
                    let entry = owned.entry(id).or_insert(0_i32);
                    *entry = (*entry).saturating_add(count);
                }
            }
        }
    }
    owned
}

fn worn_by_slot(stock: &Stock<'_>) -> BTreeMap<WornSlot, i32> {
    let mut map = BTreeMap::new();
    let Some(rows) = stock.worn else {
        return map;
    };
    for row in rows.iter().filter(|row| row.count > 0) {
        if let Some(slot) = slot_from_wearpos(row.slot) {
            map.insert(slot, row.def.id);
        }
    }
    map
}

fn best_ammo_for(
    weapon: RangedWeaponFact,
    owned: &BTreeMap<i32, i32>,
    world: GearWorld<'_>,
) -> Option<(i32, i32)> {
    if weapon.ammo_family == RangedAmmoFamily::Thrown {
        let s = score_item(
            world.data,
            WornSlot::RightHand,
            GearStyle::Ranged,
            weapon.obj_id,
        );
        return Some((weapon.obj_id, s));
    }
    let mut best: Option<(i32, i32)> = None;
    for ammo in world.data.ranged_ammo() {
        if ammo.family != weapon.ammo_family
            || ammo.levelrequire > weapon.levelrequire
            || !owned.contains_key(&ammo.obj_id)
        {
            continue;
        }
        let Some(item) = world.data.item_by_id(ammo.obj_id) else {
            continue;
        };
        if !can_wear(item, world) {
            continue;
        }
        let score = world
            .data
            .item_combat_bonus(ammo.obj_id)
            .map_or(i32::from(ammo.levelrequire), |b| b.rangebonus * 12);
        if best.is_none_or(|(_, prev)| score > prev) {
            best = Some((ammo.obj_id, score));
        }
    }
    best
}

fn select_ranged_pair(
    owned: &BTreeMap<i32, i32>,
    world: GearWorld<'_>,
    allow_two_handed: bool,
) -> Option<(i32, Option<i32>)> {
    let mut best: Option<(i32, i32, Option<i32>)> = None;
    for &rw in world.data.ranged_weapons() {
        if !owned.contains_key(&rw.obj_id) {
            continue;
        }
        let Some(item) = world.data.item_by_id(rw.obj_id) else {
            continue;
        };
        if !can_wear(item, world) || (!allow_two_handed && is_two_handed(item)) {
            continue;
        }
        let Some((ammo_id, ammo_score)) = best_ammo_for(rw, owned, world) else {
            continue;
        };
        let total = score_item(
            world.data,
            WornSlot::RightHand,
            GearStyle::Ranged,
            rw.obj_id,
        ) + ammo_score;
        let quiver = (rw.ammo_family != RangedAmmoFamily::Thrown).then_some(ammo_id);
        if best.is_none_or(|(prev, _, _)| total > prev) {
            best = Some((total, rw.obj_id, quiver));
        }
    }
    best.map(|(_, wep, quiver)| (wep, quiver))
}

fn hurts_style(data: &SelectedGameData, style: GearStyle, obj_id: i32) -> bool {
    let Some(bonus) = data.item_combat_bonus(obj_id) else {
        return false;
    };
    match style {
        GearStyle::Magic => bonus.magicattack < 0,
        GearStyle::Ranged => bonus.rangeattack < 0,
        GearStyle::Melee | GearStyle::Unarmed => false,
    }
}

fn pick_best_for_slot(
    slot: WornSlot,
    style: GearStyle,
    owned: &BTreeMap<i32, i32>,
    world: GearWorld<'_>,
    allow_two_handed: bool,
) -> Option<(i32, i32)> {
    let mut best: Option<(i32, i32)> = None;
    for &id in owned.keys() {
        let Some(item) = world.data.item_by_id(id) else {
            continue;
        };
        if slot_from_wearpos(item.wear_position) != Some(slot) || !can_wear(item, world) {
            continue;
        }
        if slot == WornSlot::RightHand
            && ((!allow_two_handed && is_two_handed(item))
                || !matches_weapon_style(world.data, style, id))
        {
            continue;
        }
        if slot != WornSlot::RightHand && hurts_style(world.data, style, id) {
            continue;
        }
        let score = score_item(world.data, slot, style, id);
        if score <= 0 && slot != WornSlot::RightHand {
            continue;
        }
        if best.is_none_or(|(_, prev)| score > prev) {
            best = Some((id, score));
        }
    }
    best
}

fn matches_weapon_style(data: &SelectedGameData, style: GearStyle, obj_id: i32) -> bool {
    match style {
        GearStyle::Unarmed => false,
        GearStyle::Ranged => data.ranged_weapons().iter().any(|r| r.obj_id == obj_id),
        GearStyle::Magic => {
            data.staves().iter().any(|s| s.id == obj_id)
                || data
                    .item_combat_bonus(obj_id)
                    .is_some_and(|b| b.magicattack > 0)
        }
        GearStyle::Melee => !data.ranged_weapons().iter().any(|r| r.obj_id == obj_id),
    }
}

fn choose_ranged_hands(
    request: &GearRequest,
    owned: &BTreeMap<i32, i32>,
    world: GearWorld<'_>,
    allow_2h: bool,
    desired: &mut BTreeMap<WornSlot, i32>,
) {
    let Some((wep, quiver)) = select_ranged_pair(owned, world, allow_2h) else {
        return;
    };
    desired.insert(WornSlot::RightHand, wep);
    let Some(ammo) = quiver else {
        return;
    };
    if !request.locked_slots.contains_key(&WornSlot::Quiver)
        && !request.forbid_slots.contains(&WornSlot::Quiver)
    {
        desired.insert(WornSlot::Quiver, ammo);
    }
}

fn choose_melee_or_magic_hands(
    style: GearStyle,
    owned: &BTreeMap<i32, i32>,
    world: GearWorld<'_>,
    allow_lh: bool,
    desired: &mut BTreeMap<WornSlot, i32>,
) {
    let best_1h = pick_best_for_slot(WornSlot::RightHand, style, owned, world, false);
    let best_sh = allow_lh
        .then(|| pick_best_for_slot(WornSlot::LeftHand, style, owned, world, false))
        .flatten();
    let best_2h = allow_lh
        .then(|| pick_best_for_slot(WornSlot::RightHand, style, owned, world, true))
        .flatten();
    let combo_1h = best_1h.map_or(0, |(_, s)| s) + best_sh.map_or(0, |(_, s)| s);
    if let Some((wep_2h, s_2h)) = best_2h.filter(|(id, _)| is_two_handed_id(world.data, *id)) {
        if s_2h > combo_1h {
            desired.insert(WornSlot::RightHand, wep_2h);
            return;
        }
    }
    if let Some((wep, _)) = best_1h {
        desired.insert(WornSlot::RightHand, wep);
    }
    if let Some((sh, _)) = best_sh {
        desired.insert(WornSlot::LeftHand, sh);
    }
}

fn is_two_handed_id(data: &SelectedGameData, id: i32) -> bool {
    data.item_by_id(id).is_some_and(is_two_handed)
}

fn choose_hands(
    request: &GearRequest,
    owned: &BTreeMap<i32, i32>,
    world: GearWorld<'_>,
    desired: &mut BTreeMap<WornSlot, i32>,
) {
    let style = request.effective_style();
    let rh_open = !request.locked_slots.contains_key(&WornSlot::RightHand)
        && !request.forbid_slots.contains(&WornSlot::RightHand);
    let lh_open = !request.locked_slots.contains_key(&WornSlot::LeftHand)
        && !request.forbid_slots.contains(&WornSlot::LeftHand);

    if rh_open {
        match style {
            GearStyle::Ranged => choose_ranged_hands(request, owned, world, lh_open, desired),
            GearStyle::Unarmed => {}
            GearStyle::Melee | GearStyle::Magic => {
                choose_melee_or_magic_hands(style, owned, world, lh_open, desired);
            }
        }
    }
    let rh_is_2h = desired
        .get(&WornSlot::RightHand)
        .is_some_and(|id| is_two_handed_id(world.data, *id));
    if lh_open && !rh_is_2h && !desired.contains_key(&WornSlot::LeftHand) {
        if let Some((sh, _)) = pick_best_for_slot(WornSlot::LeftHand, style, owned, world, false) {
            desired.insert(WornSlot::LeftHand, sh);
        }
    }
}

/// Plan the best-owned legal equipment setup across all 11 worn slots.
pub fn plan_best_gear(request: &GearRequest, stock: &Stock<'_>, world: GearWorld<'_>) -> GearPlan {
    let owned = owned_item_ids(stock, request.include_bank);
    let current = worn_by_slot(stock);
    let mut plan = GearPlan::default();

    for (&slot, &id) in &request.locked_slots {
        if owned.contains_key(&id)
            && world
                .data
                .item_by_id(id)
                .is_some_and(|i| can_wear(i, world))
        {
            plan.desired.insert(slot, id);
        } else {
            plan.missing_locked.push((slot, id));
        }
    }

    choose_hands(request, &owned, world, &mut plan.desired);
    let style = request.effective_style();
    for slot in WornSlot::ALL {
        if matches!(
            slot,
            WornSlot::RightHand | WornSlot::LeftHand | WornSlot::Quiver
        ) || request.locked_slots.contains_key(&slot)
            || request.forbid_slots.contains(&slot)
        {
            continue;
        }
        if let Some((id, _)) = pick_best_for_slot(slot, style, &owned, world, false) {
            plan.desired.insert(slot, id);
        }
    }

    populate_transfers(request, stock, &current, world, &mut plan);
    plan
}

fn populate_transfers(
    request: &GearRequest,
    stock: &Stock<'_>,
    current: &BTreeMap<WornSlot, i32>,
    world: GearWorld<'_>,
    plan: &mut GearPlan,
) {
    for &slot in &request.forbid_slots {
        if current.contains_key(&slot) {
            plan.unequip.push(slot);
        }
    }
    let style = request.effective_style();
    for (&slot, &worn_id) in current {
        if request.locked_slots.contains_key(&slot)
            || plan.desired.contains_key(&slot)
            || plan.unequip.contains(&slot)
        {
            continue;
        }
        let wrong_weapon = slot == WornSlot::RightHand
            && matches!(style, GearStyle::Magic | GearStyle::Ranged)
            && !matches_weapon_style(world.data, style, worn_id);
        if wrong_weapon || hurts_style(world.data, style, worn_id) {
            plan.unequip.push(slot);
        }
    }
    let rh_is_2h = plan
        .desired
        .get(&WornSlot::RightHand)
        .is_some_and(|id| is_two_handed_id(world.data, *id));
    if rh_is_2h
        && current.contains_key(&WornSlot::LeftHand)
        && !plan.unequip.contains(&WornSlot::LeftHand)
    {
        plan.unequip.push(WornSlot::LeftHand);
    }

    for (&slot, &id) in &plan.desired {
        if current.get(&slot) == Some(&id) {
            continue;
        }
        let carried = stock.carried(id).unwrap_or(0);
        if carried <= 0 {
            let qty = if slot == WornSlot::Quiver {
                stock.banked(id).unwrap_or(1).max(1)
            } else {
                1
            };
            plan.withdraw.push((id, qty));
        }
        plan.wear.push(id);
    }
}
