//! Walk-danger admission for resource placements and their arrival checks.

use super::region::resource_arrived;
use super::RESOURCE_APPROACH_RADIUS;
use crate::native::{WalkDanger, WalkDangerQuery};
use api::selected::EntityId;
use api::snapshot::WorldTile;
use std::sync::Arc;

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
pub(super) struct DangerCheck<'a> {
    pub(super) query: Option<&'a dyn WalkDangerQuery>,
    pub(super) rejected: Option<WalkDanger<'a>>,
}

impl<'a> DangerCheck<'a> {
    pub(super) fn new(query: Option<&'a dyn WalkDangerQuery>) -> Self {
        Self {
            query,
            rejected: None,
        }
    }

    pub(super) fn allows(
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

    pub(super) fn allows_live(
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

    pub(super) fn failure(&self) -> Option<DangerFailure> {
        match self.rejected {
            Some(WalkDanger::Denied { zone }) => Some(DangerFailure::Denied {
                zone: Arc::from(zone),
            }),
            Some(WalkDanger::Unavailable) => Some(DangerFailure::Unavailable),
            Some(WalkDanger::Allowed) | None => None,
        }
    }
}
