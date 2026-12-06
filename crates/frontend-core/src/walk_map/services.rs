use std::sync::Arc;

use api::snapshot::GameSnapshot;
use nav_planner::map::formats::ServicePois;
use nav_planner::map::poi::PoiKind;
use nav_planner::map::MapError;
use nav_planner::tile::Tile;

use super::action::WalkActionError;
use super::context::WalkMapContext;

/// Decoded navpois records retained by a map catalogue.
pub struct WalkServices(pub(super) Arc<ServicePois>);

impl WalkServices {
    pub fn decode(bytes: &[u8]) -> Result<Self, MapError> {
        ServicePois::decode_navpois(bytes).map(Arc::new).map(Self)
    }
}

/// One observed NPC service from the focused slot's published snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkObservedService {
    npc_index: usize,
    kind: PoiKind,
    tile: Tile,
}

impl WalkObservedService {
    pub(crate) fn from_host(service: host_play::walk_map::ObservedService) -> Self {
        Self {
            npc_index: service.npc_index,
            kind: service.kind,
            tile: service.tile,
        }
    }
    pub fn npc_index(self) -> usize {
        self.npc_index
    }
    pub fn kind(self) -> PoiKind {
        self.kind
    }
    pub fn tile(self) -> Tile {
        self.tile
    }
}

/// Current observed services from a slot's published snapshot, bound to the
/// map identity that is open now.
pub fn observed_walk_services(
    snapshot: &GameSnapshot,
    context: WalkMapContext,
) -> Result<Vec<WalkObservedService>, WalkActionError> {
    host_play::walk_map::observed_services(snapshot, context.to_host(), context.to_host())
        .map(|rows| {
            rows.into_iter()
                .map(WalkObservedService::from_host)
                .collect()
        })
        .map_err(WalkActionError::from_host)
}
