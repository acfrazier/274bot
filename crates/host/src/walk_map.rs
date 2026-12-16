//! Application-owned map data and input state shared by the panel and TUI.
//! This is not a second router: only an explicit, consumed confirmation reaches
//! `arm_walk_on`. No imagery, cache jobs, UI framework or per-bot catalogue lives here.
mod actions;
mod catalogue;
mod observations;
mod routes;

pub(crate) use actions::{
    emit_walk_aborted, emit_walk_cancelled, emit_walk_terminal, route_supply_shortfall_detail,
    RouteSupplyNeed, LEGACY_ZONES_DETAIL,
};
pub use actions::{
    ActionError, ActionKind, BlockedZones, FocusToken, GroupWalkReport, Layers, MapCommand,
    MapContext, MapModel, MapWalkFacts, MapWalkPlan, Selection, WalkActionOutcome, WalkExclude,
    WalkOnFacts, WalkRequest, WalkSlotOutcome, WalkSlotOutcomeKind, WalkSlotReady, WalkSlotRequest,
    WalkSlotStatus,
};
pub use catalogue::{
    display_name_into, Catalogue, DisplayName, Entry, Meaning, Search, SourceStatus, BANK_API_NOTE,
};
pub use observations::{observed_services, ObservedService, MAX_OBSERVED_SERVICES};
pub use routes::{
    select_route_source, RouteProjection, RouteProjectionPath, RouteSource, RouteSources,
    RouteStamp,
};

/// Debug Teleport is admitted only for a Local launch profile on loopback.
/// Panel enablement and [`crate::Play::map_teleport`] both call this.
pub fn debug_teleport_authorized(class: crate::ProfileClass, host: &str) -> bool {
    class == crate::ProfileClass::Local && crate::is_loopback_host(host)
}

/// A new route owner must not reuse the same cache stamp as a retired arm at
/// the same destination. This clock is shared across manual/script owners.
pub(crate) fn next_map_route_generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
