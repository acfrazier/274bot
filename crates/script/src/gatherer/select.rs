use super::area::WorkArea;
use super::settings::{method_level, GathererSettings, TargetPreference};
use crate::native::{WalkDanger, WalkDangerQuery, WalkGoals, WalkGoalsError};
use api::gather_methods::{
    known_rows, AccessPolicy, GatherCatalog, GatherMethod, GatherSkill, GatherSpot,
    SceneRegionInput, TargetClass,
};
use api::selected::{EntityId, Knowledge, Truth};
use api::snapshot::{LocView, NpcView, WorldStateView, WorldTile};
use std::sync::Arc;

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

/// Session-owned evidence and approach budgets, never evicted while selecting
/// other placements. Yield or a bounded runner survey renewal clears budgets.
#[derive(Default)]
pub struct FishingSurvey {
    placements: Vec<FishingPlacementSurvey>,
}

struct FishingPlacementSurvey {
    method: u16,
    spot: u32,
    covered: u64,
    covered_more: Vec<u64>,
    started: Option<u64>,
    approaches: u8,
}

impl FishingSurvey {
    fn placement(&mut self, method: u16, spot: u32) -> &mut FishingPlacementSurvey {
        let placements = &mut self.placements;
        let index = placements
            .iter()
            .position(|row| row.method == method && row.spot == spot);
        let index = index.unwrap_or_else(|| {
            placements.push(FishingPlacementSurvey {
                method,
                spot,
                covered: 0,
                covered_more: Vec::new(),
                started: None,
                approaches: 0,
            });
            placements.len() - 1
        });
        &mut placements[index]
    }

    fn reset_live(&mut self, method: u16, spot: u32) {
        if let Some(row) = self
            .placements
            .iter_mut()
            .find(|row| row.method == method && row.spot == spot)
        {
            row.covered = 0;
            row.covered_more.fill(0);
            row.started = None;
        }
    }

    pub fn progress(&mut self) {
        self.placements.clear();
    }
}

/// Partition the content rectangle into view-sized cells. Each cell's stand
/// is the nearest point in its radius-one-safe observation rectangle, rather
/// than an NPC origin (which may be water or outside the required view).
fn observation_cells(bounds: SceneRegionInput) -> impl Iterator<Item = SceneRegionInput> + Clone {
    let columns = (bounds.max_x - bounds.min_x + OBSERVATION_WIDTH) / OBSERVATION_WIDTH;
    let rows = (bounds.max_z - bounds.min_z + OBSERVATION_WIDTH) / OBSERVATION_WIDTH;
    (0..rows).flat_map(move |row| {
        (0..columns).map(move |column| {
            let min_x = bounds.min_x + column * OBSERVATION_WIDTH;
            let min_z = bounds.min_z + row * OBSERVATION_WIDTH;
            SceneRegionInput {
                min_x,
                min_z,
                max_x: (min_x + OBSERVATION_WIDTH - 1).min(bounds.max_x),
                max_z: (min_z + OBSERVATION_WIDTH - 1).min(bounds.max_z),
                level: bounds.level,
            }
        })
    })
}

fn observation_stand(cell: SceneRegionInput, here: WorldTile) -> WorldTile {
    WorldTile {
        x: here.x.clamp(
            cell.max_x - OBSERVATION_RADIUS,
            cell.min_x + OBSERVATION_RADIUS,
        ),
        z: here.z.clamp(
            cell.max_z - OBSERVATION_RADIUS,
            cell.min_z + OBSERVATION_RADIUS,
        ),
        level: cell.level,
    }
}

/// Prefer the old ranked stand's legal radius-one arrivals. Only an unreachable
/// preferred tier permits the wider observation set, so reachable old choices
/// retain their work-area and resource-origin preference.
fn observation_goals(
    cells: impl Iterator<Item = SceneRegionInput> + Clone,
    collision: Option<nav_planner::contract::CollisionView<'_>>,
    preferred_stand: Option<WorldTile>,
) -> Result<WalkGoals, WalkGoalsError> {
    let capacity = cells
        .clone()
        .map(|cell| {
            let width = (2 * NPC_VIEW_RADIUS as i32 + cell.min_x - cell.max_x + 1) as usize;
            let height = (2 * NPC_VIEW_RADIUS as i32 + cell.min_z - cell.max_z + 1) as usize;
            width * height
        })
        .fold(0usize, usize::saturating_add)
        .min(WalkGoals::MAX + 1);
    let mut goals = Vec::with_capacity(capacity);
    for cell in cells {
        let radius = NPC_VIEW_RADIUS as i32;
        for x in cell.max_x - radius..=cell.min_x + radius {
            for z in cell.max_z - radius..=cell.min_z + radius {
                let tile = WorldTile {
                    x,
                    z,
                    level: cell.level,
                };
                if collision.is_some_and(|view| !view.standable(tile)) {
                    continue;
                }
                let key = (tile.level, tile.x, tile.z);
                if let Err(index) = goals
                    .binary_search_by_key(&key, |goal: &WorldTile| (goal.level, goal.x, goal.z))
                {
                    goals.insert(index, tile);
                    if goals.len() > WalkGoals::MAX {
                        return Err(WalkGoalsError::TooMany {
                            count: goals.len(),
                            limit: WalkGoals::MAX,
                        });
                    }
                }
            }
        }
    }
    if let Some(stand) = preferred_stand {
        let mut preferred = [stand; 9];
        let mut count = 0;
        let radius = i32::from(RESOURCE_APPROACH_RADIUS);
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let tile = WorldTile {
                    x: stand.x + dx,
                    z: stand.z + dz,
                    level: stand.level,
                };
                if collision.is_none_or(|view| view.standable(tile)) {
                    preferred[count] = tile;
                    count += 1;
                }
            }
        }
        WalkGoals::with_preferred(goals, &preferred[..count])
    } else {
        WalkGoals::new(goals)
    }
}

fn region_visible(bounds: SceneRegionInput, here: WorldTile) -> bool {
    bounds.level == here.level
        && [bounds.min_x, bounds.max_x]
            .into_iter()
            .all(|x| x.abs_diff(here.x) <= NPC_VIEW_RADIUS)
        && [bounds.min_z, bounds.max_z]
            .into_iter()
            .all(|z| z.abs_diff(here.z) <= NPC_VIEW_RADIUS)
}

impl FishingPlacementSurvey {
    fn observe(
        &mut self,
        bounds: SceneRegionInput,
        world: &WorldStateView,
        here: WorldTile,
        now: u64,
    ) {
        if self
            .started
            .is_some_and(|started| now.saturating_sub(started) > OBSERVATION_WINDOW_TICKS)
        {
            self.covered = 0;
            self.covered_more.fill(0);
            self.started = None;
        }
        for (index, cell) in observation_cells(bounds).enumerate() {
            if region_loaded(cell, world) && region_visible(cell, here) {
                self.started.get_or_insert(now);
                if index < u64::BITS as usize {
                    self.covered |= 1 << index;
                } else {
                    let word = index / u64::BITS as usize - 1;
                    if word >= self.covered_more.len() {
                        self.covered_more.resize(word + 1, 0);
                    }
                    self.covered_more[word] |= 1 << (index % u64::BITS as usize);
                }
            }
        }
    }

    fn unobserved(&self, index: usize) -> bool {
        if index < u64::BITS as usize {
            self.covered & (1 << index) == 0
        } else {
            self.covered_more
                .get(index / u64::BITS as usize - 1)
                .is_none_or(|word| word & (1 << (index % u64::BITS as usize)) == 0)
        }
    }

    fn unobserved_cells(
        &self,
        bounds: SceneRegionInput,
    ) -> impl Iterator<Item = SceneRegionInput> + Clone + '_ {
        observation_cells(bounds)
            .enumerate()
            .filter(|(index, _)| self.unobserved(*index))
            .map(|(_, cell)| cell)
    }

    fn next_stand(&self, bounds: SceneRegionInput, here: WorldTile) -> Option<WorldTile> {
        self.unobserved_cells(bounds)
            .map(|cell| observation_stand(cell, here))
            .min_by_key(|stand| distance(here, *stand))
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DangerFailure {
    Denied { zone: Arc<str> },
    Unavailable,
}

impl std::fmt::Display for DangerFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied { zone } => write!(
                formatter,
                "no safe resource access: danger zone {zone} is not allowed"
            ),
            Self::Unavailable => {
                formatter.write_str("no navigation data is available for the resource danger check")
            }
        }
    }
}

/// A selection-local borrow. Only a terminal rejection owns its zone label.
struct DangerCheck<'a> {
    query: Option<&'a dyn WalkDangerQuery>,
    rejected: Option<WalkDanger<'a>>,
}

impl<'a> DangerCheck<'a> {
    fn new(query: Option<&'a dyn WalkDangerQuery>) -> Self {
        Self {
            query,
            rejected: None,
        }
    }

    fn allows(
        &mut self,
        tile: WorldTile,
        entity: Option<EntityId>,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> bool {
        let loc_id = match entity {
            Some(EntityId::Loc(id)) => Some(id),
            _ => None,
        };
        let decision = self.query.map_or(WalkDanger::Unavailable, |query| {
            query.check(tile, loc_id, RESOURCE_APPROACH_RADIUS, arrival)
        });
        if decision == WalkDanger::Allowed {
            true
        } else {
            self.rejected.get_or_insert(decision);
            false
        }
    }

    fn allows_live(
        &mut self,
        tile: WorldTile,
        entity: EntityId,
        snapshot: Option<api::snapshot::SnapshotView<'_>>,
    ) -> bool {
        if !resource_arrived(snapshot, entity, tile) {
            return self.allows(
                tile,
                Some(entity),
                nav_planner::contract::ArrivalKind::Reach,
            );
        }
        let Some(query) = self.query else {
            return true;
        };
        let loc_id = match entity {
            EntityId::Loc(id) => Some(id),
            _ => None,
        };
        let decision = query.check(
            tile,
            loc_id,
            RESOURCE_APPROACH_RADIUS,
            nav_planner::contract::ArrivalKind::Reach,
        );
        if matches!(decision, WalkDanger::Denied { .. }) {
            self.rejected.get_or_insert(decision);
            false
        } else {
            // An arrived operation needs no navigation data, but physical
            // arrival must not override a known denied access policy.
            true
        }
    }

    fn failure(&self) -> Option<DangerFailure> {
        match self.rejected {
            Some(WalkDanger::Denied { zone }) => Some(DangerFailure::Denied {
                zone: Arc::from(zone),
            }),
            Some(WalkDanger::Unavailable) => Some(DangerFailure::Unavailable),
            Some(WalkDanger::Allowed) | None => None,
        }
    }
}

pub(super) fn resource_arrived(
    snapshot: Option<api::snapshot::SnapshotView<'_>>,
    entity: EntityId,
    target: WorldTile,
) -> bool {
    snapshot.is_some_and(|snapshot| {
        snapshot.local_player().is_some_and(|player| {
            crate::reach_rules::arrived(
                snapshot,
                player.value.player.network,
                target,
                i32::from(RESOURCE_APPROACH_RADIUS),
                match entity {
                    EntityId::Loc(id) => Some(id),
                    _ => None,
                },
            )
        })
    })
}

impl SelectedTarget {
    /// One approach policy for Gatherer and finite quest gathering.
    /// Unrestricted live NPC ops own client-side approach; locs settle at
    /// their footprint. Restricted approaches use only admitted access goals.
    /// Arrival uses the observed server position, never the rendered actor pose.
    pub(crate) fn approach(
        &self,
        snapshot: api::snapshot::SnapshotView<'_>,
        required_after: api::quest_progress::EvidenceStamp,
        walk_danger: Option<&dyn WalkDangerQuery>,
    ) -> Result<Option<crate::native::WalkRequest>, WalkGoalsError> {
        let observation_approach =
            self.class == PlacementClass::Unloaded && matches!(self.plan.entity, EntityId::Npc(_));
        let loc_id = match self.plan.entity {
            EntityId::Loc(id) => Some(id),
            _ => None,
        };
        let radius = if self.observation_goals.is_some() {
            0
        } else {
            RESOURCE_APPROACH_RADIUS
        };
        let arrival = if observation_approach {
            nav_planner::contract::ArrivalKind::Area
        } else {
            nav_planner::contract::ArrivalKind::Reach
        };
        let arrived = resource_arrived(Some(snapshot), self.plan.entity, self.plan.tile);
        let safe_goals = match walk_danger {
            Some(query) => match query.safe_access_goals(
                self.plan.tile,
                loc_id,
                radius,
                arrival,
                self.observation_goals.as_ref(),
            ) {
                Ok(goals) => goals,
                Err(_)
                    if arrived
                        && query.check(self.plan.tile, loc_id, radius, arrival)
                            == WalkDanger::Unavailable =>
                {
                    None
                }
                Err(error) => return Err(error),
            },
            None => None,
        };
        let needs_walk = if self.class == PlacementClass::Unloaded {
            true
        } else if let Some(goals) = safe_goals.as_ref() {
            snapshot
                .local_player()
                .is_none_or(|player| !goals.as_slice().contains(&player.value.player.network))
        } else {
            self.plan.npc_index < 0 && !arrived
        };
        Ok(needs_walk.then(|| {
            let restricted = safe_goals.is_some();
            crate::native::WalkRequest {
                dialogue_prefer: None,
                target: self.plan.tile,
                candidate_goals: safe_goals.or_else(|| self.observation_goals.clone()),
                loc_id: if restricted { None } else { loc_id },
                radius: if restricted { 0 } else { radius },
                arrival: if restricted {
                    nav_planner::contract::ArrivalKind::Area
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
        }))
    }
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

impl ResourceReturn {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReturnStand {
    Ready(WorldTile),
    Excluded(u64),
    Access,
    Metadata,
    Area,
    Collision,
}

const RETURN_UNAVAILABLE_COLLISION: &str = "no standable observation tile in the work area";
const RETURN_UNAVAILABLE_ACCESS: &str = "no accessible resource in the work area";
const RETURN_UNAVAILABLE_AREA: &str = "no resource placement in the work area";
const RETURN_UNAVAILABLE_METADATA: &str = "resource metadata does not name a usable target";

fn note_unavailable(slot: &mut Option<&'static str>, reason: &'static str) {
    const ORDER: [&str; 4] = [
        RETURN_UNAVAILABLE_COLLISION,
        RETURN_UNAVAILABLE_ACCESS,
        RETURN_UNAVAILABLE_AREA,
        RETURN_UNAVAILABLE_METADATA,
    ];
    let rank = |reason: &str| {
        ORDER
            .iter()
            .position(|entry| *entry == reason)
            .unwrap_or(ORDER.len())
    };
    if slot.is_none_or(|current| rank(reason) < rank(current)) {
        *slot = Some(reason);
    }
}

pub struct PlacementScene<'a> {
    pub world: &'a WorldStateView,
    pub locs: &'a [LocView],
    pub npcs: &'a [NpcView],
    pub hazard_npcs: &'a [i32],
}

type Candidate<'a> = (
    u16,
    &'a GatherMethod,
    &'a GatherSpot,
    PlacementClass,
    WorldTile,
    i32,
    i64,
);

/// Classify one fixed loc placement against the scene and its content-derived
/// replacement ids. Placements outside the observed rectangle are approached,
/// not treated as absent or depleted.
pub fn classify_placement(
    spot: &GatherSpot,
    method: &GatherMethod,
    scene: PlacementScene<'_>,
    avoided: &[AvoidedTile],
    now: u64,
) -> PlacementClass {
    let PlacementScene {
        world,
        locs,
        npcs,
        hazard_npcs,
    } = scene;
    if is_avoided(spot.origin, avoided, now) {
        return PlacementClass::Avoided;
    }
    if !tile_loaded(spot.origin, world) {
        return PlacementClass::Unloaded;
    }
    let Some(targets) = known_targets(method) else {
        return PlacementClass::Absent;
    };
    for loc in locs.iter().filter(|loc| loc.tile == spot.origin) {
        let Some(target) = targets.iter().find(|target| {
            matches!(target.respawn, Knowledge::Known(_))
                && matches!(target.entity, EntityId::Loc(id) if id == loc.id)
        }) else {
            continue;
        };
        return match target.class {
            TargetClass::Resource => PlacementClass::Live,
            TargetClass::Depleted => PlacementClass::Depleted,
            TargetClass::Hazard => PlacementClass::Hazard,
            TargetClass::Unclassified => PlacementClass::Absent,
        };
    }
    if has_hazard_npc(npcs, hazard_npcs, spot.origin) {
        return PlacementClass::Hazard;
    }
    PlacementClass::Absent
}

fn classify_fishing_placement(
    spot: &GatherSpot,
    method: &GatherMethod,
    scene: PlacementScene<'_>,
    here: WorldTile,
    avoided: &[AvoidedTile],
    now: u64,
) -> PlacementClass {
    if matches!(spot.entity, EntityId::Loc(_)) {
        return classify_placement(spot, method, scene, avoided, now);
    }
    let PlacementScene {
        world,
        npcs,
        hazard_npcs,
        ..
    } = scene;
    let Some(bounds) = movement_bounds(spot) else {
        return PlacementClass::Absent;
    };
    // Live actors were considered first. An exclusion or hazard in the
    // observed part of a moving spot's envelope says nothing about the rest.
    if !region_loaded(bounds, world) || !region_visible(bounds, here) {
        return PlacementClass::Unloaded;
    }
    if avoided
        .iter()
        .any(|entry| u64::from(entry.until) > now && region_contains(bounds, entry.tile))
    {
        return PlacementClass::Avoided;
    }
    let Some(targets) = known_targets(method) else {
        return PlacementClass::Absent;
    };
    for npc in npcs
        .iter()
        .filter(|npc| region_contains(bounds, npc.network))
    {
        let Some(id) = npc_type_id(npc) else {
            continue;
        };
        if let Some(target) = targets.iter().find(|target| {
            matches!(target.respawn, Knowledge::Known(_))
                && target.entity == EntityId::Npc(id)
                && matches!(target.class, TargetClass::Depleted | TargetClass::Hazard)
        }) {
            return match target.class {
                TargetClass::Depleted => PlacementClass::Depleted,
                TargetClass::Hazard => PlacementClass::Hazard,
                TargetClass::Resource | TargetClass::Unclassified => unreachable!(),
            };
        }
        if hazard_npcs.contains(&id) {
            return PlacementClass::Hazard;
        }
    }
    if npcs.iter().any(|npc| {
        region_contains(bounds, npc.network)
            && npc_type_id(npc).is_some_and(|id| {
                spot.entity == EntityId::Npc(id)
                    && targets.iter().any(|target| {
                        target.entity == EntityId::Npc(id)
                            && target.class == TargetClass::Resource
                            && matches!(target.respawn, Knowledge::Known(_))
                    })
            })
    }) {
        return PlacementClass::Live;
    }
    PlacementClass::Absent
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
        catalog,
        method_indices,
        settings,
        area,
        avoided,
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
    snapshot: api::snapshot::SnapshotView<'_>,
) -> SelectionResult {
    select_with_access(
        catalog,
        method_indices,
        settings,
        area,
        &[AvoidedTile::EMPTY; MAX_AVOID],
        observation,
        Some(snapshot),
    )
}

fn select_with_access(
    catalog: &GatherCatalog,
    method_indices: &[usize],
    settings: &GathererSettings,
    area: WorkArea,
    avoided: &[AvoidedTile],
    observation: SelectionObservation<'_>,
    quest_snapshot: Option<api::snapshot::SnapshotView<'_>>,
) -> SelectionResult {
    let access = if quest_snapshot.is_some() {
        AccessPolicy::Possible
    } else {
        AccessPolicy::Usable
    };
    let SelectionObservation {
        world,
        locs,
        npcs,
        here,
        now,
        skill_stat,
        fishing,
        collision,
        snapshot,
        walk_danger,
    } = observation;
    let preference = settings.target_preference_kind();
    let region = area.region();
    let mut absent: u16 = 0;
    let mut zone_gated: u16 = 0;
    let mut wait_until = now;
    let mut non_absent = false;
    let mut permanently_excluded = false;
    let mut record_wait = |until| {
        if until == u64::from(u32::MAX) {
            permanently_excluded = true;
        } else {
            non_absent = true;
            wait_until = wait_until.max(until);
        }
    };
    let mut blocked_stand = false;
    let mut best_live = None;
    let mut danger = DangerCheck::new(walk_danger);

    for &method_index in method_indices {
        let Some(method) = catalog.methods().get(method_index) else {
            continue;
        };
        if quest_snapshot.is_some_and(|snapshot| {
            !super::supply::method_ready(snapshot, method, true).is_ok_and(|ready| ready)
        }) {
            continue;
        }
        let Ok(method_index) = u16::try_from(method_index) else {
            continue;
        };
        if method.skill == GatherSkill::Fishing {
            let Some(spots) = complete_spots(method) else {
                continue;
            };
            for spot in spots.iter().filter(|spot| {
                fishing_spot_eligible(spot, area) && known_resource_target(method, spot.entity)
            }) {
                if !access_allowed(catalog, method, spot, access) {
                    zone_gated = zone_gated.saturating_add(1);
                    continue;
                }
                if matches!(spot.entity, EntityId::Loc(_)) {
                    if classify_placement(
                        spot,
                        method,
                        PlacementScene {
                            world,
                            locs,
                            npcs,
                            hazard_npcs: catalog.hazard_npcs(),
                        },
                        avoided,
                        now,
                    ) == PlacementClass::Live
                        && danger.allows_live(spot.origin, spot.entity, snapshot)
                    {
                        consider_candidate(
                            &mut best_live,
                            preference,
                            (
                                method_index,
                                method,
                                spot,
                                PlacementClass::Live,
                                spot.origin,
                                NO_NPC_INDEX,
                                distance(here, spot.origin),
                            ),
                            skill_stat,
                        );
                    }
                    continue;
                }
                let Some(bounds) = movement_bounds(spot) else {
                    continue;
                };
                for npc in npcs
                    .iter()
                    .filter(|npc| region_contains(bounds, npc.network))
                {
                    if access == AccessPolicy::Possible && !area.contains(npc.network) {
                        continue;
                    }
                    let Some(type_id) = npc_type_id(npc) else {
                        continue;
                    };
                    if spot.entity != EntityId::Npc(type_id)
                        || is_avoided(npc.network, avoided, now)
                    {
                        continue;
                    }
                    let Ok(index) = i32::try_from(npc.index) else {
                        continue;
                    };
                    if !danger.allows_live(npc.network, spot.entity, snapshot) {
                        continue;
                    }
                    fishing.reset_live(method_index, spot.id.0);
                    consider_candidate(
                        &mut best_live,
                        preference,
                        (
                            method_index,
                            method,
                            spot,
                            PlacementClass::Live,
                            npc.network,
                            index,
                            distance(here, npc.network),
                        ),
                        skill_stat,
                    );
                }
            }
        } else {
            let Ok(spots) = catalog.spots(method, &region) else {
                continue;
            };
            for spot in spots.filter(|spot| known_resource_target(method, spot.entity)) {
                if !access_allowed(catalog, method, spot, access) {
                    zone_gated = zone_gated.saturating_add(1);
                    continue;
                }
                if classify_placement(
                    spot,
                    method,
                    PlacementScene {
                        world,
                        locs,
                        npcs,
                        hazard_npcs: catalog.hazard_npcs(),
                    },
                    avoided,
                    now,
                ) == PlacementClass::Live
                {
                    if !danger.allows_live(spot.origin, spot.entity, snapshot) {
                        continue;
                    }
                    consider_candidate(
                        &mut best_live,
                        preference,
                        (
                            method_index,
                            method,
                            spot,
                            PlacementClass::Live,
                            spot.origin,
                            NO_NPC_INDEX,
                            distance(here, spot.origin),
                        ),
                        skill_stat,
                    );
                }
            }
        }
    }

    if let Some((method_index, method, spot, class, tile, npc_index, _)) = best_live {
        return SelectionResult {
            target: Some(SelectedTarget {
                plan: make_plan(
                    catalog,
                    method_index,
                    method,
                    spot,
                    tile,
                    npc_index,
                    skill_stat,
                ),
                class,
                observation_goals: None,
            }),
            outcome: Selection::Target(class),
            zone_gated,
        };
    }

    let mut best_unloaded = None;
    for &method_index in method_indices {
        let Some(method) = catalog.methods().get(method_index) else {
            continue;
        };
        if quest_snapshot.is_some_and(|snapshot| {
            !super::supply::method_ready(snapshot, method, true).is_ok_and(|ready| ready)
        }) {
            continue;
        }
        let Ok(method_index) = u16::try_from(method_index) else {
            continue;
        };
        if method.skill == GatherSkill::Fishing {
            let Some(spots) = complete_spots(method) else {
                continue;
            };
            for spot in spots.iter().filter(|spot| {
                fishing_spot_eligible(spot, area) && known_resource_target(method, spot.entity)
            }) {
                if catalog.access(method, spot).unwrap_or(Truth::False) != Truth::True {
                    continue;
                }
                let mut class = classify_fishing_placement(
                    spot,
                    method,
                    PlacementScene {
                        world,
                        locs,
                        npcs,
                        hazard_npcs: catalog.hazard_npcs(),
                    },
                    here,
                    avoided,
                    now,
                );
                let mut stand = spot.origin;
                if matches!(spot.entity, EntityId::Loc(_))
                    && !matches!(
                        class,
                        PlacementClass::Live | PlacementClass::Absent | PlacementClass::Avoided
                    )
                    && !danger.allows_live(spot.origin, spot.entity, snapshot)
                {
                    continue;
                }
                if matches!(spot.entity, EntityId::Npc(_))
                    && matches!(class, PlacementClass::Unloaded | PlacementClass::Absent)
                {
                    let bounds = movement_bounds(spot).expect("eligible fishing movement");
                    // Quest gather keeps only Live targets and discards any
                    // computed observation stand. Do not scan collision for a
                    // stand that will not be chosen.
                    if quest_snapshot.is_some() {
                        continue;
                    }
                    let survey = fishing.placement(method_index, spot.id.0);
                    survey.observe(bounds, world, here, now);
                    if survey.approaches >= MAX_FISHING_APPROACHES {
                        // Budget exhaustion is not proof of absence. Bound the
                        // unseen spot without another rectangle search.
                        class = PlacementClass::Avoided;
                    } else if let Some(next) = survey
                        .unobserved_cells(bounds)
                        .filter_map(|cell| {
                            let clamp = observation_stand(cell, here);
                            legal_fishing_return_stand(
                                cell,
                                here,
                                clamp,
                                area,
                                collision,
                                &mut danger,
                            )
                            .map(|stand| (stand, clamp))
                        })
                        .min_by_key(|(stand, clamp)| {
                            (distance(*clamp, *stand), distance(here, *stand))
                        })
                        .map(|(stand, _)| stand)
                    {
                        class = PlacementClass::Unloaded;
                        stand = next;
                    } else if survey.next_stand(bounds, here).is_some() {
                        blocked_stand = true;
                        continue;
                    } else {
                        class = PlacementClass::Absent;
                    }
                }
                match class {
                    PlacementClass::Unloaded => {
                        consider_candidate(
                            &mut best_unloaded,
                            preference,
                            (
                                method_index,
                                method,
                                spot,
                                class,
                                stand,
                                NO_NPC_INDEX,
                                distance(here, stand),
                            ),
                            skill_stat,
                        );
                    }
                    PlacementClass::Depleted | PlacementClass::Hazard | PlacementClass::Avoided => {
                        let respawn = u64::from(respawn_max(method, spot));
                        let until = match class {
                            PlacementClass::Hazard => {
                                now.saturating_add(respawn.max(HAZARD_WAIT_TICKS))
                            }
                            PlacementClass::Avoided => {
                                now.max(avoid_until(spot, method.skill, avoided))
                            }
                            _ => now.saturating_add(respawn),
                        };
                        record_wait(until);
                    }
                    PlacementClass::Absent => absent = absent.saturating_add(1),
                    PlacementClass::Live => {
                        // Allowed live actors returned in the first pass.
                    }
                }
            }
        } else {
            let Ok(spots) = catalog.spots(method, &region) else {
                continue;
            };
            for spot in spots.filter(|spot| known_resource_target(method, spot.entity)) {
                if catalog.access(method, spot).unwrap_or(Truth::False) != Truth::True {
                    continue;
                }
                let class = classify_placement(
                    spot,
                    method,
                    PlacementScene {
                        world,
                        locs,
                        npcs,
                        hazard_npcs: catalog.hazard_npcs(),
                    },
                    avoided,
                    now,
                );
                if !matches!(
                    class,
                    PlacementClass::Live | PlacementClass::Absent | PlacementClass::Avoided
                )
                    // A live scene can prove arrival at a replaced resource.
                    // Waiting there needs no navigation data.
                    && !danger.allows_live(spot.origin, spot.entity, snapshot)
                {
                    continue;
                }
                let respawn = u64::from(respawn_max(method, spot));
                match class {
                    PlacementClass::Unloaded => {
                        consider_candidate(
                            &mut best_unloaded,
                            preference,
                            (
                                method_index,
                                method,
                                spot,
                                class,
                                spot.origin,
                                NO_NPC_INDEX,
                                distance(here, spot.origin),
                            ),
                            skill_stat,
                        );
                    }
                    PlacementClass::Depleted | PlacementClass::Hazard | PlacementClass::Avoided => {
                        let until = match class {
                            PlacementClass::Hazard => {
                                now.saturating_add(respawn.max(HAZARD_WAIT_TICKS))
                            }
                            PlacementClass::Avoided => {
                                now.max(avoid_until(spot, method.skill, avoided))
                            }
                            _ => now.saturating_add(respawn),
                        };
                        record_wait(until);
                    }
                    PlacementClass::Absent => absent = absent.saturating_add(1),
                    // Allowed live locs returned in the first pass.
                    PlacementClass::Live => {}
                }
            }
        }
    }

    if let Some((method_index, method, spot, class, tile, npc_index, _)) = best_unloaded {
        let plan = make_plan(
            catalog,
            method_index,
            method,
            spot,
            tile,
            npc_index,
            skill_stat,
        );
        let mut goals = None;
        if matches!(spot.entity, EntityId::Npc(_)) {
            let survey = fishing.placement(method_index, spot.id.0);
            let bounds = movement_bounds(spot).expect("eligible fishing movement");
            match observation_goals(survey.unobserved_cells(bounds), collision, Some(tile)) {
                Ok(candidates) => goals = Some(candidates),
                Err(error) => {
                    return SelectionResult {
                        target: None,
                        outcome: if error == WalkGoalsError::Empty {
                            Selection::NoStand
                        } else {
                            Selection::InvalidGoals(error)
                        },
                        zone_gated,
                    };
                }
            }
            survey.approaches = survey.approaches.saturating_add(1);
        }
        return SelectionResult {
            target: Some(SelectedTarget {
                plan,
                class,
                observation_goals: goals,
            }),
            outcome: Selection::Target(class),
            zone_gated,
        };
    }
    if !non_absent {
        if let Some(failure) = danger.failure() {
            return SelectionResult {
                target: None,
                outcome: Selection::Danger(failure),
                zone_gated,
            };
        }
    }
    if blocked_stand && !non_absent {
        return SelectionResult {
            target: None,
            outcome: Selection::NoStand,
            zone_gated,
        };
    }
    if !non_absent && absent > 0 {
        return SelectionResult {
            target: None,
            outcome: Selection::Absent { absent },
            zone_gated,
        };
    }
    // A shunned target must not hide another placement's finite respawn or
    // temporary absence. Report permanent exhaustion only when nothing can return.
    if !non_absent && permanently_excluded {
        wait_until = u64::from(u32::MAX);
    }
    SelectionResult {
        target: None,
        outcome: Selection::Exhausted { wait_until, absent },
        zone_gated,
    }
}

/// Banking can end inside the gathering bound while its resources remain
/// unobserved. Return to a selected placement's observation stand at the
/// resource site — inside the gathering area or next to the resource — not
/// a point clamped toward the player's current tile, the work-area centroid,
/// or a fishing actor's occupied tile.
pub fn resource_return_target(
    catalog: &GatherCatalog,
    method_indices: &[usize],
    settings: &GathererSettings,
    area: WorkArea,
    observation: ReturnObservation<'_>,
) -> ResourceReturn {
    let preference = settings.target_preference_kind();
    let mut best = None;
    let mut excluded_until: Option<u64> = None;
    let mut unavailable = None;
    let mut danger = DangerCheck::new(observation.walk_danger);
    for &method_index in method_indices {
        let Some(method) = catalog.methods().get(method_index) else {
            note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_METADATA);
            continue;
        };
        let Ok(method_index) = u16::try_from(method_index) else {
            note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_METADATA);
            continue;
        };
        if method.skill == GatherSkill::Fishing {
            let Some(spots) = complete_spots(method) else {
                note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_METADATA);
                continue;
            };
            for spot in spots {
                match fishing_return_stand(catalog, method, spot, area, &observation, &mut danger) {
                    ReturnStand::Ready(stand) => consider_candidate(
                        &mut best,
                        preference,
                        (
                            method_index,
                            method,
                            spot,
                            PlacementClass::Unloaded,
                            stand,
                            NO_NPC_INDEX,
                            distance(observation.here, stand),
                        ),
                        observation.skill_stat,
                    ),
                    ReturnStand::Excluded(until) => {
                        excluded_until =
                            Some(excluded_until.map_or(until, |current| current.min(until)));
                    }
                    ReturnStand::Access => {
                        note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_ACCESS);
                    }
                    ReturnStand::Metadata => {
                        note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_METADATA);
                    }
                    ReturnStand::Area => {
                        note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_AREA);
                    }
                    ReturnStand::Collision => {
                        note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_COLLISION);
                    }
                }
            }
        } else {
            let Ok(spots) = catalog.spots(method, &area.region()) else {
                note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_AREA);
                continue;
            };
            let mut saw_spot = false;
            for spot in spots {
                saw_spot = true;
                if !known_resource_target(method, spot.entity) {
                    note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_METADATA);
                    continue;
                }
                if catalog.access(method, spot).unwrap_or(Truth::False) != Truth::True {
                    note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_ACCESS);
                    continue;
                }
                if !has_area_arrival(observation.collision, spot.origin) {
                    note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_COLLISION);
                    continue;
                }
                let until = avoid_until(spot, method.skill, observation.avoided);
                if until > observation.now {
                    excluded_until =
                        Some(excluded_until.map_or(until, |current| current.min(until)));
                    continue;
                }
                if !danger.allows(spot.origin, None, nav_planner::contract::ArrivalKind::Area) {
                    continue;
                }
                consider_candidate(
                    &mut best,
                    preference,
                    (
                        method_index,
                        method,
                        spot,
                        PlacementClass::Unloaded,
                        spot.origin,
                        NO_NPC_INDEX,
                        distance(observation.here, spot.origin),
                    ),
                    observation.skill_stat,
                );
            }
            if !saw_spot {
                note_unavailable(&mut unavailable, RETURN_UNAVAILABLE_AREA);
            }
        }
    }
    if let Some((method_index, method, spot, _, tile, npc_index, _)) = best {
        let plan = make_plan(
            catalog,
            method_index,
            method,
            spot,
            tile,
            npc_index,
            observation.skill_stat,
        );
        let mut goals = None;
        if matches!(spot.entity, EntityId::Npc(_)) {
            let bounds = movement_bounds(spot).expect("eligible fishing movement");
            match observation_goals(observation_cells(bounds), observation.collision, Some(tile)) {
                Ok(candidates) => goals = Some(candidates),
                Err(WalkGoalsError::Empty) => {
                    return ResourceReturn::Unavailable {
                        reason: RETURN_UNAVAILABLE_COLLISION,
                    };
                }
                Err(error) => return ResourceReturn::InvalidGoals(error),
            }
        }
        ResourceReturn::Ready(SelectedTarget {
            plan,
            class: PlacementClass::Unloaded,
            observation_goals: goals,
        })
    } else if let Some(until) = excluded_until {
        ResourceReturn::ExcludedUntil { until }
    } else if let Some(failure) = danger.failure() {
        ResourceReturn::Danger(failure)
    } else {
        ResourceReturn::Unavailable {
            reason: unavailable.unwrap_or(RETURN_UNAVAILABLE_METADATA),
        }
    }
}

fn fishing_return_stand(
    catalog: &GatherCatalog,
    method: &GatherMethod,
    spot: &GatherSpot,
    area: WorkArea,
    observation: &ReturnObservation<'_>,
    danger: &mut DangerCheck<'_>,
) -> ReturnStand {
    if !known_resource_target(method, spot.entity) {
        return ReturnStand::Metadata;
    }
    if catalog.access(method, spot).unwrap_or(Truth::False) != Truth::True {
        return ReturnStand::Access;
    }
    if !fishing_spot_eligible(spot, area) {
        return ReturnStand::Area;
    }
    let until = avoid_until(spot, method.skill, observation.avoided);
    if until > observation.now {
        return ReturnStand::Excluded(until);
    }
    if matches!(spot.entity, EntityId::Loc(_)) {
        return if has_area_arrival(observation.collision, spot.origin)
            && danger.allows(spot.origin, None, nav_planner::contract::ArrivalKind::Area)
        {
            ReturnStand::Ready(spot.origin)
        } else {
            ReturnStand::Collision
        };
    }
    // Observe the resource from the resource, never from `here`. Clamping
    // toward the player is how a Draynor bank trip lands a stand inside the
    // booth (the spots sit inside NPC view of the interior). Packed Area
    // goals reuse `standable` over radius one; an all-water origin clamp is
    // replaced by the nearest observation-safe stand Walk can arrive at.
    let Some(bounds) = movement_bounds(spot) else {
        return ReturnStand::Metadata;
    };
    observation_cells(bounds)
        .filter_map(|cell| {
            legal_fishing_return_stand(
                cell,
                spot.origin,
                spot.origin,
                area,
                observation.collision,
                danger,
            )
        })
        .min_by_key(|stand| {
            (
                i64::from(!area.contains(*stand)),
                distance(spot.origin, *stand),
            )
        })
        .map(ReturnStand::Ready)
        .unwrap_or(ReturnStand::Collision)
}

fn has_area_arrival(
    collision: Option<nav_planner::contract::CollisionView<'_>>,
    stand: WorldTile,
) -> bool {
    collision.is_none_or(|view| view.area_has_goal(stand, RESOURCE_APPROACH_RADIUS))
}

/// Preferred observation stand for one cell, then a legal Area-arrival
/// stand in that cell's observation rectangle ranked by `rank_by` (ties by
/// `origin`). Shared by the initial unloaded approach (`rank_by` = the
/// player-clamped stand) and the bank-return path (`rank_by` = the spot
/// origin, matching prior return ranking).
fn legal_fishing_return_stand(
    cell: SceneRegionInput,
    origin: WorldTile,
    rank_by: WorldTile,
    area: WorkArea,
    collision: Option<nav_planner::contract::CollisionView<'_>>,
    danger: &mut DangerCheck<'_>,
) -> Option<WorldTile> {
    if danger.query.is_none() {
        danger.rejected.get_or_insert(WalkDanger::Unavailable);
        return None;
    }
    let preferred = observation_stand(cell, origin);
    if has_area_arrival(collision, preferred)
        && danger.allows(preferred, None, nav_planner::contract::ArrivalKind::Area)
    {
        return Some(preferred);
    }
    let min_x = cell.max_x - OBSERVATION_RADIUS;
    let max_x = cell.min_x + OBSERVATION_RADIUS;
    let min_z = cell.max_z - OBSERVATION_RADIUS;
    let max_z = cell.min_z + OBSERVATION_RADIUS;
    if min_x > max_x || min_z > max_z {
        return None;
    }
    let mut best = None;
    for x in min_x..=max_x {
        for z in min_z..=max_z {
            let stand = WorldTile {
                x,
                z,
                level: cell.level,
            };
            if !has_area_arrival(collision, stand)
                || !danger.allows(stand, None, nav_planner::contract::ArrivalKind::Area)
            {
                continue;
            }
            let key = (
                i64::from(!area.contains(stand)),
                distance(rank_by, stand),
                distance(origin, stand),
            );
            if best.as_ref().is_none_or(|(_, current)| key < *current) {
                best = Some((stand, key));
            }
        }
    }
    best.map(|(stand, _)| stand)
}

fn consider_candidate<'a>(
    best: &mut Option<Candidate<'a>>,
    preference: TargetPreference,
    candidate: Candidate<'a>,
    skill_stat: i32,
) {
    let (method_index, method, spot, class, tile, npc_index, candidate_distance) = candidate;
    let better = better_candidate(
        preference,
        best.as_ref()
            .map(|(_, current_method, current_spot, _, _, _, distance)| {
                (
                    i64::from(method_level(current_method, skill_stat)),
                    *distance,
                    current_spot.id.0,
                )
            }),
        method,
        skill_stat,
        candidate_distance,
        spot.id.0,
    );
    if better {
        *best = Some((
            method_index,
            method,
            spot,
            class,
            tile,
            npc_index,
            candidate_distance,
        ));
    }
}

fn complete_spots(method: &GatherMethod) -> Option<&[GatherSpot]> {
    match &method.spots {
        Knowledge::Known(spots) => Some(spots),
        Knowledge::Partial { .. } | Knowledge::Unknown(_) => None,
    }
}

fn known_resource_target(method: &GatherMethod, entity: EntityId) -> bool {
    known_targets(method).is_some_and(|targets| {
        targets.iter().any(|target| {
            target.entity == entity
                && target.class == TargetClass::Resource
                && matches!(target.respawn, Knowledge::Known(_))
        })
    })
}

fn movement_bounds(spot: &GatherSpot) -> Option<SceneRegionInput> {
    match &spot.movement {
        Knowledge::Known(Some(region)) => Some(*region),
        Knowledge::Known(None) => Some(SceneRegionInput {
            min_x: spot.origin.x,
            min_z: spot.origin.z,
            max_x: spot.origin.x,
            max_z: spot.origin.z,
            level: spot.origin.level,
        }),
        Knowledge::Partial { .. } | Knowledge::Unknown(_) => None,
    }
}

fn fishing_spot_eligible(spot: &GatherSpot, area: WorkArea) -> bool {
    movement_bounds(spot).is_some_and(|bounds| regions_intersect(bounds, area.region()))
}

fn regions_intersect(a: SceneRegionInput, b: SceneRegionInput) -> bool {
    a.level == b.level
        && a.min_x <= b.max_x
        && b.min_x <= a.max_x
        && a.min_z <= b.max_z
        && b.min_z <= a.max_z
}

fn region_contains(region: SceneRegionInput, tile: WorldTile) -> bool {
    region.level == tile.level
        && (region.min_x..=region.max_x).contains(&tile.x)
        && (region.min_z..=region.max_z).contains(&tile.z)
}

fn region_loaded(region: SceneRegionInput, world: &WorldStateView) -> bool {
    region.level == world.level
        && region.min_x >= world.map_base_x
        && region.max_x < world.map_base_x.saturating_add(104)
        && region.min_z >= world.map_base_z
        && region.max_z < world.map_base_z.saturating_add(104)
}

pub(super) fn tile_loaded(tile: WorldTile, world: &WorldStateView) -> bool {
    tile.level == world.level
        && tile.x >= world.map_base_x
        && tile.x < world.map_base_x.saturating_add(104)
        && tile.z >= world.map_base_z
        && tile.z < world.map_base_z.saturating_add(104)
}

fn npc_type_id(npc: &NpcView) -> Option<i32> {
    i32::try_from(npc.r#type?).ok()
}

fn has_hazard_npc(npcs: &[NpcView], hazard_npcs: &[i32], tile: WorldTile) -> bool {
    npcs.iter().any(|npc| {
        npc.network == tile && npc_type_id(npc).is_some_and(|id| hazard_npcs.contains(&id))
    })
}

fn is_avoided(tile: WorldTile, avoided: &[AvoidedTile], now: u64) -> bool {
    avoided
        .iter()
        .any(|entry| u64::from(entry.until) > now && entry.tile == tile)
}

fn avoid_until(spot: &GatherSpot, skill: GatherSkill, avoided: &[AvoidedTile]) -> u64 {
    avoided
        .iter()
        .filter(|entry| {
            entry.until > 0
                && if skill == GatherSkill::Fishing {
                    movement_bounds(spot).is_some_and(|bounds| region_contains(bounds, entry.tile))
                } else {
                    entry.tile == spot.origin
                }
        })
        .map(|entry| u64::from(entry.until))
        .max()
        .unwrap_or(0)
}

fn better_candidate(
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

fn access_allowed(
    catalog: &GatherCatalog,
    method: &GatherMethod,
    spot: &GatherSpot,
    policy: AccessPolicy,
) -> bool {
    match catalog.access(method, spot) {
        Ok(Truth::True) => true,
        Ok(Truth::Unknown) => policy == AccessPolicy::Possible,
        Ok(Truth::False) | Err(_) => false,
    }
}

fn known_targets(method: &GatherMethod) -> Option<&[api::gather_methods::GatherTarget]> {
    match &method.targets {
        Knowledge::Known(rows) => Some(rows),
        Knowledge::Partial { known, .. } => Some(known),
        Knowledge::Unknown(_) => None,
    }
}

fn respawn_max(method: &GatherMethod, spot: &GatherSpot) -> u32 {
    let Some(targets) = known_targets(method) else {
        return 0;
    };
    let Some(target) = targets.iter().find(|target| {
        target.entity == spot.entity && matches!(target.respawn, Knowledge::Known(_))
    }) else {
        return 0;
    };
    let Knowledge::Known(Some(fact)) = &target.respawn else {
        return 0;
    };
    let Knowledge::Known(scale) = &fact.scale else {
        return 0;
    };
    scale.max_ticks
}

fn make_plan(
    catalog: &GatherCatalog,
    method_index: u16,
    method: &GatherMethod,
    spot: &GatherSpot,
    tile: WorldTile,
    npc_index: i32,
    skill_stat: i32,
) -> TargetPlan {
    let (op_slot, op_label) = catalog.op(method).ok().flatten().unwrap_or((1, "Mine"));
    let _ = op_slot;
    let mut products = [0; MAX_PRODUCTS];
    let mut products_len = 0;
    for product in known_rows(&method.products).iter() {
        if products_len == MAX_PRODUCTS {
            break;
        }
        if !products[..products_len].contains(&product.item) {
            products[products_len] = product.item;
            products_len += 1;
        }
    }
    if method.skill == GatherSkill::Mining {
        for &gem in catalog.incidental_gem_ids() {
            if products_len == MAX_PRODUCTS {
                break;
            }
            if !products[..products_len].contains(&gem) {
                products[products_len] = gem;
                products_len += 1;
            }
        }
    }
    let alias = catalog
        .alias(spot.entity)
        .or_else(|| catalog.alias(target_entity(method)))
        .unwrap_or(method.id.0.as_ref());
    TargetPlan {
        entity: spot.entity,
        tile,
        op: Arc::from(op_label),
        alias: Arc::from(alias),
        products,
        products_len: products_len as u8,
        skill_stat,
        method_index,
        npc_index,
    }
}

fn target_entity(method: &GatherMethod) -> EntityId {
    known_targets(method)
        .and_then(|rows| rows.first())
        .map_or(EntityId::Loc(-1), |target| target.entity)
}

fn distance(a: WorldTile, b: WorldTile) -> i64 {
    if a.level != b.level {
        return i64::MAX;
    }
    i64::from((a.x - b.x).abs().max((a.z - b.z).abs()))
}
