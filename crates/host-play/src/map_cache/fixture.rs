//! Test fixtures for the map cache: a deterministic terrain PNG, a producer
//! that publishes a real (tiny) catalogue and two terrain tiles, counting
//! each artefact it produces, that terrain shipped the way release packaging
//! ships it, and a minimal client snapshot for the real raster. Built for
//! this crate's tests and, behind `test-support`, for front-end tests of map
//! demand.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::work::WorkCharge;
use nav_planner::map::identity::Digest;
use nav_planner::map::spatial::TileKey;

use super::{
    ArtifactKind, BakeRequest, MapBakeCursor, MapBakeProducer, MapCacheError, MapCacheRoot,
    MapDemand, MapDemandHandle, MapDemandManager, MapJobStatus, MapProfileDescriptor, ShippedMap,
};

mod cursor;
mod png;

pub use png::fixture_png;

/// A 289 descriptor with fixed policies,
/// without a prepared client cache (the fixture producer needs none).
pub fn fixture_descriptor() -> MapProfileDescriptor {
    MapProfileDescriptor::new(289, Digest([8; 32]), Digest([9; 32]))
        .expect("fixture identities are valid")
}

/// [`fixture_descriptor`] with the other supported map revision, for a
/// distinct cache root.
pub fn other_revision_descriptor() -> MapProfileDescriptor {
    MapProfileDescriptor::new(274, Digest([8; 32]), Digest([9; 32]))
        .expect("fixture identities are valid")
}

// Hang guard only, not a pass condition and not a latency target. Every map
// job reaches a terminal status and a demand refused as Full is resubmitted on
// each `status()` turn, so the wait below ends on the product's own signal.
// The process-wide WorkService admits at most eight operation handles and a
// map job charges at least four (`host_map_bake_charge`), so at most two map
// jobs run at once across every test in the process; a demand waits behind the
// other tests' jobs and their durable artifact writes, and on a loaded host
// that queue is longer than any single job. The guard therefore only stops a
// deadlocked test and is minutes, not the expected duration.
const MAP_FIXTURE_SETTLEMENT_TIMEOUT: Duration = Duration::from_secs(600);

/// Wait for an expected terminal status through the production publication port.
pub fn wait_for_status(handle: &MapDemandHandle, expected: MapJobStatus) {
    let started = Instant::now();
    loop {
        let status = handle.status();
        if status == expected {
            return;
        }
        assert!(
            !super::is_terminal(&status),
            "map demand ended {status:?}, expected {expected:?}"
        );
        assert!(
            started.elapsed() < MAP_FIXTURE_SETTLEMENT_TIMEOUT,
            "map demand never settled: {status:?}, expected {expected:?}"
        );
        handle.wait_for_change(Duration::from_millis(100));
    }
}

/// [`fixture_descriptor`]'s terrain shipped under `dir/map` the way release
/// packaging ships a bake: the counting producer publishes it into a scratch
/// cache under `dir`, which is shipped and then removed.
pub fn ship_fixture_terrain(dir: &Path) -> ShippedMap {
    let scratch = dir.join("packaging-cache");
    let root = MapCacheRoot::from_root(&scratch);
    let manager = MapDemandManager::new(root.clone(), Arc::new(CountingMapProducer::default()));
    let handle = manager
        .request(fixture_descriptor(), MapDemand::Images)
        .expect("fixture terrain demand");
    wait_for_status(&handle, MapJobStatus::Ready);
    drop(handle);
    manager.reap();
    let shipped = ShippedMap::at(dir.join("map"));
    shipped
        .ship_images_from(&root, fixture_descriptor().revision())
        .expect("ship fixture terrain");
    let _ = std::fs::remove_dir_all(&scratch);
    shipped
}

/// [`fixture_descriptor`]'s catalogue shipped under `dir/map` the way release
/// packaging ships a derive: the counting producer publishes it into a scratch
/// cache under `dir`, which is shipped and then removed.
pub fn ship_fixture_catalogue(dir: &Path) -> ShippedMap {
    let scratch = dir.join("packaging-cache");
    let root = MapCacheRoot::from_root(&scratch);
    let manager = MapDemandManager::new(root.clone(), Arc::new(CountingMapProducer::default()));
    let handle = manager
        .request(fixture_descriptor(), MapDemand::CatalogueOnly)
        .expect("fixture catalogue demand");
    wait_for_status(&handle, MapJobStatus::Ready);
    drop(handle);
    manager.reap();
    let shipped = ShippedMap::at(dir.join("map"));
    shipped
        .ship_catalogue_from(&root, fixture_descriptor().revision())
        .expect("ship fixture catalogue");
    let _ = std::fs::remove_dir_all(&scratch);
    shipped
}

/// A minimal client snapshot for the real raster: one floor, one loc
/// definition, no sprites, and three plane-0 mapsquares of that floor.
/// Returns its jag and snapshot directories under `dir`.
pub fn synthetic_client_snapshot(dir: &Path) -> (PathBuf, PathBuf) {
    use client::io::cache_289::synthetic_jag;
    let (jag, snapshot) = (dir.join("jag"), dir.join("snapshot"));
    std::fs::create_dir_all(&jag).expect("create fixture directory");
    std::fs::create_dir_all(&snapshot).expect("create fixture directory");
    let config: [(&str, &[u8]); 3] = [
        ("flo.dat", &[0, 1, 1, 0x40, 0x80, 0x20, 0]),
        ("loc.dat", &[0, 1, 0]),
        ("loc.idx", &[0, 1, 0, 1]),
    ];
    std::fs::write(jag.join("config"), synthetic_jag(&config)).expect("write fixture file");
    for sprites in ["media", "textures"] {
        std::fs::write(jag.join(sprites), synthetic_jag(&[("index.dat", &[0, 0])]))
            .expect("write fixture file");
    }
    let (index, maps) = synthetic_map_index_and_maps();
    std::fs::write(
        jag.join("versionlist"),
        synthetic_jag(&[("map_index", index.as_slice())]),
    )
    .expect("write fixture file");
    std::fs::write(snapshot.join("maps.bin"), maps).expect("write fixture file");
    (jag, snapshot)
}

/// Plane 0: underlay 1 (opcode 82) with a varied explicit height;
/// planes 1-3 empty.
fn synthetic_land_bytes() -> Vec<u8> {
    let mut land = Vec::new();
    for plane in 0..4 {
        for cell in 0..64 * 64u32 {
            if plane == 0 {
                land.extend([82, 1, (cell % 23) as u8 + 2]);
            } else {
                land.push(0);
            }
        }
    }
    land
}

/// The map index and the packed map bodies for the three synthetic mapsquares.
fn synthetic_map_index_and_maps() -> (Vec<u8>, Vec<u8>) {
    let land = synthetic_land_bytes();
    let (mut index, mut maps) = (Vec::new(), Vec::new());
    for (file, x) in [50u16, 51, 52].into_iter().enumerate() {
        index.extend((x << 8 | 50).to_be_bytes());
        index.extend((file as u16).to_be_bytes());
        index.extend(u16::MAX.to_be_bytes());
        index.push(0);
        maps.extend((file as u32).to_le_bytes());
        maps.extend((land.len() as u32).to_le_bytes());
        maps.extend(&land);
    }
    (index, maps)
}

/// Publishes an empty catalogue and two terrain tiles per bake and counts
/// each artefact it produces.
#[derive(Debug, Default)]
pub struct CountingMapProducer {
    catalogues: AtomicUsize,
    images: AtomicUsize,
}

impl CountingMapProducer {
    /// Catalogue artefacts produced (published or attempted).
    pub fn catalogue_runs(&self) -> usize {
        self.catalogues.load(Ordering::SeqCst)
    }

    /// Terrain-image artefacts produced: the local bake the operator pays for.
    pub fn image_runs(&self) -> usize {
        self.images.load(Ordering::SeqCst)
    }

    const TILES: [TileKey; 2] = [
        TileKey {
            plane: 0,
            lod: 0,
            x: 50,
            z: 50,
        },
        TileKey {
            plane: 0,
            lod: 1,
            x: 25,
            z: 25,
        },
    ];
}

impl MapBakeProducer for CountingMapProducer {
    fn charge(&self, _request: &BakeRequest) -> Result<WorkCharge, MapCacheError> {
        Ok(WorkCharge::new(64 * 1024, 1024 * 1024, 1024 * 1024, 0))
    }

    fn cursor(
        &self,
        request: &BakeRequest,
        partial_dir: Arc<PathBuf>,
    ) -> Result<Box<dyn MapBakeCursor>, MapCacheError> {
        match request.artifact() {
            ArtifactKind::Catalogue => {
                self.catalogues.fetch_add(1, Ordering::SeqCst);
            }
            ArtifactKind::Images => {
                self.images.fetch_add(1, Ordering::SeqCst);
            }
        }
        Ok(Box::new(cursor::CountingCursor::new(request, partial_dir)))
    }
}
