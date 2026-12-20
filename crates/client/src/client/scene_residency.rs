//! Scene residency: the map build, the loc queries the simulation asks,
//! and the demand-driven 3D `World`.
//!
//! `map_build` produces a [`SharedRegionBase`] (heights, map flags,
//! collision and static locs) that every bot in the region shares through
//! the process-wide region cache. A client keeps a 3D [`World`] only while
//! `render_world_wanted` is set; the simulation (pathing, loc changes, loc
//! menus, snapshots) reads the base plus the client's [`LocOverlay`], so a
//! headless bot carries no tile graph at all. `hydrate_world` rebuilds the
//! world on demand and replays the overlay and ground objects onto it.
use super::*;
use crate::core::region_cache::LocWord;

#[path = "scene_residency/build.rs"]
mod build;
#[path = "scene_residency/loc_changes.rs"]
mod loc_changes;
#[path = "scene_residency/map_bytes_cache.rs"]
mod map_bytes_cache;
#[path = "scene_residency/objects.rs"]
mod objects;
#[path = "scene_residency/overlay.rs"]
mod overlay;
#[path = "scene_residency/queries.rs"]
mod queries;
#[path = "scene_residency/residency.rs"]
mod residency;
#[path = "scene_residency/types.rs"]
mod types;

pub(in crate::client::client) use map_bytes_cache::intern_map_square_bytes;
pub use types::{DerivedSlot, GroundObjects};
pub(in crate::client::client) use types::{LocSlot, TryMoveScratch};
