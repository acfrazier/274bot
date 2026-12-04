//! PNG decode for terrain tiles, plus test-only Lumbridge fixtures.
//! Production never encodes tiles or invents POIs.

use std::collections::BTreeMap;
use std::sync::Arc;

use nav_planner::map::identity::{Digest, ImageIdentity};
use nav_planner::map::poi::PoiRecord;
use nav_planner::map::spatial::{TileKey, MAX_LOD};





#[derive(Debug, Clone)]
pub struct Store {
    pub identity: ImageIdentity,
    pub max_lod: u8,
    tiles: BTreeMap<TileKey, Arc<[u8]>>,
    pub pois: Vec<PoiRecord>,
}

impl Store {
    /// Production catalogue: no tiles, no POIs, coarsest LOD allowed so
    /// `select_lod` can always fall back instead of erroring.
    pub fn empty() -> Self {
        Self {
            identity: ImageIdentity {
                revision: 0,
                policy: Digest([0; 32]),
            },
            max_lod: MAX_LOD,
            tiles: BTreeMap::new(),
            pois: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }


    pub fn get_arc(&self, key: TileKey) -> Option<Arc<[u8]>> {
        self.tiles.get(&key).map(Arc::clone)
    }

}




