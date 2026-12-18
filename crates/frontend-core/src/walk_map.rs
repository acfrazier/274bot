//! Frontend-owned walk-map vocabulary and narrow projections over host map data.
//!
//! Map identity, selection and cache lifetimes remain owned by `host-play`;
//! these wrappers let renderers and operator sessions use them without naming
//! adapter types or retaining host-private facts.

mod action;
mod cache;
mod catalogue;
mod context;
mod controller;
mod demand;
mod entry;
mod job;
mod layers;
mod map;
mod reach;
mod route;
mod search;
mod selection;
mod services;
mod slot;

pub use action::{WalkActionError, WalkActionErrorKind, WalkActionKind};
pub use cache::{WalkMapCacheError, WalkReadyImages};
pub use catalogue::{
    peek_walk_catalogue, walk_towns_unavailable, WalkCatalogue, WalkCatalogueBuildInputs,
    WalkReadyCatalogue, WALK_TOWNS_TITLE,
};
pub use context::WalkMapContext;
pub use controller::{walk_map_stage_label, WalkMapController};
pub use demand::{reap_walk_map_demand, WalkMapDemand, WalkMapDemandHandle};
pub use entry::{WalkMapEntry, WalkMeaning, WalkSourceStatus};
pub use host::walk_map::RouteSources;
pub use job::{WalkMapJobState, WalkMapJobStatus, WalkMapProgressView, WalkMapStage};
pub use layers::WalkMapLayers;
pub use map::WalkMap;
pub use reach::WalkReachSource;
pub use route::{
    walk_teleport_authorized, RouteProjectionView, WalkRoutePath, WalkRouteSource, WalkRouteStamp,
};
pub use search::{display_walk_name_into, validate_walk_search, WalkDisplayName, WalkSearch};
pub use selection::WalkSelection;
pub use services::{observed_walk_services, WalkObservedService, WalkServices};
pub use slot::{WalkExclude, WalkSlotStatus};

use std::path::PathBuf;

/// Select the route owner used for map and in-game painting.
pub fn select_walk_route_source(sources: RouteSources) -> Option<WalkRouteSource> {
    host::walk_map::select_route_source(sources).map(WalkRouteSource::from_host)
}

/// Default sibling path for the profile's map-flags sidecar.
pub fn default_walk_nav_flags_path() -> PathBuf {
    host::default_pack_path().with_extension("navflags")
}
