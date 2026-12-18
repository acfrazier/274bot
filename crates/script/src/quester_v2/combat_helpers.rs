//! Pure helper routines for Quester v2 combat steps.

use super::exec_lookup::find_nearest_ground;
use crate::combat::Style;
use crate::interact::InteractReq;
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::sync::Arc;

pub(super) fn infer_combat_style(snapshot: &SnapshotView<'_>) -> Style {
    let rhand = match snapshot.equipment() {
        Some(w) => w.value.iter().find(|r| r.slot == 3 && r.count > 0),
        None => None,
    };
    if let Some(item) = rhand {
        let name = item.def.name.as_deref().unwrap_or("").to_ascii_lowercase();
        if name.contains("staff") || name.contains("wand") {
            return Style::Mage;
        }
        if name.contains("bow")
            || name.contains("knife")
            || name.contains("dart")
            || name.contains("thrownaxe")
            || name.contains("javelin")
        {
            return Style::Ranged;
        }
        return Style::Melee;
    }
    if has_combat_runes(snapshot) {
        Style::Mage
    } else {
        Style::Melee
    }
}

fn has_combat_runes(snapshot: &SnapshotView<'_>) -> bool {
    const CAST_RUNES: [i32; 4] = [558, 562, 560, 565];
    let Some(inv) = snapshot.inventory() else {
        return false;
    };
    inv.value
        .iter()
        .any(|r| r.count > 0 && CAST_RUNES.contains(&r.def.id))
}

pub(super) fn saw_fight_finished_chat(snapshot: &SnapshotView<'_>, since_seq: i32) -> bool {
    let Some(lines) = snapshot.chat_lines(since_seq) else {
        return false;
    };
    let matched = lines.value.iter().any(|r| {
        let lower = r.text.to_ascii_lowercase();
        lower.contains("don't need to fight him again") || lower.contains("already defeated")
    });
    matched
}

pub(super) fn has_npc_type(snapshot: &SnapshotView<'_>, want: i32) -> bool {
    let Some(npcs) = snapshot.npcs() else {
        return false;
    };
    let Ok(want_usize) = usize::try_from(want) else {
        return false;
    };
    npcs.value.iter().any(|n| n.r#type == Some(want_usize))
}

pub(super) fn chebyshev(a: WorldTile, b: WorldTile) -> i32 {
    if a.level != b.level {
        i32::MAX
    } else {
        (a.x - b.x).abs().max((a.z - b.z).abs())
    }
}

pub(super) fn current_hitpoints(snapshot: &SnapshotView<'_>) -> i32 {
    let Some(stats) = snapshot.stats() else {
        return 1;
    };
    stats
        .value
        .iter()
        .find(|r| r.index == 3)
        .map_or(1, |r| r.effective)
}

pub(super) fn next_loot_req(
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
    item_id: i32,
) -> Option<InteractReq> {
    if snapshot.stock().free_slots() == Some(0) {
        if let Some(eat) = find_eat_for_slot_req(selected, snapshot) {
            return Some(eat);
        }
    }
    find_ground_take_req(snapshot, item_id)
}

fn find_eat_for_slot_req(
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let inv = snapshot.inventory()?.value;
    let food = inv
        .iter()
        .filter(|r| r.count > 0)
        .filter_map(|r| {
            Some((
                crate::prep::food::food_hp_per_slot(selected, r.def.id, true)?,
                r,
            ))
        })
        .min_by_key(|(heal, _)| *heal)?
        .1;
    Some(InteractReq::Held {
        name: food.def.name.clone().unwrap_or_default(),
        action: "Eat".to_owned(),
        target_item_id: Some(food.def.id),
        slot: Some(food.slot),
    })
}

pub(super) fn npc_type_matches(want_id: i32, live: i32) -> bool {
    npc_morph_types(want_id).contains(&live)
}

pub(super) fn npc_morph_types(npc_id: i32) -> Arc<[i32]> {
    match npc_id {
        1240 | 1241 => Arc::from([1240, 1241]),
        1126 | 1128 => Arc::from([1126, 1128]),
        1127 | 1129 => Arc::from([1127, 1129]),
        1351..=1356 => Arc::from([1351, 1352, 1353, 1354, 1355, 1356]),
        _ => Arc::from([npc_id]),
    }
}

pub(super) fn next_active_prayer_button(
    snapshot: &SnapshotView<'_>,
    selected: &SelectedGameData,
) -> Option<i32> {
    let varps = snapshot.varps()?.value;
    for row in selected.prayers() {
        if varps.iter().any(|v| v.index == row.varp && v.value != 0) {
            return Some(row.button_com);
        }
    }
    None
}

fn find_ground_take_req(snapshot: &SnapshotView<'_>, item_id: i32) -> Option<InteractReq> {
    let ground = find_nearest_ground(snapshot, None, Some(item_id), None, None)?;
    Some(InteractReq::Obj {
        x: ground.tile.x,
        z: ground.tile.z,
        level: ground.tile.level,
        name: ground.def.name.clone(),
        action: "Take".to_owned(),
        id: Some(ground.def.id),
    })
}
