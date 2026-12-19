//! One selection: a live pass over every placement, then, only when no live
//! placement is takeable, an unloaded pass that may need an observation walk.

use super::candidate::{consider_candidate, Pick};
use super::catalog::{
    access_allowed, fishing_pass_spots, known_resource_target, make_plan, npc_type_id, respawn_max,
};
use super::classify::{
    classify_fishing_placement, classify_placement_indexed, FishingClassifyCtx, SceneIndex,
};
use super::danger::DangerCheck;
use super::region::{avoid_until, is_avoided, movement_bounds, region_contains};
use super::survey::{next_fishing_stand, observation_goals};
use super::{
    AvoidedTile, PlacementClass, PlacementScene, SelectedTarget, Selection, SelectionObservation,
    SelectionResult, HAZARD_WAIT_TICKS, MAX_FISHING_APPROACHES, NO_NPC_INDEX,
};
use crate::gatherer::area::WorkArea;
use crate::gatherer::settings::{GathererSettings, TargetPreference};
use crate::native::WalkGoalsError;
use api::gather_methods::{AccessPolicy, GatherCatalog, GatherMethod, GatherSkill, GatherSpot};
use api::selected::{EntityId, Truth};
use api::snapshot::{SnapshotView, WorldTile};

/// What one selection reads: the catalog, the method indices in preference
/// order, the settings and work area, and the avoid windows.
pub(super) struct Query<'a> {
    pub(super) catalog: &'a GatherCatalog,
    pub(super) method_indices: &'a [usize],
    pub(super) settings: &'a GathererSettings,
    pub(super) area: WorkArea,
    pub(super) avoided: &'a [AvoidedTile],
}

/// The wait the pass has recorded: the latest finite deadline, whether any
/// placement is merely non-absent, and whether one is permanently excluded.
#[derive(Clone, Copy)]
struct WaitRecord {
    until: u64,
    non_absent: bool,
    permanently_excluded: bool,
}

impl WaitRecord {
    fn new(now: u64) -> Self {
        Self {
            until: now,
            non_absent: false,
            permanently_excluded: false,
        }
    }

    fn record(&mut self, until: u64) {
        if until == u64::from(u32::MAX) {
            self.permanently_excluded = true;
        } else {
            self.non_absent = true;
            self.until = self.until.max(until);
        }
    }
}

/// The wait deadline for a placement the pass cannot take now.
fn blocked_until(
    class: PlacementClass,
    method: &GatherMethod,
    spot: &GatherSpot,
    now: u64,
    avoided: &[AvoidedTile],
) -> u64 {
    let respawn = u64::from(respawn_max(method, spot));
    match class {
        PlacementClass::Hazard => now.saturating_add(respawn.max(HAZARD_WAIT_TICKS)),
        PlacementClass::Avoided => now.max(avoid_until(spot, method.skill, avoided)),
        _ => now.saturating_add(respawn),
    }
}

/// Selection state shared by the live and unloaded passes.
struct Scan<'a> {
    catalog: &'a GatherCatalog,
    area: WorkArea,
    avoided: &'a [AvoidedTile],
    preference: TargetPreference,
    access: AccessPolicy,
    obs: SelectionObservation<'a>,
    scene_index: SceneIndex,
    quest: Option<SnapshotView<'a>>,
    danger: DangerCheck<'a>,
    wait: WaitRecord,
    absent: u16,
    zone_gated: u16,
    blocked_stand: bool,
    best_live: Option<Pick<'a>>,
    best_unloaded: Option<Pick<'a>>,
}

pub(super) fn select_with_access(
    query: Query<'_>,
    observation: SelectionObservation<'_>,
    quest: Option<SnapshotView<'_>>,
) -> SelectionResult {
    let method_indices = query.method_indices;
    let mut scan = Scan::new(query, observation, quest);
    scan.live_pass(method_indices);
    if let Some(best) = scan.best_live.take() {
        return scan.live_result(best);
    }
    scan.unloaded_pass(method_indices);
    scan.finish()
}

impl<'a> Scan<'a> {
    fn new(
        query: Query<'a>,
        observation: SelectionObservation<'a>,
        quest: Option<SnapshotView<'a>>,
    ) -> Self {
        let access = if quest.is_some() {
            AccessPolicy::Possible
        } else {
            AccessPolicy::Usable
        };
        let scene_index = SceneIndex::build(PlacementScene {
            world: observation.world,
            locs: observation.locs,
            npcs: observation.npcs,
            hazard_npcs: query.catalog.hazard_npcs(),
        });
        Self {
            catalog: query.catalog,
            area: query.area,
            avoided: query.avoided,
            preference: query.settings.target_preference_kind(),
            access,
            danger: DangerCheck::new(observation.walk_danger),
            wait: WaitRecord::new(observation.now),
            obs: observation,
            scene_index,
            quest,
            absent: 0,
            zone_gated: 0,
            blocked_stand: false,
            best_live: None,
            best_unloaded: None,
        }
    }

    fn scene(&self) -> PlacementScene<'a> {
        PlacementScene {
            world: self.obs.world,
            locs: self.obs.locs,
            npcs: self.obs.npcs,
            hazard_npcs: self.catalog.hazard_npcs(),
        }
    }

    fn classify(&self, spot: &GatherSpot, method: &GatherMethod) -> PlacementClass {
        classify_placement_indexed(
            spot,
            method,
            self.scene(),
            &self.scene_index,
            self.avoided,
            self.obs.now,
        )
    }

    /// The method at `index` when the pass may use it: it exists, its id fits
    /// `u16`, and a quest pass finds it ready.
    fn pass_method(&self, index: usize) -> Option<(u16, &'a GatherMethod)> {
        let method = self.catalog.methods().get(index)?;
        if let Some(snapshot) = self.quest {
            if !crate::gatherer::supply::method_ready(snapshot, method, true)
                .is_ok_and(|ready| ready)
            {
                return None;
            }
        }
        Some((u16::try_from(index).ok()?, method))
    }

    fn take_live(&mut self, pick: Pick<'a>) {
        consider_candidate(
            &mut self.best_live,
            self.preference,
            self.obs.skill_stat,
            self.obs.here,
            pick,
        );
    }

    fn live_pass(&mut self, method_indices: &[usize]) {
        for &index in method_indices {
            let Some((method_index, method)) = self.pass_method(index) else {
                continue;
            };
            if method.skill == GatherSkill::Fishing {
                self.live_fishing(method_index, method);
            } else {
                self.live_spots(method_index, method);
            }
        }
    }

    fn live_fishing(&mut self, method_index: u16, method: &'a GatherMethod) {
        let Some(spots) = fishing_pass_spots(method, self.area) else {
            return;
        };
        for spot in spots {
            self.live_fishing_spot(method_index, method, spot);
        }
    }

    fn live_fishing_spot(
        &mut self,
        method_index: u16,
        method: &'a GatherMethod,
        spot: &'a GatherSpot,
    ) {
        if !access_allowed(self.catalog, method, spot, self.access) {
            self.zone_gated = self.zone_gated.saturating_add(1);
            return;
        }
        if matches!(spot.entity, EntityId::Loc(_)) {
            if self.classify(spot, method) == PlacementClass::Live
                && self
                    .danger
                    .allows_live(spot.origin, spot.entity, self.obs.snapshot)
            {
                self.take_live(Pick {
                    method_index,
                    method,
                    spot,
                    class: PlacementClass::Live,
                    tile: spot.origin,
                    npc_index: NO_NPC_INDEX,
                });
            }
            return;
        }
        self.live_fishing_npcs(method_index, method, spot);
    }

    /// Live moving actors of the spot's type inside its envelope.
    fn live_fishing_npcs(
        &mut self,
        method_index: u16,
        method: &'a GatherMethod,
        spot: &'a GatherSpot,
    ) {
        let Some(bounds) = movement_bounds(spot) else {
            return;
        };
        let npcs = self.obs.npcs;
        for npc in npcs
            .iter()
            .filter(|npc| region_contains(bounds, npc.network))
        {
            if self.access == AccessPolicy::Possible && !self.area.contains(npc.network) {
                continue;
            }
            let Some(type_id) = npc_type_id(npc) else {
                continue;
            };
            if spot.entity != EntityId::Npc(type_id)
                || is_avoided(npc.network, self.avoided, self.obs.now)
            {
                continue;
            }
            let Ok(index) = i32::try_from(npc.index) else {
                continue;
            };
            if !self
                .danger
                .allows_live(npc.network, spot.entity, self.obs.snapshot)
            {
                continue;
            }
            self.obs.fishing.reset_live(method_index, spot.id.0);
            self.take_live(Pick {
                method_index,
                method,
                spot,
                class: PlacementClass::Live,
                tile: npc.network,
                npc_index: index,
            });
        }
    }

    fn live_spots(&mut self, method_index: u16, method: &'a GatherMethod) {
        let catalog = self.catalog;
        let region = self.area.region();
        let Ok(spots) = catalog.spots(method, &region) else {
            return;
        };
        for spot in spots.filter(|spot| known_resource_target(method, spot.entity)) {
            if !access_allowed(catalog, method, spot, self.access) {
                self.zone_gated = self.zone_gated.saturating_add(1);
                continue;
            }
            if self.classify(spot, method) == PlacementClass::Live
                && self
                    .danger
                    .allows_live(spot.origin, spot.entity, self.obs.snapshot)
            {
                self.take_live(Pick {
                    method_index,
                    method,
                    spot,
                    class: PlacementClass::Live,
                    tile: spot.origin,
                    npc_index: NO_NPC_INDEX,
                });
            }
        }
    }

    fn unloaded_pass(&mut self, method_indices: &[usize]) {
        for &index in method_indices {
            let Some((method_index, method)) = self.pass_method(index) else {
                continue;
            };
            if method.skill == GatherSkill::Fishing {
                self.unloaded_fishing(method_index, method);
            } else {
                self.unloaded_spots(method_index, method);
            }
        }
    }

    fn unloaded_fishing(&mut self, method_index: u16, method: &'a GatherMethod) {
        let Some(spots) = fishing_pass_spots(method, self.area) else {
            return;
        };
        for spot in spots {
            self.unloaded_fishing_spot(method_index, method, spot);
        }
    }

    fn unloaded_fishing_spot(
        &mut self,
        method_index: u16,
        method: &'a GatherMethod,
        spot: &'a GatherSpot,
    ) {
        if self.catalog.access(method, spot).unwrap_or(Truth::False) != Truth::True {
            return;
        }
        let mut class = classify_fishing_placement(
            spot,
            method,
            FishingClassifyCtx {
                scene: self.scene(),
                index: &self.scene_index,
                here: self.obs.here,
                avoided: self.avoided,
                now: self.obs.now,
            },
        );
        let mut stand = spot.origin;
        if matches!(spot.entity, EntityId::Loc(_)) && !self.unloaded_admitted(spot, class) {
            return;
        }
        if matches!(spot.entity, EntityId::Npc(_))
            && matches!(class, PlacementClass::Unloaded | PlacementClass::Absent)
        {
            let Some((next_class, next_stand)) = self.fishing_stand(method_index, spot) else {
                return;
            };
            class = next_class;
            stand = next_stand;
        }
        self.tally(method_index, method, spot, class, stand);
    }

    /// The observation stand for a moving spot that is unloaded or absent, or
    /// `None` when this spot is skipped for this pass.
    fn fishing_stand(
        &mut self,
        method_index: u16,
        spot: &'a GatherSpot,
    ) -> Option<(PlacementClass, WorldTile)> {
        let bounds = movement_bounds(spot).expect("eligible fishing movement");
        if self.quest.is_some() {
            return None;
        }
        let here = self.obs.here;
        let now = self.obs.now;
        let survey = self.obs.fishing.placement(method_index, spot.id.0);
        survey.observe(bounds, self.obs.world, here, now);
        if survey.approaches >= MAX_FISHING_APPROACHES {
            return Some((PlacementClass::Avoided, spot.origin));
        }
        if let Some(next) = next_fishing_stand(
            survey,
            bounds,
            here,
            self.area,
            self.obs.collision,
            &mut self.danger,
        ) {
            return Some((PlacementClass::Unloaded, next));
        }
        if survey.next_stand(bounds, here).is_some() {
            self.blocked_stand = true;
            return None;
        }
        Some((PlacementClass::Absent, spot.origin))
    }

    fn unloaded_spots(&mut self, method_index: u16, method: &'a GatherMethod) {
        let catalog = self.catalog;
        let region = self.area.region();
        let Ok(spots) = catalog.spots(method, &region) else {
            return;
        };
        for spot in spots.filter(|spot| known_resource_target(method, spot.entity)) {
            self.unloaded_spot(method_index, method, spot);
        }
    }

    fn unloaded_spot(&mut self, method_index: u16, method: &'a GatherMethod, spot: &'a GatherSpot) {
        if self.catalog.access(method, spot).unwrap_or(Truth::False) != Truth::True {
            return;
        }
        let class = self.classify(spot, method);
        if !self.unloaded_admitted(spot, class) {
            return;
        }
        self.tally(method_index, method, spot, class, spot.origin);
    }

    /// A live scene can prove arrival at a replaced resource, and waiting there
    /// needs no navigation data; every other class needs a safe approach.
    fn unloaded_admitted(&mut self, spot: &GatherSpot, class: PlacementClass) -> bool {
        matches!(
            class,
            PlacementClass::Live | PlacementClass::Absent | PlacementClass::Avoided
        ) || self
            .danger
            .allows_live(spot.origin, spot.entity, self.obs.snapshot)
    }

    fn tally(
        &mut self,
        method_index: u16,
        method: &'a GatherMethod,
        spot: &'a GatherSpot,
        class: PlacementClass,
        stand: WorldTile,
    ) {
        match class {
            PlacementClass::Unloaded => {
                let pick = Pick {
                    method_index,
                    method,
                    spot,
                    class,
                    tile: stand,
                    npc_index: NO_NPC_INDEX,
                };
                consider_candidate(
                    &mut self.best_unloaded,
                    self.preference,
                    self.obs.skill_stat,
                    self.obs.here,
                    pick,
                );
            }
            PlacementClass::Depleted | PlacementClass::Hazard | PlacementClass::Avoided => {
                let until = blocked_until(class, method, spot, self.obs.now, self.avoided);
                self.wait.record(until);
            }
            PlacementClass::Absent => self.absent = self.absent.saturating_add(1),
            PlacementClass::Live => {}
        }
    }

    fn outcome(&self, outcome: Selection) -> SelectionResult {
        SelectionResult {
            target: None,
            outcome,
            zone_gated: self.zone_gated,
        }
    }

    fn live_result(&self, best: Pick<'a>) -> SelectionResult {
        SelectionResult {
            target: Some(SelectedTarget {
                plan: make_plan(self.catalog, &best, self.obs.skill_stat),
                class: best.class,
                observation_goals: None,
            }),
            outcome: Selection::Target(best.class),
            zone_gated: self.zone_gated,
        }
    }

    fn unloaded_result(&mut self, best: Pick<'a>) -> SelectionResult {
        let plan = make_plan(self.catalog, &best, self.obs.skill_stat);
        let mut goals = None;
        if matches!(best.spot.entity, EntityId::Npc(_)) {
            let survey = self
                .obs
                .fishing
                .placement(best.method_index, best.spot.id.0);
            let bounds = movement_bounds(best.spot).expect("eligible fishing movement");
            match observation_goals(
                survey.unobserved_cells(bounds),
                self.obs.collision,
                Some(best.tile),
            ) {
                Ok(candidates) => goals = Some(candidates),
                Err(error) => {
                    return SelectionResult {
                        target: None,
                        outcome: if error == WalkGoalsError::Empty {
                            Selection::NoStand
                        } else {
                            Selection::InvalidGoals(error)
                        },
                        zone_gated: self.zone_gated,
                    };
                }
            }
            survey.approaches = survey.approaches.saturating_add(1);
        }
        SelectionResult {
            target: Some(SelectedTarget {
                plan,
                class: best.class,
                observation_goals: goals,
            }),
            outcome: Selection::Target(best.class),
            zone_gated: self.zone_gated,
        }
    }

    /// The terminal outcome when no placement can be taken now.
    fn finish(&mut self) -> SelectionResult {
        if let Some(best) = self.best_unloaded.take() {
            return self.unloaded_result(best);
        }
        let non_absent = self.wait.non_absent;
        if !non_absent {
            if let Some(failure) = self.danger.failure() {
                return self.outcome(Selection::Danger(failure));
            }
        }
        if self.blocked_stand && !non_absent {
            return self.outcome(Selection::NoStand);
        }
        if !non_absent && self.absent > 0 {
            return self.outcome(Selection::Absent {
                absent: self.absent,
            });
        }
        let wait_until = if !non_absent && self.wait.permanently_excluded {
            u64::from(u32::MAX)
        } else {
            self.wait.until
        };
        SelectionResult {
            target: None,
            outcome: Selection::Exhausted {
                wait_until,
                absent: self.absent,
            },
            zone_gated: self.zone_gated,
        }
    }
}
