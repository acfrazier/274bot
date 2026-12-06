//! Bank-return and death-recovery selection: the nearest placement the run
//! may walk back to, or the reason none is available.

use super::candidate::{consider_candidate, Pick};
use super::catalog::{complete_spots, known_resource_target, make_plan};
use super::danger::DangerCheck;
use super::region::{avoid_until, fishing_spot_eligible, has_area_arrival, movement_bounds};
use super::survey::{legal_fishing_return_stand, observation_cells, observation_goals};
use super::{PlacementClass, ResourceReturn, ReturnObservation, SelectedTarget, NO_NPC_INDEX};
use crate::gatherer::area::WorkArea;
use crate::gatherer::settings::{GathererSettings, TargetPreference};
use crate::native::WalkGoalsError;
use api::gather_methods::{GatherCatalog, GatherMethod, GatherSkill, GatherSpot};
use api::selected::{EntityId, Truth};
use api::snapshot::WorldTile;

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
    let mut scan = ReturnScan::new(catalog, settings, area, observation);
    for &index in method_indices {
        scan.method(index);
    }
    scan.finish()
}

/// The fixed unavailable-reason strings, ordered from the most to the least
/// specific cause; the most specific seen in a pass is the one reported.
const RETURN_UNAVAILABLE_COLLISION: &str = "no standable observation tile in the work area";
const RETURN_UNAVAILABLE_ACCESS: &str = "no accessible resource in the work area";
const RETURN_UNAVAILABLE_AREA: &str = "no resource placement in the work area";
const RETURN_UNAVAILABLE_METADATA: &str = "resource metadata does not name a usable target";

const RETURN_REASON_ORDER: [&str; 4] = [
    RETURN_UNAVAILABLE_COLLISION,
    RETURN_UNAVAILABLE_ACCESS,
    RETURN_UNAVAILABLE_AREA,
    RETURN_UNAVAILABLE_METADATA,
];

pub(super) fn unavailable_rank(reason: &str) -> usize {
    RETURN_REASON_ORDER
        .iter()
        .position(|entry| *entry == reason)
        .unwrap_or(RETURN_REASON_ORDER.len())
}

pub(super) fn note_unavailable(slot: &mut Option<&'static str>, reason: &'static str) {
    if slot.is_none_or(|current| unavailable_rank(reason) < unavailable_rank(current)) {
        *slot = Some(reason);
    }
}

/// Per-call state of a bank-return walk over every method in preference order.
struct ReturnScan<'a> {
    catalog: &'a GatherCatalog,
    area: WorkArea,
    preference: TargetPreference,
    observation: ReturnObservation<'a>,
    danger: DangerCheck<'a>,
    best: Option<Pick<'a>>,
    excluded_until: Option<u64>,
    unavailable: Option<&'static str>,
}

impl<'a> ReturnScan<'a> {
    fn new(
        catalog: &'a GatherCatalog,
        settings: &GathererSettings,
        area: WorkArea,
        observation: ReturnObservation<'a>,
    ) -> Self {
        Self {
            catalog,
            area,
            preference: settings.target_preference_kind(),
            danger: DangerCheck::new(observation.walk_danger),
            observation,
            best: None,
            excluded_until: None,
            unavailable: None,
        }
    }

    fn note(&mut self, reason: &'static str) {
        note_unavailable(&mut self.unavailable, reason);
    }

    fn exclude(&mut self, until: u64) {
        self.excluded_until = Some(
            self.excluded_until
                .map_or(until, |current| current.min(until)),
        );
    }

    fn method(&mut self, index: usize) {
        let catalog = self.catalog;
        let Some(method) = catalog.methods().get(index) else {
            self.note(RETURN_UNAVAILABLE_METADATA);
            return;
        };
        let Ok(method_index) = u16::try_from(index) else {
            self.note(RETURN_UNAVAILABLE_METADATA);
            return;
        };
        if method.skill == GatherSkill::Fishing {
            self.fishing_method(method_index, method);
        } else {
            self.area_method(method_index, method);
        }
    }

    fn fishing_method(&mut self, method_index: u16, method: &'a GatherMethod) {
        let Some(spots) = complete_spots(method) else {
            self.note(RETURN_UNAVAILABLE_METADATA);
            return;
        };
        for spot in spots {
            let stand = fishing_return_stand(
                self.catalog,
                method,
                spot,
                self.area,
                &self.observation,
                &mut self.danger,
            );
            self.settle(method_index, method, spot, stand);
        }
    }

    fn settle(
        &mut self,
        method_index: u16,
        method: &'a GatherMethod,
        spot: &'a GatherSpot,
        stand: ReturnStand,
    ) {
        match stand {
            ReturnStand::Ready(tile) => consider_candidate(
                &mut self.best,
                self.preference,
                self.observation.skill_stat,
                self.observation.here,
                Pick {
                    method_index,
                    method,
                    spot,
                    class: PlacementClass::Unloaded,
                    tile,
                    npc_index: NO_NPC_INDEX,
                },
            ),
            ReturnStand::Excluded(until) => self.exclude(until),
            ReturnStand::Access => self.note(RETURN_UNAVAILABLE_ACCESS),
            ReturnStand::Metadata => self.note(RETURN_UNAVAILABLE_METADATA),
            ReturnStand::Area => self.note(RETURN_UNAVAILABLE_AREA),
            ReturnStand::Collision => self.note(RETURN_UNAVAILABLE_COLLISION),
        }
    }

    fn area_method(&mut self, method_index: u16, method: &'a GatherMethod) {
        let catalog = self.catalog;
        let region = self.area.region();
        let Ok(spots) = catalog.spots(method, &region) else {
            self.note(RETURN_UNAVAILABLE_AREA);
            return;
        };
        let mut saw_spot = false;
        for spot in spots {
            saw_spot = true;
            self.area_spot(method_index, method, spot);
        }
        if !saw_spot {
            self.note(RETURN_UNAVAILABLE_AREA);
        }
    }

    fn area_spot(&mut self, method_index: u16, method: &'a GatherMethod, spot: &'a GatherSpot) {
        if !known_resource_target(method, spot.entity) {
            self.note(RETURN_UNAVAILABLE_METADATA);
            return;
        }
        if self.catalog.access(method, spot).unwrap_or(Truth::False) != Truth::True {
            self.note(RETURN_UNAVAILABLE_ACCESS);
            return;
        }
        if !has_area_arrival(self.observation.collision, spot.origin) {
            self.note(RETURN_UNAVAILABLE_COLLISION);
            return;
        }
        let until = avoid_until(spot, method.skill, self.observation.avoided);
        if until > self.observation.now {
            self.exclude(until);
            return;
        }
        if !self
            .danger
            .allows(spot.origin, None, nav_planner::contract::ArrivalKind::Area)
        {
            return;
        }
        consider_candidate(
            &mut self.best,
            self.preference,
            self.observation.skill_stat,
            self.observation.here,
            Pick {
                method_index,
                method,
                spot,
                class: PlacementClass::Unloaded,
                tile: spot.origin,
                npc_index: NO_NPC_INDEX,
            },
        );
    }

    fn finish(mut self) -> ResourceReturn {
        if let Some(best) = self.best.take() {
            return self.ready(best);
        }
        if let Some(until) = self.excluded_until {
            return ResourceReturn::ExcludedUntil { until };
        }
        if let Some(failure) = self.danger.failure() {
            return ResourceReturn::Danger(failure);
        }
        ResourceReturn::Unavailable {
            reason: self.unavailable.unwrap_or(RETURN_UNAVAILABLE_METADATA),
        }
    }

    fn ready(&self, best: Pick<'a>) -> ResourceReturn {
        let plan = make_plan(self.catalog, &best, self.observation.skill_stat);
        let mut goals = None;
        if matches!(best.spot.entity, EntityId::Npc(_)) {
            let bounds = movement_bounds(best.spot).expect("eligible fishing movement");
            match observation_goals(
                observation_cells(bounds),
                self.observation.collision,
                Some(best.tile),
            ) {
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
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReturnStand {
    Ready(WorldTile),
    Excluded(u64),
    Access,
    Metadata,
    Area,
    Collision,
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
        loc_return_stand(spot, observation, danger)
    } else {
        npc_return_stand(spot, area, observation, danger)
    }
}

fn loc_return_stand(
    spot: &GatherSpot,
    observation: &ReturnObservation<'_>,
    danger: &mut DangerCheck<'_>,
) -> ReturnStand {
    if has_area_arrival(observation.collision, spot.origin)
        && danger.allows(spot.origin, None, nav_planner::contract::ArrivalKind::Area)
    {
        ReturnStand::Ready(spot.origin)
    } else {
        ReturnStand::Collision
    }
}

// Observe the resource from the resource, never from `here`. Clamping
// toward the player is how a Draynor bank trip lands a stand inside the
// booth (the spots sit inside NPC view of the interior). Packed Area
// goals reuse `standable` over radius one; an all-water origin clamp is
// replaced by the nearest observation-safe stand Walk can arrive at.
fn npc_return_stand(
    spot: &GatherSpot,
    area: WorkArea,
    observation: &ReturnObservation<'_>,
    danger: &mut DangerCheck<'_>,
) -> ReturnStand {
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
                super::region::distance(spot.origin, *stand),
            )
        })
        .map(ReturnStand::Ready)
        .unwrap_or(ReturnStand::Collision)
}
