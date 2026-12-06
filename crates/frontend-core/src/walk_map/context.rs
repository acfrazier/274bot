use nav_planner::contract::PackId;
use nav_planner::map::identity::Digest;

/// The map command binding. Focus is a host token, not a UI identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkMapContext {
    focus: Option<host_play::walk_map::FocusToken>,
    nav: PackId,
    overlay: Option<Digest>,
    generation: u64,
}

impl WalkMapContext {
    pub(crate) fn from_host(context: host_play::walk_map::MapContext) -> Self {
        Self {
            focus: context.focus,
            nav: context.nav,
            overlay: context.overlay,
            generation: context.generation,
        }
    }

    pub(crate) fn to_host(self) -> host_play::walk_map::MapContext {
        host_play::walk_map::MapContext {
            focus: self.focus,
            nav: self.nav,
            overlay: self.overlay,
            generation: self.generation,
        }
    }

    /// Bind a map view without a slot focus, for catalogue-only browsing.
    pub fn browsing(nav: PackId, overlay: Option<Digest>, generation: u64) -> Self {
        Self {
            focus: None,
            nav,
            overlay,
            generation,
        }
    }

    /// Ownership key for the navigation world bound to this map.
    pub fn nav_pack_id(self) -> PackId {
        self.nav
    }

    /// POI catalogue identity bound to this map, if available.
    pub fn overlay_identity(self) -> Option<Digest> {
        self.overlay
    }

    /// Update the catalogue identity without changing focus or navigation.
    pub fn with_overlay(mut self, overlay: Option<Digest>) -> Self {
        self.overlay = overlay;
        self
    }

    /// Profile binding generation.
    pub fn generation(self) -> u64 {
        self.generation
    }

    /// Whether this binding contains a live focused slot token.
    pub fn has_focus(self) -> bool {
        self.focus.is_some()
    }

    /// Destination identity ignores the slot focus, as the host map does.
    pub fn same_destination(self, other: Self) -> bool {
        self.to_host().dest_eq(&other.to_host())
    }
}
