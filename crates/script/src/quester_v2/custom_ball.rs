//! Nora T. Hagg garden stealth navigation for Witch's House (`custom: "ball_garden_stealth"`).
//!
//! Nora patrols along `z = 3463` (`x = 2904..=2930`) and only spots players
//! within 3 tiles without a hedge at `z ± 1`. This handler advances through
//! safe waypoints while checking Nora's live tile before each exposed hop.

use super::exec::{idle, StepPoll};
use super::exec_interact::{poll_approach, ApproachGoal, ApproachState};
use super::schema::tile_from_array;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::snapshot::SnapshotView;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
struct GardenStealthArgs {
    waypoints: Vec<[i32; 3]>,
    #[serde(default = "default_clearance")]
    clearance: i32,
}

const fn default_clearance() -> i32 {
    10
}

pub struct BallGardenExec {
    waypoints: Vec<WorldTile>,
    index: usize,
    clearance: i32,
    approach: ApproachState,
    prev_nora_x: Option<i32>,
    nora_dir: i32,
}

impl BallGardenExec {
    pub fn from_args(args: &serde_json::Value) -> Result<Self, ActionError> {
        let parsed: GardenStealthArgs = serde_json::from_value(args.clone()).map_err(|err| {
            ActionError::Blocked(Arc::from(format!(
                "ball_garden_stealth invalid args: {err}"
            )))
        })?;
        if parsed.waypoints.is_empty() {
            return Err(ActionError::Blocked(
                "ball_garden_stealth requires at least one waypoint".into(),
            ));
        }
        Ok(Self {
            waypoints: parsed.waypoints.into_iter().map(tile_from_array).collect(),
            index: 0,
            clearance: parsed.clearance.max(4),
            approach: ApproachState::default(),
            prev_nora_x: None,
            nora_dir: 0,
        })
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let Some(&target) = self.waypoints.get(self.index) else {
            return Ok(StepPoll::Done);
        };
        let snapshot = tick.cx.snapshot();
        let Some(here) = snapshot.here().map(|h| h.value) else {
            return Ok(idle());
        };
        if let Some(nora) = find_nora(&snapshot) {
            if let Some(prev) = self.prev_nora_x {
                if nora.x != prev {
                    self.nora_dir = (nora.x - prev).signum();
                }
            }
            self.prev_nora_x = Some(nora.x);
        }
        if here.level == 0 && here.z < 3459 {
            return Err(ActionError::Blocked(
                "spotted by Nora T. Hagg during garden stealth".into(),
            ));
        }
        if at_tile(here, target) {
            self.index += 1;
            self.approach.reset();
            return Ok(if self.index >= self.waypoints.len() {
                StepPoll::Done
            } else {
                idle()
            });
        }
        if self.approach.walk.is_none()
            && !hop_is_safe(&snapshot, here, target, self.clearance, self.nora_dir)
        {
            return Ok(idle());
        }
        let goal = ApproachGoal {
            tile: Some(target),
            radius: 0,
            require_reach: false,
            loc_id: None,
        };
        if poll_approach(
            &mut self.approach,
            goal,
            tick.actions,
            &mut tick.cx,
            walk_opts,
        )? {
            self.index += 1;
            self.approach.reset();
        }
        Ok(idle())
    }
}

fn at_tile(here: WorldTile, target: WorldTile) -> bool {
    here.level == target.level && (here.x - target.x).abs() <= 1 && (here.z - target.z).abs() <= 1
}

fn hop_is_safe(
    snapshot: &SnapshotView<'_>,
    here: WorldTile,
    target: WorldTile,
    clear: i32,
    nora_dir: i32,
) -> bool {
    let Some(nora) = find_nora(snapshot) else {
        return true;
    };
    let crosses_patrol = (here.z - 3463).abs() <= 4 || (target.z - 3463).abs() <= 4;
    if !crosses_patrol {
        return true;
    }
    let lo = here.x.min(target.x);
    let hi = here.x.max(target.x);
    let west_margin = if nora_dir > 0 { clear + 4 } else { clear - 2 };
    let east_margin = if nora_dir < 0 { clear + 4 } else { clear - 2 };
    nora.x < lo - west_margin.max(6) || nora.x > hi + east_margin.max(6)
}

fn find_nora(snapshot: &SnapshotView<'_>) -> Option<WorldTile> {
    let npcs = snapshot.npcs()?.value;
    for npc in npcs {
        if npc
            .name
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("Nora T. Hagg"))
        {
            return Some(npc.tile);
        }
    }
    None
}
