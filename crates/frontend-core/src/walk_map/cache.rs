use std::fmt;
use std::sync::Arc;

use nav_planner::map::MapError;

/// Map-cache error with the original host wording.
#[derive(Debug)]
pub struct WalkMapCacheError(Box<host_play::map_cache::MapCacheError>);

impl WalkMapCacheError {
    pub(crate) fn from_host(error: host_play::map_cache::MapCacheError) -> Self {
        Self(Box::new(error))
    }
    pub(crate) fn map_error(error: MapError) -> Self {
        Self(Box::new(host_play::map_cache::MapCacheError::Map(error)))
    }
}

impl fmt::Display for WalkMapCacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.0.as_ref(), f)
    }
}
impl std::error::Error for WalkMapCacheError {}

/// Published terrain images with the ready directory's pruning lock.
pub struct WalkReadyImages(Arc<host_play::map_cache::ReadyImages>);

impl WalkReadyImages {
    pub(super) fn from_host(ready: Arc<host_play::map_cache::ReadyImages>) -> Self {
        Self(ready)
    }
    /// Wrap an already-opened image fixture for front-end renderer tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_test_fixture(ready: Arc<host_play::map_cache::ReadyImages>) -> Self {
        Self::from_host(ready)
    }
    pub fn image_identity(&self) -> nav_planner::map::identity::ImageIdentity {
        self.0.manifest().identity
    }
    pub fn max_lod(&self) -> u8 {
        self.0.manifest().max_lod
    }
    pub fn read_tile_arc(
        &self,
        key: nav_planner::map::spatial::TileKey,
    ) -> Result<Option<Arc<[u8]>>, WalkMapCacheError> {
        self.0
            .read_tile_arc(key)
            .map_err(WalkMapCacheError::from_host)
    }
}
