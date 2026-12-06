//! Reach packing for the script snapshot: the cached and owned reach views,
//! their canlight plane, and the tile bit flags the scene rows read. Split
//! from the snapshot root; the root re-exports [`pack_cached_reach`] and
//! [`slot_arrival_reach`] for the runtime.

use std::sync::Arc;

use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::world::NavWorld;
#[cfg(any(feature = "js", feature = "luau"))]
use script::native::snapshot_source::ReachViewInput;

use super::{script_slot, PackedReach, ScriptWall};

/// The canlight plane for `canlight` bits over `world`, when both are present.
fn build_canlight_plane<'a>(
    canlight: Option<&'a [u64]>,
    world: Option<&NavWorld>,
) -> Option<api::query::CanlightPlane<'a>> {
    let bits = canlight?;
    let w = world?;
    Some(api::query::CanlightPlane {
        bits,
        origin_x: w.collision.origin.x,
        origin_z: w.collision.origin.z,
        width: w.collision.width as i32,
        height: w.collision.height as i32,
    })
}

pub(crate) fn pack_cached_reach(
    cache: &mut api::query::ReachPackCache,
    snapshot: Option<&GameSnapshot>,
    here: Option<(i32, i32, i32)>,
    world: Option<&NavWorld>,
    canlight: Option<&[u64]>,
) -> PackedReach {
    let Some(s) = snapshot else {
        return PackedReach {
            view: Arc::new(api::query::ReachQueryView::unavailable()),
            flood: None,
            #[cfg(any(feature = "js", feature = "luau"))]
            stamp: 0,
        };
    };
    let canlight_plane = build_canlight_plane(canlight, world);
    let here_tile = here.map(|(x, z, level)| WorldTile { x, z, level });
    let key = api::query::ReachCacheKey::from_parts(
        s.scene_generation(),
        s.loc_static_generation(),
        s.loc_model_stamp(),
        s.scene(),
        here_tile,
        canlight_plane,
    );
    #[cfg(any(feature = "js", feature = "luau"))]
    let stamp = key.stamp();
    if cache.contains(&key) {
        return PackedReach {
            view: cache.view_arc(),
            flood: cache.flood_arc(),
            #[cfg(any(feature = "js", feature = "luau"))]
            stamp,
        };
    }
    let flood = here_tile
        .and_then(|tile| {
            if !s.scene().available {
                return None;
            }
            api::query::SceneQuery::new(s.scene(), Some(tile)).flood_reach()
        })
        .map(Arc::new);
    PackedReach {
        view: cache.pack(key, s.scene(), flood.clone(), canlight_plane),
        flood,
        #[cfg(any(feature = "js", feature = "luau"))]
        stamp,
    }
}

/// The slot's cached reach view for `here`: the follow's arrival probe.
/// Same cache and key as the isolate post, so a frame that already posted
/// is a hit; otherwise this one flood is the one the next post reuses.
/// No script slot (no script walk to settle) reads as an unavailable view.
pub(crate) fn slot_arrival_reach(
    scripts: &ScriptWall,
    name: &str,
    snapshot: &GameSnapshot,
    here: Option<(i32, i32, i32)>,
    world: Option<&NavWorld>,
    canlight: Option<&[u64]>,
) -> Arc<api::query::ReachQueryView> {
    let Some(slot) = script_slot(scripts, name) else {
        return Arc::new(api::query::ReachQueryView::unavailable());
    };
    let Ok(mut slot) = slot.lock() else {
        return Arc::new(api::query::ReachQueryView::unavailable());
    };
    pack_cached_reach(
        slot.reach_pack_cache(),
        Some(snapshot),
        here,
        world,
        canlight,
    )
    .view
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn compute_owned_flood(
    snapshot: Option<&GameSnapshot>,
    here: Option<(i32, i32, i32)>,
) -> Option<api::query::ReachFlood> {
    snapshot.and_then(|s| {
        let (x, z, level) = here?;
        if !s.scene().available {
            return None;
        }
        api::query::SceneQuery::new(s.scene(), Some(WorldTile { x, z, level })).flood_reach()
    })
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn pack_owned_reach(
    snapshot: Option<&GameSnapshot>,
    flood: Option<&api::query::ReachFlood>,
    world: Option<&NavWorld>,
    canlight: Option<&[u64]>,
) -> api::query::ReachQueryView {
    let canlight_plane = build_canlight_plane(canlight, world);
    snapshot
        .map(|s| api::query::pack_reach_query_plane(s.scene(), flood, canlight_plane))
        .unwrap_or_else(api::query::ReachQueryView::unavailable)
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn to_reach_view_input<'a>(
    reach_pack: &'a api::query::ReachQueryView,
    reach_stamp: u64,
) -> ReachViewInput<'a> {
    ReachViewInput {
        available: reach_pack.available,
        base_x: reach_pack.base_x,
        base_z: reach_pack.base_z,
        level: reach_pack.level,
        width: reach_pack.width,
        height: reach_pack.height,
        walkable: &reach_pack.walkable,
        reachable: &reach_pack.reachable,
        reachable_adj: &reach_pack.reachable_adj,
        exact_rank: &reach_pack.exact_rank,
        adjacent_rank: &reach_pack.adjacent_rank,
        step: &reach_pack.step,
        canlight: &reach_pack.canlight,
        stamp: reach_stamp,
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn entity_reach_flags(
    reach_pack: &api::query::ReachQueryView,
    x: i32,
    z: i32,
    level: i32,
) -> (bool, bool) {
    let tile = WorldTile { x, z, level };
    (
        api::query::ReachQueryView::bit_at(
            &reach_pack.reachable,
            reach_pack.width,
            reach_pack.height,
            reach_pack.base_x,
            reach_pack.base_z,
            reach_pack.level,
            tile,
        ),
        api::query::ReachQueryView::bit_at(
            &reach_pack.reachable_adj,
            reach_pack.width,
            reach_pack.height,
            reach_pack.base_x,
            reach_pack.base_z,
            reach_pack.level,
            tile,
        ),
    )
}
