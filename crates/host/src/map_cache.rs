//! Persistent, demand-driven WalkTo map resources.
//!
//! Profile preparation creates an immutable [`MapProfileDescriptor`] only.
//! The first explicit demand submits bounded cooperative work to the shared
//! WorkAdmission service. The host owns demand, persistence and publication;
//! navigation owns map decoding/raster policy. Workers write only
//! revision/format-keyed `.partial` directories and publish a complete artifact with
//! one cross-process lock; readers never inspect a partial directory.

mod bake_job;
mod census;
mod charge;
mod demand;
mod error;
mod handle;
mod job;
mod layout;
mod lock;
mod manager;
mod profile;
mod prune;
mod ready;
mod request;
mod storage;
mod writer;

pub use demand::{catalogue_plan, BakePlan, MapDemand, MapJobStatus, MapProgress, MapStage};
pub use error::MapCacheError;
pub use handle::MapDemandHandle;
pub use layout::MapCacheRoot;
pub use manager::MapDemandManager;
pub use profile::{ArtifactKind, MapProfileDescriptor, PreparedMapInput};
pub use ready::{ReadyCatalogue, ReadyImages, ReadyMap};
pub use request::{
    BakeOutput, BakeRequest, MapBakeCursor, MapBakeCursorOutput, MapBakeCursorStep,
    MapBakeProducer, MapProgressSnapshot,
};
pub use writer::BakeWriter;

#[cfg(any(test, feature = "test-support"))]
use manager::is_terminal;
use nav_planner::map::formats::MAX_JSON_BYTES;
use profile::cache_root_key;
use std::sync::atomic::AtomicU64;
use storage::{atomic_write, read_bounded};

pub const PUBLISH_LOCK_NAME: &str = ".publish.lock";
pub const MAX_GENERATED_CACHE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_IMAGE_KEY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_CATALOGUE_KEY_BYTES: u64 = MAX_JSON_BYTES as u64;
/// Twice the largest complete artifact from revisions 274/289: 2 * 1,745.
/// Evidence: TRACK-T5/T5W/map-bake/cache-shape-measurement-r1/measurements.json.
const MAX_ARTIFACT_ROOT_ENTRIES: usize = 3_490;
/// The unchanged byte cap divided by the smallest measured complete artifact:
/// floor(268,435,456 / 260,457) = 1,030 roots.
const MAX_CACHE_ARTIFACT_ROOTS: usize = 1_030;
/// Bound streamed entries, not retained names: 3,490 * 1,030 = 3,594,700.
const MAX_CACHE_SCAN_ENTRIES: u64 = 3_594_700;
const MAX_CENSUS_PATH_BYTES: usize = 4_096;
const MAX_CENSUS_NAME_BYTES: usize = 1_024;
const PRUNE_MARKER_NAME: &str = ".prune-in-progress";
const CAPACITY_GENERATION_BYTES: u64 = std::mem::size_of::<u64>() as u64;
const CAPACITY_LOCK_FILE_NAME: &str = ".capacity.publish.lock";
const MAP_BAKE_PATH_SUFFIX_RESERVE_BYTES: usize = 128;
const MAP_BAKE_PATH_OWNER_COUNT: usize = 6;
const MAP_BAKE_PATH_NODE_BYTES: usize = 128;
const MAP_BAKE_REQUIRED_PATH_NODE_COUNT: usize = 4;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);
/// Coalesce unknown-denominator progress to one report per 1,024 cursor units.
const MAP_PROGRESS_UNKNOWN_STEP: u32 = 1_024;

#[cfg(test)]
static MAP_BAKE_TEST_DISPATCHES: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static MAP_BAKE_TEST_UNITS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static MAP_BAKE_TEST_DISPATCH_NANOS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static MAP_BAKE_TEST_MAX_DISPATCH_NANOS: AtomicU64 = AtomicU64::new(0);

mod shipped;
use shipped::ShippedSource;
pub use shipped::{ShippedMap, ShippedMapBundle, SHIPPED_CATALOGUE_NAME, SHIPPED_IMAGES_NAME};

#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
