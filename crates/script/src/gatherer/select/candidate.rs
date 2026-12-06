//! The best-candidate comparison shared by the live and unloaded passes and the
//! bank-return path.

use super::region::distance;
use super::PlacementClass;
use crate::gatherer::settings::{method_level, TargetPreference};
use api::gather_methods::{GatherMethod, GatherSpot};
use api::snapshot::WorldTile;

/// One placement a pass may return: the method and spot, the class it was
/// judged in, and the tile and NPC slot the walk or wait targets.
#[derive(Clone, Copy)]
pub(super) struct Pick<'a> {
    pub(super) method_index: u16,
    pub(super) method: &'a GatherMethod,
    pub(super) spot: &'a GatherSpot,
    pub(super) class: PlacementClass,
    pub(super) tile: WorldTile,
    pub(super) npc_index: i32,
}

/// Keep `pick` when it beats the current best under `preference`. Distance is
/// measured from `here` to the pick's tile.
pub(super) fn consider_candidate<'a>(
    best: &mut Option<Pick<'a>>,
    preference: TargetPreference,
    skill_stat: i32,
    here: WorldTile,
    pick: Pick<'a>,
) {
    let candidate_distance = distance(here, pick.tile);
    let current = best.as_ref().map(|current| {
        (
            i64::from(method_level(current.method, skill_stat)),
            distance(here, current.tile),
            current.spot.id.0,
        )
    });
    if better_candidate(
        preference,
        current,
        pick.method,
        skill_stat,
        candidate_distance,
        pick.spot.id.0,
    ) {
        *best = Some(pick);
    }
}

pub(super) fn better_candidate(
    preference: TargetPreference,
    current: Option<(i64, i64, u32)>,
    method: &GatherMethod,
    skill_stat: i32,
    distance: i64,
    spot_id: u32,
) -> bool {
    let level = i64::from(method_level(method, skill_stat));
    let Some((current_level, current_distance, current_spot)) = current else {
        return true;
    };
    match preference {
        TargetPreference::BestTier => {
            (level, -distance, -(i64::from(spot_id)))
                > (current_level, -current_distance, -(i64::from(current_spot)))
        }
        TargetPreference::Nearest => {
            (distance, -level, i64::from(spot_id))
                < (current_distance, -current_level, i64::from(current_spot))
        }
    }
}
