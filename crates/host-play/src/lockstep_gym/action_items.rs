//! Content-derived item, potion, prayer, teleport, and target-sorting helpers shared by the
//! `Obs2196` observation encoder and the `MultiDiscrete([18, 5, 7, 5, 16])` action decoder.

use api::game_data::{SpecialWeaponFact, TeleportSpell};
use api::selected::Truth;
use api::snapshot::{
    ActorKind, ActorTargetView, GameSnapshot, ItemView, NpcView, PlayerView, WorldTile,
};
use api::spell_requirements::{stands_in, RIGHT_HAND_SLOT};
use script::combat::tables::{FoodFact, PotionKind, StyleMask};
use script::combat::CombatTables;

/// Discrete semantic item class written into `obs_i32[0..28]` (`0..=15`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ItemSemanticClass {
    /// Empty backpack slot (`0`).
    Empty = 0,
    /// Standard 2-tick food (`consume.rs2:123-126`, `eat_delay_arg == Some(2)`).
    StandardFood = 1,
    /// Delay-bypass combo food (`consume.rs2:4,38`, `eat_delay_arg.is_none()`, e.g. karambwan).
    ComboFood = 2,
    /// Prayer restore potion (`potion_prayerrestore`).
    PrayerPotion = 3,
    /// Combat stat boost potion (super attack/strength/defence, ranging, magic).
    BoostPotion = 4,
    /// Cure or protection potion (antipoison, super antipoison, antifire).
    CurePotion = 5,
    /// Wearable/held teleport item (charged Amulet of glory `(1)..(4)`).
    TeleportItem = 6,
    /// Non-special melee weapon.
    MeleeWeapon = 7,
    /// Non-special ranged weapon.
    RangedWeapon = 8,
    /// Magic staff or wand weapon.
    MagicWeapon = 9,
    /// Special-attack weapon (`param=specwep,^true`).
    SpecWeapon = 10,
    /// Left-hand shield (`wearpos == lefthand`).
    Shield = 11,
    /// Torso/legs/helm armour.
    BodyArmour = 12,
    /// Ranged ammunition (arrows, bolts, thrown, javelins).
    Ammo = 13,
    /// Spellcasting rune.
    Rune = 14,
    /// Other miscellaneous item.
    Other = 15,
}

const POTION_KINDS: [PotionKind; 9] = [
    PotionKind::Prayer,
    PotionKind::SuperAttack,
    PotionKind::SuperStrength,
    PotionKind::SuperDefence,
    PotionKind::Ranging,
    PotionKind::Magic,
    PotionKind::Antifire,
    PotionKind::Antipoison,
    PotionKind::SuperAntipoison,
];

const ESCAPE_TELEPORT_ROWS: [&str; 3] = [
    "magic_spell_teleport_varrock",
    "magic_spell_teleport_lumbridge",
    "magic_spell_teleport_falador",
];

/// Return `(PotionKind, doses)` (`1..=4`) when `obj_id` belongs to a known combat potion family.
pub(crate) fn potion_doses_of(tables: &CombatTables, obj_id: i32) -> Option<(PotionKind, u8)> {
    for kind in POTION_KINDS {
        let Some(family) = tables.potion(kind) else {
            continue;
        };
        for dose in family.doses.iter().flatten() {
            if dose.id == obj_id {
                return Some((kind, dose.doses));
            }
        }
    }
    None
}

/// True when `obj_id` is a charged Amulet of glory (`amuletofglory1..4`, `1706..=1712`).
pub(crate) fn is_charged_glory(tables: &CombatTables, obj_id: i32) -> bool {
    let Some(item) = tables.selected().item_by_id(obj_id) else {
        return false;
    };
    if let Some(alias) = item.alias.as_deref() {
        if matches!(
            alias,
            "amulet_of_glory_1"
                | "amulet_of_glory_2"
                | "amulet_of_glory_3"
                | "amulet_of_glory_4"
                | "amuletofglory1"
                | "amuletofglory2"
                | "amuletofglory3"
                | "amuletofglory4"
        ) {
            return true;
        }
    }
    item.name.as_deref().is_some_and(|name| {
        name.starts_with("Amulet of glory(") && !name.starts_with("Amulet of glory(0)")
    })
}

fn is_spell_rune(tables: &CombatTables, obj_id: i32) -> bool {
    let selected = tables.selected();
    selected
        .teleports()
        .iter()
        .flat_map(|t| t.runes.iter())
        .any(|r| r.id == obj_id)
        || selected
            .spells()
            .iter()
            .flat_map(|s| s.runes.iter())
            .any(|r| r.id == obj_id)
        || selected
            .utility_spells()
            .iter()
            .flat_map(|u| u.runes.iter())
            .any(|r| r.id == obj_id)
}

/// Classify `obj_id` into one of the 16 discrete [`ItemSemanticClass`] tokens (`0..=15`).
pub(crate) fn classify_item(tables: &CombatTables, obj_id: i32) -> ItemSemanticClass {
    if obj_id < 0 {
        return ItemSemanticClass::Empty;
    }
    if let Some(food) = tables.food(obj_id) {
        return if food.eat_delay_arg.is_none() {
            ItemSemanticClass::ComboFood
        } else {
            ItemSemanticClass::StandardFood
        };
    }
    if let Some((kind, _)) = potion_doses_of(tables, obj_id) {
        return classify_potion_kind(kind);
    }
    if is_charged_glory(tables, obj_id) {
        return ItemSemanticClass::TeleportItem;
    }
    classify_equipment_or_ammo(tables, obj_id)
}

fn classify_potion_kind(kind: PotionKind) -> ItemSemanticClass {
    match kind {
        PotionKind::Prayer => ItemSemanticClass::PrayerPotion,
        PotionKind::Antipoison | PotionKind::SuperAntipoison | PotionKind::Antifire => {
            ItemSemanticClass::CurePotion
        }
        PotionKind::SuperAttack
        | PotionKind::SuperStrength
        | PotionKind::SuperDefence
        | PotionKind::Ranging
        | PotionKind::Magic => ItemSemanticClass::BoostPotion,
    }
}

fn classify_equipment_or_ammo(tables: &CombatTables, obj_id: i32) -> ItemSemanticClass {
    let selected = tables.selected();
    if selected.special_weapon(obj_id).is_some() {
        return ItemSemanticClass::SpecWeapon;
    }
    if let Some(ws) = tables.weapon_style(obj_id) {
        return classify_weapon_style(ws.style);
    }
    if selected.ranged_ammo().iter().any(|a| a.obj_id == obj_id) {
        return ItemSemanticClass::Ammo;
    }
    classify_armour_or_rune(tables, obj_id)
}

fn classify_armour_or_rune(tables: &CombatTables, obj_id: i32) -> ItemSemanticClass {
    let slot = tables
        .selected()
        .item_by_id(obj_id)
        .and_then(|it| it.loadout_slot());
    match slot {
        Some("lefthand") => ItemSemanticClass::Shield,
        Some("torso" | "legs" | "head") => ItemSemanticClass::BodyArmour,
        _ if is_spell_rune(tables, obj_id) => ItemSemanticClass::Rune,
        _ => ItemSemanticClass::Other,
    }
}

fn classify_weapon_style(style_bits: u8) -> ItemSemanticClass {
    if style_bits & StyleMask::RANGED.bits() != 0 {
        ItemSemanticClass::RangedWeapon
    } else if style_bits & StyleMask::MAGIC.bits() != 0 {
        ItemSemanticClass::MagicWeapon
    } else {
        ItemSemanticClass::MeleeWeapon
    }
}

/// Highest-heal standard food row in `snapshot.inventory()` (ties broken by lowest slot).
pub(crate) fn best_standard_food<'a>(
    snapshot: &'a GameSnapshot,
    tables: &'a CombatTables,
) -> Option<(&'a ItemView, &'a FoodFact)> {
    snapshot
        .inventory()
        .iter()
        .filter_map(|item| {
            let food = tables.food(item.def.id)?;
            (food.eat_delay_arg.is_some() && food.heal > 0).then_some((item, food))
        })
        .max_by_key(|(item, food)| (food.heal, -item.slot))
}

/// First delay-bypass combo food row (`karambwan`, `eat_delay_arg.is_none()`) in `inventory()`.
pub(crate) fn first_combo_food<'a>(
    snapshot: &'a GameSnapshot,
    tables: &'a CombatTables,
) -> Option<(&'a ItemView, &'a FoodFact)> {
    snapshot.inventory().iter().find_map(|item| {
        let food = tables.food(item.def.id)?;
        food.eat_delay_arg.is_none().then_some((item, food))
    })
}

/// First Prayer restore potion row in `snapshot.inventory()`.
pub(crate) fn first_prayer_potion<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
) -> Option<&'a ItemView> {
    snapshot
        .inventory()
        .iter()
        .find(|item| is_prayer_potion(tables, item.def.id))
}

fn is_prayer_potion(tables: &CombatTables, obj_id: i32) -> bool {
    matches!(
        potion_doses_of(tables, obj_id),
        Some((PotionKind::Prayer, _))
    )
}

/// First cure or stat-boost potion row in `snapshot.inventory()` (prioritizing antipoison when
/// poisoned, then unboosted combat skills, then any remaining non-prayer potion).
pub(crate) fn first_cure_or_boost_potion<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
) -> Option<&'a ItemView> {
    if player_is_poisoned(snapshot) {
        if let Some(cure) = snapshot
            .inventory()
            .iter()
            .find(|item| is_antipoison_potion(tables, item.def.id))
        {
            return Some(cure);
        }
    }
    if let Some(unboosted) = snapshot
        .inventory()
        .iter()
        .find(|item| potion_targets_unboosted_stat(snapshot, tables, item.def.id))
    {
        return Some(unboosted);
    }
    snapshot
        .inventory()
        .iter()
        .find(|item| is_non_prayer_potion(tables, item.def.id))
}

fn player_is_poisoned(snapshot: &GameSnapshot) -> bool {
    if varp_value(snapshot, 102) > 0 {
        return true;
    }
    let Some(hm) = snapshot.hitmarks() else {
        return false;
    };
    // CLIENT: `vendor/fr-client-rust` `client_entity.rs:437` stamps fresh hitmarks at
    // `loop_cycle + 70` (`30` cycles/tick), avoiding double-dosing on lingering splats.
    hm.marks
        .iter()
        .any(|m| m.value > 0 && m.kind == 2 && m.cycle >= hm.loop_cycle + 70)
}

fn potion_targets_unboosted_stat(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    obj_id: i32,
) -> bool {
    let Some((kind, _)) = potion_doses_of(tables, obj_id) else {
        return false;
    };
    let stat_idx = match kind {
        PotionKind::SuperAttack => 0,
        PotionKind::SuperDefence => 1,
        PotionKind::SuperStrength => 2,
        PotionKind::Ranging => 4,
        PotionKind::Magic => 6,
        _ => return false,
    };
    stat_effective(snapshot, stat_idx) <= stat_base(snapshot, stat_idx)
}

fn is_antipoison_potion(tables: &CombatTables, obj_id: i32) -> bool {
    matches!(
        potion_doses_of(tables, obj_id),
        Some((PotionKind::Antipoison | PotionKind::SuperAntipoison, _))
    )
}

fn is_non_prayer_potion(tables: &CombatTables, obj_id: i32) -> bool {
    matches!(potion_doses_of(tables, obj_id), Some((kind, _)) if kind != PotionKind::Prayer)
}

/// Best non-spec (or fallback melee) primary weapon switch in `snapshot.inventory()`.
pub(crate) fn best_melee_switch<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
) -> Option<&'a ItemView> {
    snapshot
        .inventory()
        .iter()
        .filter(|item| is_melee_weapon(tables, item.def.id))
        .max_by_key(|item| melee_switch_rank(tables, item))
}

fn is_melee_weapon(tables: &CombatTables, obj_id: i32) -> bool {
    let Some(ws) = tables.weapon_style(obj_id) else {
        return false;
    };
    ws.style & StyleMask::MELEE.bits() != 0
}

fn melee_switch_rank(tables: &CombatTables, item: &ItemView) -> (i32, i32, i32) {
    let non_spec = i32::from(tables.selected().special_weapon(item.def.id).is_none());
    let tier = match tables.melee_weapon_tier(item.def.id) {
        Some(t) => i32::from(t.tier),
        None => 0,
    };
    (non_spec, tier, -item.slot)
}

/// First ranged weapon switch in `snapshot.inventory()`.
pub(crate) fn best_ranged_switch<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
) -> Option<&'a ItemView> {
    snapshot
        .inventory()
        .iter()
        .find(|item| is_ranged_weapon(tables, item.def.id))
}

fn is_ranged_weapon(tables: &CombatTables, obj_id: i32) -> bool {
    let Some(ws) = tables.weapon_style(obj_id) else {
        return false;
    };
    ws.style & StyleMask::RANGED.bits() != 0
}

/// Highest-priority special-attack weapon switch in `snapshot.inventory()`, preferring affordable
/// melee special weapons (e.g. Dragon mace / DDS) ahead of ranged bows (e.g. Magic shortbow).
pub(crate) fn best_spec_switch<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
) -> Option<(&'a ItemView, SpecialWeaponFact)> {
    let sa_energy = varp_value(snapshot, 300);
    let selected = tables.selected();
    snapshot
        .inventory()
        .iter()
        .filter_map(|item| Some((item, selected.special_weapon(item.def.id)?)))
        .max_by_key(|(item, sp)| {
            let affordable = sa_energy >= i32::from(sp.energy);
            let is_melee = (sp.style & StyleMask::MELEE.bits()) != 0;
            (affordable, is_melee, -item.slot)
        })
}

/// Backpack special-weapon switch to equip on `equip_op == 4`, returning `None` when `current_rhand`
/// is already an affordable unarmed melee special weapon so consecutive specs re-arm in place.
pub(crate) fn select_inventory_spec_switch<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
    current_rhand: Option<i32>,
) -> Option<(&'a ItemView, SpecialWeaponFact)> {
    let sa_energy = varp_value(snapshot, 300);
    let selected = tables.selected();
    let worn_melee_ready = varp_value(snapshot, 301) == 0
        && current_rhand
            .and_then(|id| selected.special_weapon(id))
            .is_some_and(|sp| {
                (sp.style & StyleMask::MELEE.bits()) != 0 && sa_energy >= i32::from(sp.energy)
            });
    if worn_melee_ready {
        return None;
    }
    best_spec_switch(snapshot, tables).filter(|(_, sp)| sa_energy >= i32::from(sp.energy))
}

/// Charged Amulet of glory in worn equipment or backpack (`(item, is_worn)`).
pub(crate) fn first_charged_glory<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
) -> Option<&'a ItemView> {
    snapshot
        .equipment()
        .iter()
        .chain(snapshot.inventory().iter())
        .find(|item| is_charged_glory(tables, item.def.id))
}

/// First castable standard escape teleport (`Varrock`, `Lumbridge`, or `Falador`) given current
/// Magic level, worn right-hand staff, and held runes.
pub(crate) fn available_escape_teleport<'a>(
    snapshot: &GameSnapshot,
    tables: &'a CombatTables,
) -> Option<&'a TeleportSpell> {
    let magic_eff = stat_effective(snapshot, 6);
    let members = if snapshot.world().members {
        Truth::True
    } else {
        Truth::False
    };
    let right_hand = worn_obj_at_slot(snapshot, RIGHT_HAND_SLOT);
    let selected = tables.selected();
    for source_row in ESCAPE_TELEPORT_ROWS {
        let Some(spell) = selected
            .teleports()
            .iter()
            .find(|row| row.source_row == source_row)
        else {
            continue;
        };
        if spell_castable(snapshot, selected, spell, magic_eff, right_hand, members) {
            return Some(spell);
        }
    }
    None
}

fn spell_castable(
    snapshot: &GameSnapshot,
    selected: &api::game_data::SelectedGameData,
    spell: &TeleportSpell,
    magic_eff: i32,
    right_hand: Option<i32>,
    members: Truth,
) -> bool {
    if !spell.available() || magic_eff < spell.level {
        return false;
    }
    if spell.members && members != Truth::True {
        return false;
    }
    spell
        .runes
        .iter()
        .all(|rune| rune_satisfied(snapshot, selected, rune, right_hand, members))
}

pub(crate) fn rune_satisfied(
    snapshot: &GameSnapshot,
    selected: &api::game_data::SelectedGameData,
    rune: &api::game_data::SpellRune,
    right_hand: Option<i32>,
    members: Truth,
) -> bool {
    let staff_covers = match right_hand {
        Some(staff) => stands_in(selected, staff, rune.id, members),
        None => false,
    };
    staff_covers || snapshot.inv_count(rune.id) >= rune.count
}

/// Read varp `index` from `snapshot.varps()` (`0` when unset).
pub(crate) fn varp_value(snapshot: &GameSnapshot, index: i32) -> i32 {
    snapshot
        .varps()
        .iter()
        .find(|v| v.index == index)
        .map_or(0, |v| v.value)
}

/// Read effective level of skill `stat_idx` (`0` when absent).
pub(crate) fn stat_effective(snapshot: &GameSnapshot, stat_idx: i32) -> i32 {
    snapshot
        .stats()
        .iter()
        .find(|s| s.index == stat_idx)
        .map_or(0, |s| s.effective)
}

/// Read base level of skill `stat_idx` (`0` when absent).
pub(crate) fn stat_base(snapshot: &GameSnapshot, stat_idx: i32) -> i32 {
    snapshot
        .stats()
        .iter()
        .find(|s| s.index == stat_idx)
        .map_or(0, |s| s.base)
}

/// Return equipped object ID in `wear_slot` (`3` right hand, `5` left hand/shield).
pub(crate) fn worn_obj_at_slot(snapshot: &GameSnapshot, wear_slot: i32) -> Option<i32> {
    snapshot
        .equipment()
        .iter()
        .find(|it| it.slot == wear_slot && it.def.id >= 0)
        .map(|it| it.def.id)
        .or_else(|| {
            if wear_slot == RIGHT_HAND_SLOT {
                snapshot.local_player()?.player.weapon
            } else {
                None
            }
        })
}

/// Chebyshev distance between two world tiles on the horizontal plane.
pub(crate) fn cheb_dist(a: WorldTile, b: WorldTile) -> i32 {
    (a.x - b.x).abs().max((a.z - b.z).abs())
}

/// Nearest 4 remote players sorted deterministically by `(cheb_dist, player.index)`.
pub(crate) fn sorted_nearby_players(snapshot: &GameSnapshot) -> Vec<&PlayerView> {
    let here = snapshot
        .tile()
        .map_or(WorldTile::new(0, 0, 0), |(x, z, l)| WorldTile::new(x, z, l));
    let mut players: Vec<&PlayerView> = snapshot
        .players()
        .iter()
        .filter(|p| p.network.level == here.level)
        .collect();
    players.sort_by_key(|p| (cheb_dist(here, p.network), p.index));
    players.truncate(4);
    players
}

/// Top 6 nearby NPCs sorted deterministically by boss/threat priority:
/// `(!attackable, !(size >= 4), !targeting_me, footprint_cheb_dist, npc.index)`.
pub(crate) fn sorted_nearby_npcs<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
) -> Vec<&'a NpcView> {
    let here = snapshot
        .tile()
        .map_or(WorldTile::new(0, 0, 0), |(x, z, l)| WorldTile::new(x, z, l));
    let self_target = snapshot.local_player().map(|lp| ActorTargetView {
        kind: ActorKind::Player,
        index: lp.player.index,
    });
    let mut npcs: Vec<&NpcView> = snapshot
        .npcs()
        .iter()
        .filter(|n| n.network.level == here.level)
        .collect();
    npcs.sort_by_key(|n| npc_threat_key(n, here, self_target, tables));
    npcs.truncate(6);
    npcs
}

fn npc_threat_key(
    npc: &NpcView,
    here: WorldTile,
    self_target: Option<ActorTargetView>,
    tables: &CombatTables,
) -> (bool, bool, bool, i32, usize) {
    let attackable = npc_is_attackable(npc, tables);
    let is_boss = npc.size >= 4;
    let targeting_me = self_target.is_some() && npc.target == self_target;
    let dist = npc_footprint_cheb_dist(here, npc.network, npc.size);
    (!attackable, !is_boss, !targeting_me, dist, npc.index)
}

fn npc_footprint_cheb_dist(here: WorldTile, sw: WorldTile, size: i32) -> i32 {
    let span = size.max(1) - 1;
    let nearest_x = here.x.clamp(sw.x, sw.x + span);
    let nearest_z = here.z.clamp(sw.z, sw.z + span);
    (here.x - nearest_x).abs().max((here.z - nearest_z).abs())
}

/// True when `npc` exposes an `"Attack"` action in either its live snapshot actions or `CombatTables`.
pub(crate) fn npc_is_attackable(npc: &NpcView, tables: &CombatTables) -> bool {
    let action_attack = npc
        .actions
        .iter()
        .flatten()
        .any(|a| a.eq_ignore_ascii_case("Attack"));
    action_attack
        || npc
            .r#type
            .and_then(|t| i32::try_from(t).ok())
            .is_some_and(|id| tables.npc_attackable(id))
}
