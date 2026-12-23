//! Scene target lookups and `InteractReq` builders shared by Quester executors.

use super::exec_interact::{InteractExec, UseExec};
use super::schema::{resolve_item_id, TargetKind};
use crate::interact::InteractReq;
use api::game_data::SelectedGameData;
use api::snapshot::{GroundItemView, ItemView, LocView, NpcView, SnapshotView};
use api::WorldTile;

fn resolve_loc_config_id(selected: Option<&SelectedGameData>, name: Option<&str>) -> Option<i32> {
    let want = name?.trim();
    if want.is_empty() {
        return None;
    }
    let facts = selected?.loc_names()?;
    facts
        .rows
        .iter()
        .find(|row| row.config.eq_ignore_ascii_case(want))
        .map(|row| row.id)
}

fn resolve_npc_config_id(selected: Option<&SelectedGameData>, name: &str) -> Option<i32> {
    let want = name.trim();
    if want.is_empty() {
        return None;
    }
    let facts = selected?.npc_names()?;
    facts
        .rows
        .iter()
        .find(|row| row.config.eq_ignore_ascii_case(want))
        .map(|row| row.id)
}

pub(super) fn op_matches(have: &str, want: &str) -> bool {
    let mut a = have
        .bytes()
        .filter(|b| !matches!(b, b'-' | b'_' | b' '))
        .map(|b| b.to_ascii_lowercase());
    let mut b = want
        .bytes()
        .filter(|b| !matches!(b, b'-' | b'_' | b' '))
        .map(|b| b.to_ascii_lowercase());
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) if x == y => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

pub(super) fn find_npc<'a>(
    snapshot: &'a SnapshotView<'_>,
    selected: Option<&SelectedGameData>,
    name: &str,
    id: Option<i32>,
    anchor: Option<WorldTile>,
) -> Option<&'a NpcView> {
    find_npc_excluding(snapshot, selected, name, id, anchor, &[])
}

pub(super) fn find_npc_excluding<'a>(
    snapshot: &'a SnapshotView<'_>,
    selected: Option<&SelectedGameData>,
    name: &str,
    id: Option<i32>,
    anchor: Option<WorldTile>,
    exclude_indices: &[i32],
) -> Option<&'a NpcView> {
    let npcs = snapshot.npcs()?.value;
    let origin = match anchor {
        Some(tile) => Some(tile),
        None => snapshot.here().map(|h| h.value),
    };
    let alias_id = id.or_else(|| resolve_npc_config_id(selected, name));
    let mut best: Option<(&NpcView, i32)> = None;
    let mut fallback: Option<(&NpcView, i32)> = None;
    for npc in npcs {
        if !npc_matches(npc, name, id, alias_id) {
            continue;
        }
        let dist = origin.map_or(0, |o| loc_dist(npc.tile, o));
        if exclude_indices.contains(&(npc.index as i32)) {
            if fallback.is_none_or(|(_, prev)| dist < prev) {
                fallback = Some((npc, dist));
            }
            continue;
        }
        if best.is_none_or(|(_, prev)| dist < prev) {
            best = Some((npc, dist));
        }
    }
    best.or(fallback).map(|(n, _)| n)
}

fn npc_matches(npc: &NpcView, name: &str, explicit_id: Option<i32>, alias_id: Option<i32>) -> bool {
    let npc_type = npc.r#type.and_then(|t| i32::try_from(t).ok());
    if let Some(want) = explicit_id {
        return npc_type == Some(want);
    }
    if alias_id.is_some() && npc_type == alias_id {
        return true;
    }
    npc.name
        .as_deref()
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
}

fn find_npc_op<'a>(ops: &'a [String], want: &str) -> Option<&'a str> {
    ops.iter().find(|o| op_matches(o, want)).map(String::as_str)
}

fn resolve_npc_action(selected: &SelectedGameData, npc: &NpcView, action: &str) -> String {
    let Some(tid) = npc.r#type.and_then(|t| i32::try_from(t).ok()) else {
        return action.to_owned();
    };
    let Some(facts) = selected.npc_names() else {
        return action.to_owned();
    };
    let Some(row) = facts.rows.iter().find(|r| r.id == tid) else {
        return action.to_owned();
    };
    if let Some(exact) = find_npc_op(&row.ops, action) {
        return exact.to_owned();
    }
    if op_matches(action, "Talk-to") {
        if let Some(alt) = find_npc_op(&row.ops, "Talk") {
            return alt.to_owned();
        }
    }
    action.to_owned()
}

pub(super) fn build_talk_req(
    exec: &super::exec_interact::TalkExec,
    snapshot: &SnapshotView<'_>,
    selected: &SelectedGameData,
) -> Option<InteractReq> {
    let npc_name = exec.npc.as_deref().unwrap_or_default();
    let npc = find_npc(snapshot, Some(selected), npc_name, exec.npc_id, exec.tile)?;
    let resolved_action = resolve_npc_action(selected, npc, &exec.action);
    Some(InteractReq::Npc {
        name: npc.name.clone().unwrap_or_else(|| npc_name.to_owned()),
        action: resolved_action,
        index: Some(npc.index as i32),
    })
}

pub(super) fn build_interact_req(
    exec: &InteractExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    match exec.kind {
        TargetKind::Npc => build_interact_npc(exec, selected, snapshot),
        TargetKind::Loc => build_interact_loc(exec, selected, snapshot),
        TargetKind::Ground => build_interact_ground(exec, selected, snapshot),
        TargetKind::Item => build_interact_item(exec, selected, snapshot),
    }
}

fn resolve_loc_display_name<'a>(
    selected: &'a SelectedGameData,
    want: Option<&'a str>,
) -> Option<&'a str> {
    let raw = want?.trim();
    if raw.is_empty() {
        return None;
    }
    let facts = selected.loc_names()?;
    facts
        .rows
        .iter()
        .find(|row| row.config.eq_ignore_ascii_case(raw))
        .and_then(|row| row.display.as_deref())
        .or(Some(raw))
}

pub(super) fn container_already_open(
    exec: &InteractExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> bool {
    if exec.kind != TargetKind::Loc || !exec.action.eq_ignore_ascii_case("Open") {
        return false;
    }
    let display = resolve_loc_display_name(selected, exec.name.as_deref());
    find_nearest_loc(snapshot, None, None, display, Some("Search"), exec.tile)
        .or_else(|| find_nearest_loc(snapshot, None, None, display, Some("Close"), exec.tile))
        .is_some()
}

pub(super) fn container_already_closed(
    exec: &InteractExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> bool {
    if exec.kind != TargetKind::Loc || !exec.action.eq_ignore_ascii_case("Close") {
        return false;
    }
    let display = resolve_loc_display_name(selected, exec.name.as_deref());
    find_nearest_loc(snapshot, None, None, display, Some("Open"), exec.tile).is_some()
}

pub(super) fn build_closed_container_open_req(
    exec: &InteractExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let needs_open = op_matches(&exec.action, "Search")
        || op_matches(&exec.action, "Climb-down")
        || op_matches(&exec.action, "Enter");
    if exec.kind != TargetKind::Loc || !needs_open {
        return None;
    }
    let display = resolve_loc_display_name(selected, exec.name.as_deref());
    let loc = find_nearest_loc(
        snapshot,
        Some(selected),
        exec.id,
        exec.name.as_deref(),
        Some("Open"),
        exec.tile,
    )
    .or_else(|| find_nearest_loc(snapshot, None, None, display, Some("Open"), exec.tile))?;
    Some(InteractReq::Loc {
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        action: "Open".to_owned(),
        id: Some(loc.id),
    })
}

fn build_interact_npc(
    exec: &InteractExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let fallback = exec.name.as_deref().unwrap_or_default();
    let npc = find_npc(snapshot, Some(selected), fallback, exec.id, exec.tile)?;
    let resolved_action = resolve_npc_action(selected, npc, &exec.action);
    Some(InteractReq::Npc {
        name: npc.name.clone().unwrap_or_else(|| fallback.to_owned()),
        action: resolved_action,
        index: Some(npc.index as i32),
    })
}

fn build_interact_loc(
    exec: &InteractExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let needs_open = op_matches(&exec.action, "Search")
        || op_matches(&exec.action, "Climb-down")
        || op_matches(&exec.action, "Enter");
    let mut found = find_nearest_loc(
        snapshot,
        Some(selected),
        exec.id,
        exec.name.as_deref(),
        Some(exec.action.as_str()),
        exec.tile,
    );
    if found.is_none() && needs_open && exec.id.is_some() && exec.name.is_some() {
        found = find_nearest_loc(
            snapshot,
            Some(selected),
            None,
            exec.name.as_deref(),
            Some(exec.action.as_str()),
            exec.tile,
        );
    }
    let loc = found?;
    let resolved_action = loc
        .actions
        .iter()
        .flatten()
        .find(|a| op_matches(a, &exec.action))
        .cloned()
        .unwrap_or_else(|| exec.action.clone());
    Some(InteractReq::Loc {
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        action: resolved_action,
        id: Some(loc.id),
    })
}

fn build_interact_ground(
    exec: &InteractExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let obj = find_nearest_ground(
        snapshot,
        Some(selected),
        exec.id,
        exec.name.as_deref(),
        exec.tile,
    )?;
    Some(InteractReq::Obj {
        x: obj.tile.x,
        z: obj.tile.z,
        level: obj.tile.level,
        name: obj.def.name.clone(),
        action: exec.action.clone(),
        id: Some(obj.def.id),
    })
}

fn build_interact_item(
    exec: &InteractExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let rows = snapshot.inventory()?;
    let alias_id = exec
        .id
        .is_none()
        .then(|| resolve_item_id(selected, exec.name.as_deref()?))
        .flatten();
    let item = rows.value.iter().find(|r| {
        r.count > 0
            && matches_id_or_name(
                r.def.id,
                r.def.name.as_deref(),
                exec.id,
                alias_id,
                exec.name.as_deref(),
            )
    })?;
    let fallback = exec.name.as_deref().unwrap_or_default();
    Some(InteractReq::Held {
        name: item.def.name.clone().unwrap_or_else(|| fallback.to_owned()),
        action: exec.action.clone(),
        slot: Some(item.slot),
        target_item_id: Some(item.def.id),
    })
}

pub(super) fn build_use_on_req(
    exec: &UseExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let src_id = resolve_item_id(selected, &exec.item)?;
    let rows = snapshot.inventory()?;
    let src = rows
        .value
        .iter()
        .find(|r| r.def.id == src_id && r.count > 0)?;
    match exec.target_kind {
        TargetKind::Loc => build_use_on_loc(exec, src, selected, snapshot),
        TargetKind::Npc => build_use_on_npc(exec, src, selected, snapshot),
        TargetKind::Item => build_use_on_item(exec, src, selected, snapshot),
        TargetKind::Ground => build_use_on_ground(exec, src, selected, snapshot),
    }
}

fn build_use_on_loc(
    exec: &UseExec,
    src: &ItemView,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let loc = find_nearest_loc(
        snapshot,
        Some(selected),
        exec.target_id,
        exec.target.as_deref(),
        None,
        exec.tile,
    )?;
    Some(InteractReq::UseOn {
        name: src.def.name.clone().unwrap_or_else(|| exec.item.clone()),
        kind: "loc".to_owned(),
        target_name: loc.name.clone(),
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        index: None,
        source_item_id: Some(src.def.id),
        source_item_slot: Some(src.slot),
        target_item_id: Some(loc.id),
        target_item_slot: None,
    })
}

fn build_use_on_npc(
    exec: &UseExec,
    src: &ItemView,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let npc = find_npc_excluding(
        snapshot,
        Some(selected),
        exec.target.as_deref().unwrap_or_default(),
        exec.target_id,
        exec.tile,
        &exec.unreachable_npcs,
    )?;
    Some(InteractReq::UseOn {
        name: src.def.name.clone().unwrap_or_else(|| exec.item.clone()),
        kind: "npc".to_owned(),
        target_name: npc.name.clone(),
        x: npc.tile.x,
        z: npc.tile.z,
        level: npc.tile.level,
        index: Some(npc.index as i32),
        source_item_id: Some(src.def.id),
        source_item_slot: Some(src.slot),
        target_item_id: npc.r#type.and_then(|t| i32::try_from(t).ok()),
        target_item_slot: None,
    })
}

fn build_use_on_ground(
    exec: &UseExec,
    src: &ItemView,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let obj = find_nearest_ground(
        snapshot,
        Some(selected),
        exec.target_id,
        exec.target.as_deref(),
        exec.tile,
    )?;
    Some(InteractReq::UseOn {
        name: src.def.name.clone().unwrap_or_else(|| exec.item.clone()),
        kind: "obj".to_owned(),
        target_name: obj.def.name.clone(),
        x: obj.tile.x,
        z: obj.tile.z,
        level: obj.tile.level,
        index: None,
        source_item_id: Some(src.def.id),
        source_item_slot: Some(src.slot),
        target_item_id: Some(obj.def.id),
        target_item_slot: None,
    })
}

fn build_use_on_item(
    exec: &UseExec,
    src: &ItemView,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let dst_id = match exec.target_id {
        Some(id) => Some(id),
        None => exec
            .target
            .as_deref()
            .and_then(|t| resolve_item_id(selected, t)),
    };
    let (id, rows) = (dst_id?, snapshot.inventory()?);
    let dst = rows
        .value
        .iter()
        .find(|r| r.def.id == id && r.count > 0 && r.slot != src.slot)?;
    Some(InteractReq::UseOn {
        name: src.def.name.clone().unwrap_or_else(|| exec.item.clone()),
        kind: "held".to_owned(),
        target_name: dst.def.name.clone(),
        x: 0,
        z: 0,
        level: 0,
        index: None,
        source_item_id: Some(src.def.id),
        source_item_slot: Some(src.slot),
        target_item_id: Some(dst.def.id),
        target_item_slot: Some(dst.slot),
    })
}

fn matches_id_or_name(
    row_id: i32,
    row_name: Option<&str>,
    explicit_id: Option<i32>,
    alias_id: Option<i32>,
    want_name: Option<&str>,
) -> bool {
    if let Some(id) = explicit_id {
        return row_id == id;
    }
    if alias_id == Some(row_id) {
        return true;
    }
    match (want_name, row_name) {
        (Some(want), Some(have)) => have.eq_ignore_ascii_case(want),
        _ => false,
    }
}

const MAX_ANCHORED_DIST: i32 = 16;

pub(super) fn find_nearest_ground<'a>(
    snapshot: &'a SnapshotView<'_>,
    selected: Option<&SelectedGameData>,
    want_id: Option<i32>,
    want_name: Option<&str>,
    anchor: Option<WorldTile>,
) -> Option<&'a GroundItemView> {
    let rows = snapshot.ground_items()?.value;
    let origin = match anchor {
        Some(tile) => Some(tile),
        None => snapshot.here().map(|h| h.value),
    };
    let alias_id = want_id
        .is_none()
        .then(|| {
            let data = selected?;
            resolve_item_id(data, want_name?)
        })
        .flatten();
    let mut best: Option<(&GroundItemView, i32)> = None;
    for obj in rows {
        if !matches_id_or_name(
            obj.def.id,
            obj.def.name.as_deref(),
            want_id,
            alias_id,
            want_name,
        ) {
            continue;
        }
        let dist = origin.map_or(0, |o| loc_dist(obj.tile, o));
        if dist == i32::MAX || (anchor.is_some() && dist > MAX_ANCHORED_DIST) {
            continue;
        }
        if best.is_none_or(|(_, prev)| dist < prev) {
            best = Some((obj, dist));
        }
    }
    best.map(|(o, _)| o)
}

pub(super) fn find_nearest_loc<'a>(
    snapshot: &'a SnapshotView<'_>,
    selected: Option<&SelectedGameData>,
    want_id: Option<i32>,
    want_name: Option<&str>,
    want_action: Option<&str>,
    anchor: Option<WorldTile>,
) -> Option<&'a LocView> {
    let rows = snapshot.locs()?.value;
    let origin = match anchor {
        Some(tile) => Some(tile),
        None => snapshot.here().map(|h| h.value),
    };
    let alias_id = want_id
        .is_none()
        .then(|| resolve_loc_config_id(selected, want_name))
        .flatten();
    let mut best: Option<(&LocView, i32)> = None;
    for loc in rows {
        if !matches_id_or_name(loc.id, loc.name.as_deref(), want_id, alias_id, want_name) {
            continue;
        }
        if let Some(act) = want_action.filter(|a| !a.is_empty()) {
            if !loc_has_action(loc, act) {
                continue;
            }
        }
        let dist = origin.map_or(0, |o| loc_dist(loc.tile, o));
        if dist == i32::MAX || (anchor.is_some() && dist > MAX_ANCHORED_DIST) {
            continue;
        }
        if best.is_none_or(|(_, prev)| dist < prev) {
            best = Some((loc, dist));
        }
    }
    best.map(|(l, _)| l)
}

fn loc_has_action(loc: &LocView, act: &str) -> bool {
    loc.actions.iter().flatten().any(|a| op_matches(a, act))
}

const fn loc_dist(a: WorldTile, b: WorldTile) -> i32 {
    if a.level != b.level {
        i32::MAX
    } else {
        (a.x - b.x).abs() + (a.z - b.z).abs()
    }
}

pub(super) fn chat_is_open(snapshot: &SnapshotView<'_>) -> bool {
    snapshot.chat_options().is_some_and(|o| !o.value.is_empty())
        || snapshot.chat_continue().is_some_and(|c| c.value >= 0)
        || snapshot.chat_modal().is_some_and(|m| m.value.root >= 0)
}

pub(super) fn source_item_count(
    selected: &SelectedGameData,
    item: &str,
    snapshot: &SnapshotView<'_>,
) -> i32 {
    resolve_item_id(selected, item)
        .and_then(|id| snapshot.stock().held(id))
        .unwrap_or(0)
}

pub(super) fn has_source_item(
    selected: &SelectedGameData,
    item: &str,
    snapshot: &SnapshotView<'_>,
) -> bool {
    source_item_count(selected, item, snapshot) > 0
}

pub(super) fn held_item_req(item: &ItemView, action: &str) -> InteractReq {
    InteractReq::Held {
        name: item.def.name.clone().unwrap_or_default(),
        action: action.to_owned(),
        slot: Some(item.slot),
        target_item_id: Some(item.def.id),
    }
}
