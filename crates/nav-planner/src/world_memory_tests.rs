//! Process-shared navigation state: the dominant owner of the profile-bound
//! group that Main accepted in `BATCH-029-INT/main-ruling-memory-final.md`.
//!
//! The attribution measured the group at the profile-bound boundary before
//! any slot exists: candidate 94,904,036 live bytes against comparator
//! 89,199,927, a +5,704,109-byte once-per-process increase, exactly equal at
//! N=1 and N=10 (`BATCH-029-INT/thiever-owner-attribution.md`). The
//! diagnostic's `PreparingNavigation` phase retained 91,188,966 of those
//! bytes, so the decoded world is that group's dominant owner. This file pins
//! the whole decoded world, not the atlas alone, so the next change to the
//! shared navigation state is a conscious one.

use std::fs::File;
use std::path::Path;

use allocation_counter::measure;
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::nav_storage_counters::{empty_world_pack, measure_transport_graph};
use crate::world::NavWorld;

/// Measured decoded world on the V21 R289 content pack: 82,858,856 B.
/// Add the smaller of 1 % and 64 KiB, rounded up to 8-byte alignment.
const PROFILE_BOUND_SHARED_NAV_STATE_LIMIT: usize = 82_924_392;

/// Measured decoded world on the V21 R377 content pack: 84,413,773 B.
/// Add the smaller of 1 % and 64 KiB, rounded up to 8-byte alignment.
const PROFILE_BOUND_R377_SHARED_NAV_STATE_LIMIT: usize = 84_479_312;

// V21 measured 326,816 B temporary plane decode storage; add 5% and align.
const LARGE_PLANE_TRANSIENT_LIMIT: usize = 343_152;
// V21 retained 603,012 B; add 5% and align to eight bytes.
const REAL_289_TRANSPORT_LIMIT: i64 = 633_168;
// V21 retained 562,916 B; add 5% and align to eight bytes.
const REAL_274_TRANSPORT_LIMIT: i64 = 591_064;

/// Retained bytes of one decoded nav world: the process-shared state that a
/// bound profile owns once and every bot lease borrows. The `pack` is a
/// revision's staged `274bot.navpack`; R274, R289 and the PR #6 R377 pack use
/// the same decoder and this same helper.
pub(crate) fn profile_bound_nav_state_bytes(pack: &Path) -> usize {
    let mut world = None;
    let measured = allocation_counter::measure(|| {
        world = Some(NavWorld::load_pack(pack).unwrap_or_else(|error| {
            panic!(
                "could not load selected nav pack at {}: {error}",
                pack.display()
            )
        }));
    });
    assert!(world.take().is_some(), "the decoded world stays alive");
    usize::try_from(measured.bytes_current).expect("the retained world's byte count is nonnegative")
}

#[test]
fn real_289_profile_bound_nav_state_stays_inside_its_total_tripwire() {
    let default_pack = NavWorld::default_pack_path();
    let default_pack = default_pack.to_string_lossy();
    let Some(path) = api::test_support::local_asset_path(
        "NAV_PACK",
        &default_pack,
        "revision-289 navigation pack",
    ) else {
        return;
    };
    let bytes = profile_bound_nav_state_bytes(&path);
    eprintln!(
        "profile-bound shared navigation state holds {bytes} bytes \
         (limit {PROFILE_BOUND_SHARED_NAV_STATE_LIMIT})"
    );
    assert!(
        bytes > 1_000_000,
        "the decoded world must hold the real pack's tables, measured {bytes} bytes"
    );
    assert!(
        bytes <= PROFILE_BOUND_SHARED_NAV_STATE_LIMIT,
        "profile-bound shared navigation state grew to {bytes} bytes \
         (limit {PROFILE_BOUND_SHARED_NAV_STATE_LIMIT}); update the measured \
         total and its headroom consciously"
    );
}

#[test]
fn real_377_profile_bound_nav_state_stays_inside_its_total_tripwire() {
    let default_pack = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/local-data/nav/377/274bot.navpack");
    let path = if std::env::var_os("NAV_377_PACK").is_some() {
        api::test_support::local_asset_path_377(
            "NAV_377_PACK",
            &default_pack.to_string_lossy(),
            "revision-377 navigation pack",
        )
    } else {
        api::test_support::local_asset_path_377(
            "NAV_PACK_377",
            &default_pack.to_string_lossy(),
            "revision-377 navigation pack",
        )
    };
    let Some(path) = path else {
        return;
    };
    let bytes = profile_bound_nav_state_bytes(&path);
    eprintln!(
        "revision-377 profile-bound shared navigation state holds {bytes} bytes \
         (limit {PROFILE_BOUND_R377_SHARED_NAV_STATE_LIMIT})"
    );
    assert!(bytes > 1_000_000, "the gate must load the real 377 pack");
    assert!(
        bytes <= PROFILE_BOUND_R377_SHARED_NAV_STATE_LIMIT,
        "revision-377 profile-bound shared navigation state grew to {bytes} bytes \
         (limit {PROFILE_BOUND_R377_SHARED_NAV_STATE_LIMIT}); update the measured \
         total and its headroom consciously"
    );
}

#[test]
fn reference_size_planes_decode_without_a_plane_sized_temporary() {
    let width = 1_792;
    let height = 9_088;
    let cells = width * height * 4;
    let collision = WorldCollision {
        origin: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        width,
        height,
        walk: vec![0; cells],
        blocked: vec![0; cells.div_ceil(64)],
        flags: None,
    };
    let bytes = empty_world_pack(&collision);
    let mut world = None;
    let measured = measure(|| {
        world = Some(NavWorld::from_bytes(&bytes).expect("reference-size synthetic pack decodes"));
    });
    let world = world.expect("large-plane decode retains its result");
    let retained =
        usize::try_from(measured.bytes_current).expect("retained allocation is nonnegative");
    let peak = usize::try_from(measured.bytes_max).expect("peak allocation is nonnegative");
    assert_eq!(world.collision.walk.len(), cells);
    assert_eq!(world.collision.blocked.len(), cells.div_ceil(64));
    eprintln!("large planes: retained={retained} peak={peak}");
    assert!(
        peak <= retained + LARGE_PLANE_TRANSIENT_LIMIT,
        "large-plane decode peak {peak} exceeds retained {retained} plus transient limit {LARGE_PLANE_TRANSIENT_LIMIT}",
    );
}

#[test]
fn real_274_retained_transport_stays_inside_its_total_tripwire() {
    let default_pack = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/local-data/nav/274/274bot.navpack");
    let Some(path) = api::test_support::local_asset_path(
        "NAV_PACK_274",
        &default_pack.to_string_lossy(),
        "revision-274 navigation pack",
    ) else {
        return;
    };
    let collision = NavWorld::load_pack(&path)
        .expect("reference world decodes")
        .collision;
    let mut file = File::open(&path).expect("reference pack opens");
    let length = file.metadata().expect("reference pack metadata").len();
    let (allocation, graph) = measure_transport_graph(&mut file, length, &collision);
    assert!(graph.edge_count() > 0 && graph.teleport_count() > 0);
    eprintln!(
        "real 274 transport: retained={} peak={}",
        allocation.bytes_current, allocation.bytes_max
    );
    assert!(
        allocation.bytes_current <= 1_048_576,
        "real 274 transport exceeds the 1 MiB budget: {}",
        allocation.bytes_current
    );
    assert!(
        allocation.bytes_current <= REAL_274_TRANSPORT_LIMIT,
        "real 274 transport exceeds retained ceiling {REAL_274_TRANSPORT_LIMIT}: {}",
        allocation.bytes_current
    );
}

#[test]
fn real_289_retained_transport_stays_inside_its_total_tripwire() {
    let default_pack = NavWorld::default_pack_path();
    let Some(path) = api::test_support::local_asset_path(
        "NAV_PACK",
        &default_pack.to_string_lossy(),
        "revision-289 navigation pack",
    ) else {
        return;
    };
    let collision = NavWorld::load_pack(&path)
        .expect("reference world decodes")
        .collision;
    let mut file = File::open(&path).expect("reference pack opens");
    let length = file.metadata().expect("reference pack metadata").len();
    let (allocation, graph) = measure_transport_graph(&mut file, length, &collision);
    assert!(graph.edge_count() > 0 && graph.teleport_count() > 0);
    eprintln!(
        "real 289 transport: retained={} peak={}",
        allocation.bytes_current, allocation.bytes_max
    );
    assert!(
        allocation.bytes_current <= 1_048_576,
        "real 289 transport exceeds the 1 MiB budget: {}",
        allocation.bytes_current
    );
    assert!(
        allocation.bytes_current <= REAL_289_TRANSPORT_LIMIT,
        "real 289 transport exceeds retained ceiling {REAL_289_TRANSPORT_LIMIT}: {}",
        allocation.bytes_current
    );
}
