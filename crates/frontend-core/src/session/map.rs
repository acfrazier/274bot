//! The map, walk and game-input seam of the operator session: how a focused
//! slot binds to a loaded world and catalogue, what Walk-send eligibility and
//! route reads observe, and the [`MapDesk`]/[`MapRow`] custody the command
//! boundary commits (see [`desk`]).

use std::sync::Arc;

use nav_planner::contract::PackId;
use nav_planner::map::identity::Digest;
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

use crate::launch::BoundProfile;
use crate::walk_map::{
    observed_walk_services, RouteProjectionView, WalkActionError, WalkActionKind, WalkCatalogue,
    WalkExclude, WalkMap, WalkMapContext, WalkObservedService, WalkReadyCatalogue, WalkSlotStatus,
};
use crate::OperatorSession;

mod desk;
mod dispatch;
mod game_input;

pub use desk::MapDesk;
pub(crate) use desk::MapRow;
pub use game_input::GameInputEvent;

impl<Io> OperatorSession<Io> {
    /// Bind the map to a loaded world, catalogue overlay and focused slot.
    /// The frontend supplies ownership keys. The host captures focus tokens.
    pub fn walk_map_context(
        &self,
        name: Option<&str>,
        nav: PackId,
        overlay: Option<Digest>,
        generation: u64,
    ) -> WalkMapContext {
        let focus = name.and_then(|name| self.play.as_ref()?.map_focus(name));
        WalkMapContext::from_host(host_play::walk_map::MapContext {
            focus,
            nav,
            overlay,
            generation,
        })
    }

    /// One host-authored Walk-send eligibility result.
    pub fn walk_slot_status(&self, name: &str) -> WalkSlotStatus {
        self.play
            .as_ref()
            .map(|play| WalkSlotStatus::from_host(play.walk_eligibility(name)))
            .unwrap_or_else(|| WalkSlotStatus::excluded(WalkExclude::NotLoggedIn))
    }

    /// Why a slot has no observed tile: the host's reason `not logged in`
    /// when the slot is logged out, else `no position yet`.
    fn no_origin_reason(&self, name: Option<&str>) -> WalkExclude {
        match name.map(|name| self.walk_slot_status(name).exclusion()) {
            Some(Some(WalkExclude::NotLoggedIn)) | None => WalkExclude::NotLoggedIn,
            Some(_) => WalkExclude::NoPosition,
        }
    }

    /// Whether the bound target allows Debug Teleport.
    pub fn walk_teleport_authorized(&self) -> bool {
        self.play
            .as_ref()
            .is_some_and(|play| play.map_teleport_authorized())
    }

    /// Read the focused map route through the host's live > script > manual
    /// precedence while exposing only the frontend-owned route projection.
    pub fn with_walk_route<R>(
        &self,
        name: &str,
        live: Option<RouteProjectionView<'_>>,
        read: impl FnOnce(Option<RouteProjectionView<'_>>) -> R,
    ) -> R {
        let Some(play) = self.play.as_ref() else {
            return read(live);
        };
        let manual = self
            .walk_arms()
            .lock()
            .expect("lock poisoned")
            .get(name)
            .cloned();
        play.with_map_route(
            name,
            manual.as_deref(),
            live.map(RouteProjectionView::to_host),
            |route| read(route.map(RouteProjectionView::from_host)),
        )
    }

    /// Test whether the current focus can use a selected map action without
    /// consuming the pending selection.
    pub fn walk_availability(
        &self,
        map: &WalkMap,
        kind: WalkActionKind,
        context: WalkMapContext,
        name: Option<&str>,
    ) -> Result<Tile, WalkActionError> {
        let origin = name.and_then(|name| self.walk_origin(name));
        map.availability(kind, context, origin)
    }

    /// Share the focused manual walk route with a renderer without cloning
    /// its tile or leg buffers.
    pub fn manual_walk_route(&self, name: &str) -> Option<Arc<nav_planner::router::Route>> {
        let arm = self
            .walk_arms()
            .lock()
            .expect("lock poisoned")
            .get(name)
            .cloned()?;
        let route = arm.lock().expect("lock poisoned").route.clone();
        route
    }

    /// Observed NPC services for the current map binding. Missing snapshot or
    /// stale observations produce no rows, never facts about a replacement.
    pub fn observed_walk_services(
        &self,
        name: &str,
        context: WalkMapContext,
    ) -> Vec<WalkObservedService> {
        self.with_slot_snapshot(name, |snapshot| {
            observed_walk_services(snapshot, context).unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// Build a frontend-owned catalogue from the map worker's ready lease.
    pub fn walk_catalogue_from_ready(
        &self,
        profile: &BoundProfile,
        world: Arc<NavWorld>,
        ready: Arc<WalkReadyCatalogue>,
    ) -> Result<(WalkCatalogue, bool), crate::walk_map::WalkMapCacheError> {
        WalkCatalogue::from_ready(world, profile, ready)
    }

    pub(crate) fn walk_state(&self, name: Option<&str>) -> WorldState {
        name.and_then(|name| self.walk_state_for(name))
            .unwrap_or_else(|| WorldState::empty().with_map_members(self.map_members()))
    }

    /// The focused slot's world state with this session's map members folded
    /// in, when the slot has a published state.
    fn walk_state_for(&self, name: &str) -> Option<WorldState> {
        self.with_slot_world_state(name, |_, state| {
            state.clone().with_map_members(self.map_members())
        })
    }

    pub(crate) fn walk_risk_input(&self, name: Option<&str>) -> host_play::admission::RiskInput {
        let world = self.nav_world();
        name.and_then(|name| self.walk_risk_input_for(name, world.as_deref()))
            .unwrap_or_else(|| host_play::admission::unavailable(self.map_members()))
    }

    /// The focused slot's admission risk input over its snapshot and the
    /// current world, when the slot has a published snapshot.
    fn walk_risk_input_for(
        &self,
        name: &str,
        world: Option<&NavWorld>,
    ) -> Option<host_play::admission::RiskInput> {
        self.with_slot_snapshot(name, |snapshot| {
            host_play::admission::capture(
                snapshot,
                host_play::admission::CaptureFlags {
                    map_members: self.map_members(),
                    off_debt: false,
                },
                Default::default(),
                world,
            )
        })
    }

    pub(crate) fn walk_origin(&self, name: &str) -> Option<Tile> {
        self.walk_slot_status(name).origin()
    }
}
