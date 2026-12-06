use std::sync::Arc;

use super::cache::{WalkMapCacheError, WalkReadyImages};
use super::catalogue::WalkReadyCatalogue;
use super::job::WalkMapJobStatus;

/// Map demand kind requested by a frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkMapDemand {
    CatalogueOnly,
    Images,
    ReadyImages,
}

impl WalkMapDemand {
    pub(crate) fn to_host(self) -> host_play::map_cache::MapDemand {
        match self {
            Self::CatalogueOnly => host_play::map_cache::MapDemand::CatalogueOnly,
            Self::Images => host_play::map_cache::MapDemand::Images,
            Self::ReadyImages => host_play::map_cache::MapDemand::ReadyImages,
        }
    }
    fn from_host(demand: host_play::map_cache::MapDemand) -> Self {
        match demand {
            host_play::map_cache::MapDemand::CatalogueOnly => Self::CatalogueOnly,
            host_play::map_cache::MapDemand::Images => Self::Images,
            host_play::map_cache::MapDemand::ReadyImages => Self::ReadyImages,
        }
    }
}

/// A demand lease. Dropping it releases this frontend's demand; the shared
/// worker remains governed by host admission and other consumers.
pub struct WalkMapDemandHandle(Box<host_play::map_cache::MapDemandHandle>);

impl WalkMapDemandHandle {
    pub(crate) fn from_host(handle: host_play::map_cache::MapDemandHandle) -> Self {
        Self(Box::new(handle))
    }
    pub fn duplicate(&self) -> Self {
        Self(self.0.clone())
    }
    pub fn demand(&self) -> WalkMapDemand {
        WalkMapDemand::from_host(self.0.demand())
    }
    pub fn generation(&self) -> Option<u64> {
        self.0.generation()
    }
    pub fn is_ready(&self) -> bool {
        self.0.is_ready()
    }
    pub fn status(&self) -> WalkMapJobStatus {
        WalkMapJobStatus::from_host(self.0.status())
    }
    pub fn cancel(&self) {
        self.0.cancel();
    }
    pub fn ready_catalogue(&self) -> Result<Arc<WalkReadyCatalogue>, WalkMapCacheError> {
        host_play::map_ready_catalogue(&self.0)
            .map(WalkReadyCatalogue::from_host)
            .map(Arc::new)
            .map_err(WalkMapCacheError::from_host)
    }
    pub fn ready_images(&self) -> Result<Option<Arc<WalkReadyImages>>, WalkMapCacheError> {
        host_play::map_ready_images(&self.0)
            .map(|ready| ready.map(WalkReadyImages::from_host).map(Arc::new))
            .map_err(WalkMapCacheError::from_host)
    }
}

/// Reap cache workers after all map-demand leases have been released.
pub fn reap_walk_map_demand() {
    host_play::reap_map_demand();
}
