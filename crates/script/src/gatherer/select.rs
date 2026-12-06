//! Resource selection for woodcutting, mining and fishing: which placement the
//! run walks to, waits for, or reports as unavailable.
//!
//! The passes live in submodules: `scan` (the live and unloaded selection),
//! `returns` (bank-return and recovery stands), `classify` (placement classes),
//! `survey` (fishing observation), `danger`, `region`, `catalog` and `candidate`.

mod candidate;
mod catalog;
mod classify;
mod danger;
mod region;
mod returns;
mod scan;
mod survey;

use super::area::WorkArea;
use super::settings::GathererSettings;
use crate::native::{WalkDanger, WalkDangerQuery, WalkGoals, WalkGoalsError, WalkRequest};
use api::gather_methods::GatherCatalog;
use api::quest_progress::EvidenceStamp;
use api::selected::EntityId;
use api::snapshot::{LocView, NpcView, SnapshotView, WorldStateView, WorldTile};
use nav_planner::contract::ArrivalKind;
use scan::{select_with_access, Query};
use std::sync::Arc;

pub use danger::DangerFailure;
pub(super) use region::{resource_arrived, tile_loaded};
pub use returns::resource_return_target;
pub use survey::FishingSurvey;

const MAX_PRODUCTS: usize = 8;
const MAX_AVOID: usize = 8;
const HAZARD_WAIT_TICKS: u64 = 60;
const NO_NPC_INDEX: i32 = -1;
pub const RESOURCE_APPROACH_RADIUS: u16 = 1;
// NPC_INFO streams nearby actors, not every NPC in the 104-tile map build.
// The selected 289 engine uses a 15-tile Chebyshev view radius.
const NPC_VIEW_RADIUS: u32 = 15;
// Leave enough view margin for the resource observation walk settlement.
const OBSERVATION_RADIUS: i32 = NPC_VIEW_RADIUS as i32 - RESOURCE_APPROACH_RADIUS as i32;
const OBSERVATION_WIDTH: i32 = OBSERVATION_RADIUS * 2 + 1;
const OBSERVATION_WINDOW_TICKS: u64 = 100;
const MAX_FISHING_APPROACHES: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementClass {
    Live,
    Depleted,
    Hazard,
    Avoided,
    Unloaded,
    Absent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvoidedTile {
    pub tile: WorldTile,
    pub until: u32,
}

#[derive(Debug, Clone)]
pub struct TargetPlan {
    /// Resource identity: for fishing this is the NPC type, not its instance index.
    pub entity: EntityId,
    pub tile: WorldTile,
    pub op: Arc<str>,
    pub alias: Arc<str>,
    pub products: [i32; MAX_PRODUCTS],
    pub products_len: u8,
    pub skill_stat: i32,
    pub method_index: u16,
    /// NPC slot index captured from the observed row; -1 for loc/object targets.
    pub npc_index: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    Target(PlacementClass),
    Exhausted {
        wait_until: u64,
        absent: u16,
    },
    Absent {
        absent: u16,
    },
    InvalidGoals(WalkGoalsError),
    /// Unobserved fishing cells remain, but none have a radius-one Area goal.
    NoStand,
    Danger(DangerFailure),
}

#[derive(Debug, Clone)]
pub struct SelectedTarget {
    pub plan: TargetPlan,
    pub class: PlacementClass,
    /// Shared only by the one selected observation request.
    pub observation_goals: Option<WalkGoals>,
}

#[derive(Debug, Clone)]
pub struct SelectionResult {
    pub target: Option<SelectedTarget>,
    pub outcome: Selection,
    pub zone_gated: u16,
}

impl AvoidedTile {
    pub const EMPTY: Self = Self {
        tile: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        until: 0,
    };
}

pub struct SelectionObservation<'a> {
    pub world: &'a WorldStateView,
    pub locs: &'a [LocView],
    pub npcs: &'a [NpcView],
    pub here: WorldTile,
    pub now: u64,
    pub skill_stat: i32,
    pub fishing: &'a mut FishingSurvey,
    /// Packed collision used to keep Area r=1 observation stands off tiles
    /// with no legal goals. `None` skips the filter (unit fixtures without a pack).
    pub collision: Option<nav_planner::contract::CollisionView<'a>>,
    pub snapshot: Option<api::snapshot::SnapshotView<'a>>,
    pub walk_danger: Option<&'a dyn crate::native::WalkDangerQuery>,
}

pub struct ReturnObservation<'a> {
    pub here: WorldTile,
    pub now: u64,
    pub skill_stat: i32,
    pub avoided: &'a [AvoidedTile],
    /// Packed collision used to keep Area r=1 return stands off tiles with
    /// no legal goals. `None` skips the filter (unit fixtures without a pack).
    pub collision: Option<nav_planner::contract::CollisionView<'a>>,
    pub walk_danger: Option<&'a dyn crate::native::WalkDangerQuery>,
}

/// Bank-return and death-recovery selection. A temporary avoid deadline is
/// not the same as a missing stand: callers wait and retry instead of
/// blocking the run.
#[derive(Debug, Clone)]
pub enum ResourceReturn {
    Ready(SelectedTarget),
    ExcludedUntil { until: u64 },
    Unavailable { reason: &'static str },
    InvalidGoals(WalkGoalsError),
    Danger(DangerFailure),
}

pub struct PlacementScene<'a> {
    pub world: &'a WorldStateView,
    pub locs: &'a [LocView],
    pub npcs: &'a [NpcView],
    pub hazard_npcs: &'a [i32],
}

impl SelectedTarget {
    /// One approach policy for Gatherer and finite quest gathering.
    /// Unrestricted live NPC ops own client-side approach; locs settle at
    /// their footprint. Restricted approaches use only admitted access goals.
    /// Arrival uses the observed server position, never the rendered actor pose.
    pub(crate) fn approach(
        &self,
        snapshot: SnapshotView<'_>,
        required_after: EvidenceStamp,
        walk_danger: Option<&dyn WalkDangerQuery>,
    ) -> Result<Option<WalkRequest>, WalkGoalsError> {
        let loc_id = match self.plan.entity {
            EntityId::Loc(id) => Some(id),
            _ => None,
        };
        let radius = if self.observation_goals.is_some() {
            0
        } else {
            RESOURCE_APPROACH_RADIUS
        };
        let arrival = if self.class == PlacementClass::Unloaded
            && matches!(self.plan.entity, EntityId::Npc(_))
        {
            ArrivalKind::Area
        } else {
            ArrivalKind::Reach
        };
        let arrived = resource_arrived(Some(snapshot), self.plan.entity, self.plan.tile);
        let safe_goals = self.safe_access_goals(walk_danger, arrived, loc_id, radius, arrival)?;
        if !self.needs_walk(snapshot, safe_goals.as_ref(), arrived) {
            return Ok(None);
        }
        Ok(Some(self.walk_request(
            safe_goals,
            loc_id,
            radius,
            arrival,
            required_after,
        )))
    }

    /// Access goals the walk-danger query admits for this target, or `None`
    /// when the approach stays unrestricted.
    fn safe_access_goals(
        &self,
        walk_danger: Option<&dyn WalkDangerQuery>,
        arrived: bool,
        loc_id: Option<i32>,
        radius: u16,
        arrival: ArrivalKind,
    ) -> Result<Option<WalkGoals>, WalkGoalsError> {
        let Some(query) = walk_danger else {
            return Ok(None);
        };
        match query.safe_access_goals(
            self.plan.tile,
            loc_id,
            radius,
            arrival,
            self.observation_goals.as_ref(),
        ) {
            Ok(goals) => Ok(goals),
            Err(_)
                if arrived
                    && query.check(self.plan.tile, loc_id, radius, arrival)
                        == WalkDanger::Unavailable =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Whether the player still has to walk to reach this target.
    fn needs_walk(
        &self,
        snapshot: SnapshotView<'_>,
        safe_goals: Option<&WalkGoals>,
        arrived: bool,
    ) -> bool {
        if self.class == PlacementClass::Unloaded {
            return true;
        }
        match safe_goals {
            Some(goals) => snapshot
                .local_player()
                .is_none_or(|player| !goals.as_slice().contains(&player.value.player.network)),
            None => self.plan.npc_index < 0 && !arrived,
        }
    }

    fn walk_request(
        &self,
        safe_goals: Option<WalkGoals>,
        loc_id: Option<i32>,
        radius: u16,
        arrival: ArrivalKind,
        required_after: EvidenceStamp,
    ) -> WalkRequest {
        let restricted = safe_goals.is_some();
        WalkRequest {
            dialogue_prefer: None,
            target: self.plan.tile,
            candidate_goals: safe_goals.or_else(|| self.observation_goals.clone()),
            loc_id: if restricted { None } else { loc_id },
            radius: if restricted { 0 } else { radius },
            arrival: if restricted {
                ArrivalKind::Area
            } else {
                arrival
            },
            options: crate::native::WalkOptions::default(),
            required_after,
            evidence: None,
            cross: Vec::new().into_boxed_slice(),
            avoid: Box::new([]),
            protect: false,
            food_guard: false,
            cure_guard: false,
            allow: Default::default(),
        }
    }
}

/// Select live resources before considering any unloaded placement. The live
/// pass is allocation-free and only copies a plan after its winner is known.
pub fn select(
    catalog: &GatherCatalog,
    method_indices: &[usize],
    settings: &GathererSettings,
    area: WorkArea,
    avoided: &[AvoidedTile],
    observation: SelectionObservation<'_>,
) -> SelectionResult {
    select_with_access(
        Query {
            catalog,
            method_indices,
            settings,
            area,
            avoided,
        },
        observation,
        None,
    )
}

/// Quest Paths own their quest-state gates. They may attempt a state-gated
/// resource, but never an intercepted or substituted yield.
pub(crate) fn select_for_quest(
    catalog: &GatherCatalog,
    method_indices: &[usize],
    settings: &GathererSettings,
    area: WorkArea,
    observation: SelectionObservation<'_>,
    snapshot: SnapshotView<'_>,
) -> SelectionResult {
    select_with_access(
        Query {
            catalog,
            method_indices,
            settings,
            area,
            avoided: &[AvoidedTile::EMPTY; MAX_AVOID],
        },
        observation,
        Some(snapshot),
    )
}
