//! Pure helper functions for `DagGatherStep`: harvest use-on construction,
//! skill/item lookups, and walk request builders.

use std::sync::Arc;

use api::game_data::SelectedGameData;
use api::gather_methods::GatherSkill;
use api::recipes::Harvest;
use api::snapshot::{ItemView, LocView, NpcView, SnapshotView, WorldTile};

use super::stations;
use crate::acquire::AcquireRequest;
use crate::gatherer::select;
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkRequest};

pub(super) fn harvest_use_on_req(
    row: &Harvest,
    held_id: i32,
    here: WorldTile,
    tick: &NativeTick<'_>,
) -> Result<Option<InteractReq>, ActionError> {
    let snapshot = tick.cx.snapshot();
    let inv = snapshot
        .inventory()
        .ok_or_else(|| ActionError::Unavailable(Arc::from("inventory unavailable")))?;
    let source = inv
        .value
        .iter()
        .find(|i| i.def.id == held_id && i.count > 0)
        .ok_or_else(|| ActionError::Unavailable(Arc::from("harvest container/tool missing")))?;
    if !row.locs.is_empty() {
        return Ok(loc_harvest_use_on(&row.locs, source, here, snapshot));
    }
    Ok(npc_harvest_use_on(&row.npcs, source, here, snapshot))
}

fn loc_harvest_use_on(
    loc_ids: &[i32],
    source: &ItemView,
    here: WorldTile,
    snapshot: SnapshotView<'_>,
) -> Option<InteractReq> {
    let loc: &LocView = snapshot
        .locs()?
        .value
        .iter()
        .filter(|l| loc_ids.contains(&l.id))
        .min_by_key(|l| stations::tile_dist_sq(here, l.tile))?;
    let item_name = source
        .def
        .name
        .clone()
        .unwrap_or_else(|| format!("item_{}", source.def.id));
    Some(InteractReq::UseOn {
        name: item_name,
        kind: "loc".into(),
        target_name: loc.name.clone(),
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        index: None,
        source_item_id: Some(source.def.id),
        source_item_slot: Some(source.slot),
        target_item_id: Some(loc.id),
        target_item_slot: None,
    })
}

fn npc_harvest_use_on(
    npc_ids: &[i32],
    source: &ItemView,
    here: WorldTile,
    snapshot: SnapshotView<'_>,
) -> Option<InteractReq> {
    let npc: &NpcView = snapshot
        .npcs()?
        .value
        .iter()
        .filter(|n| npc_matches_ids(n, npc_ids))
        .min_by_key(|n| stations::tile_dist_sq(here, n.network))?;
    let item_name = source
        .def
        .name
        .clone()
        .unwrap_or_else(|| format!("item_{}", source.def.id));
    Some(InteractReq::UseOn {
        name: item_name,
        kind: "npc".into(),
        target_name: npc.name.clone(),
        x: npc.network.x,
        z: npc.network.z,
        level: npc.network.level,
        index: Some(npc.index as i32),
        source_item_id: Some(source.def.id),
        source_item_slot: Some(source.slot),
        target_item_id: npc.r#type.map(|t| t as i32),
        target_item_slot: None,
    })
}

fn npc_matches_ids(npc: &NpcView, npc_ids: &[i32]) -> bool {
    npc.r#type.is_some_and(|t| npc_ids.contains(&(t as i32)))
}

pub(super) fn spot_terminally_unavailable(outcome: &select::Selection) -> bool {
    matches!(
        outcome,
        select::Selection::Danger(select::DangerFailure::Denied { .. })
            | select::Selection::InvalidGoals(_)
            | select::Selection::NoStand
    )
}

pub(super) fn skill_stat_index(
    skill: GatherSkill,
    stats: &[api::snapshot::StatView],
) -> Result<i32, ActionError> {
    let want = match skill {
        GatherSkill::Woodcutting => "woodcutting",
        GatherSkill::Mining => "mining",
        GatherSkill::Fishing => "fishing",
    };
    stats
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(want))
        .map(|s| s.index)
        .ok_or_else(|| {
            ActionError::Unavailable(Arc::from(format!("missing {want} stat in snapshot")))
        })
}

pub(super) fn item_label(data: &SelectedGameData, id: i32) -> Arc<str> {
    data.item_by_id(id)
        .and_then(|i| i.name.as_deref())
        .map_or_else(|| Arc::from(format!("item_{id}")), Arc::from)
}

pub(super) fn walk_request(
    request: &AcquireRequest,
    target: WorldTile,
    radius: u16,
    arrival: nav_planner::contract::ArrivalKind,
    tick: &NativeTick<'_>,
) -> WalkRequest {
    WalkRequest {
        dialogue_prefer: None,
        target,
        candidate_goals: None,
        loc_id: None,
        radius,
        arrival,
        options: request.walk,
        required_after: tick.cx.evidence(),
        evidence: None,
        cross: Box::default(),
        avoid: Box::new([]),
        protect: false,
        food_guard: false,
        cure_guard: false,
        allow: Default::default(),
    }
}
