//! The session's front-end projections: the fleet and selection handles, the
//! fleet view, the resource meter, the host-capacity warning and the bound
//! play's world, game-data and bank reads.

use std::sync::Arc;

use super::OperatorSession;
#[cfg(any(test, feature = "test-support"))]
use crate::capacity::CapacityWarning;
use crate::capacity::{CapacityNotice, RenderPolicyLabel};
use crate::fleet::Fleet;
use crate::resources::ResourceView;
use crate::views::FleetView;
#[cfg(any(test, feature = "test-support"))]
use host::CapacityEval;

impl<Io> OperatorSession<Io> {
    pub fn fleet(&self) -> &Fleet {
        &self.fleet
    }
    pub fn members(&self) -> &[String] {
        self.fleet.members()
    }
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }
    /// Fleet rows, counts and the selected slot's detail as of the last
    /// poll. Both front ends render these instead of deriving their own.
    pub fn fleet_view(&self) -> FleetView<'_> {
        self.views.view(self.operations.last())
    }
    /// The process resource meter as of its last 1 Hz sample.
    pub fn resources(&self) -> &ResourceView {
        self.resources.view()
    }
    /// Shared host-capacity warning, when the host is behind.
    pub fn capacity_notice(&self) -> Option<&CapacityNotice> {
        self.capacity.as_ref()
    }
    /// Moves whenever [`Self::capacity_notice`] changed, so a front end
    /// copies the line only then.
    pub fn capacity_generation(&self) -> u64 {
        self.capacity_generation
    }
    /// The active [`crate::ViewportResidency`] policy.
    pub fn viewport_residency(&self) -> crate::prefs::ViewportResidency {
        self.viewport_residency
    }
    /// Effective render policy reported to the host capacity monitor.
    pub fn capacity_render_policy(&self) -> RenderPolicyLabel {
        self.capacity_render
    }
    /// Record what the front-end surface renders when viewport residency allows it.
    pub(crate) fn set_surface_capacity_render(&mut self, render: RenderPolicyLabel) {
        self.surface_capacity_render = render;
        self.sync_capacity_render();
    }
    /// Reconcile the effective capacity monitor render policy from the surface
    /// policy and [`Self::viewport_residency`].
    pub(crate) fn sync_capacity_render(&mut self) {
        let next = match (self.surface_capacity_render, self.viewport_residency) {
            (RenderPolicyLabel::Headless, _) | (_, crate::prefs::ViewportResidency::Headless) => {
                RenderPolicyLabel::Headless
            }
            (_, crate::prefs::ViewportResidency::ActiveOnly) => RenderPolicyLabel::OnlySelected,
            (surface, crate::prefs::ViewportResidency::Pinned) => surface,
        };
        if self.capacity_render != next {
            self.capacity_render = next;
            self.capacity_due = None;
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn inject_capacity_warning(&mut self, warning: CapacityWarning) {
        self.apply_capacity(CapacityEval::Warn(warning.to_host()));
    }
    /// Moves whenever a sample changed [`Self::resources`].
    pub fn resource_generation(&self) -> u64 {
        self.resources.generation()
    }
    /// Whether the bound map treats the world as members.
    pub fn map_members(&self) -> bool {
        self.play.as_ref().is_some_and(|play| play.map_members())
    }
    /// `name`'s known bank rows (empty without a play).
    pub fn bank_rows(&self, name: &str) -> nav_planner::bank_fetch::BankRows {
        self.play
            .as_ref()
            .map(|play| play.bank_rows(name))
            .unwrap_or_default()
    }
    /// The bound navigation world, once loaded.
    pub fn nav_world(&self) -> Option<Arc<nav_planner::world::NavWorld>> {
        self.play.as_ref()?.world()
    }
    /// The selected game data, once loaded.
    pub fn game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        self.play.as_ref()?.game_data()
    }
    /// The object-name table (empty without a play).
    pub fn obj_names(&self) -> Option<Arc<api::obj_names::ObjNames>> {
        self.play.as_ref().map(|play| play.obj_names())
    }
}
