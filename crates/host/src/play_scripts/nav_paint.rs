//! Cloneable overlay source for a catalog Traveller (`InteractReq::Walk`),
//! plus the test-only walk-cure read on it.
use std::collections::HashMap;
use std::sync::Arc;

use crate::script_runtime::NavBot;

/// Cloneable overlay source for a catalog Traveller (`InteractReq::Walk`).
/// The panel projects the borrowed route only while painting it, so compact
/// plans are never expanded into legacy `Route` allocations.
#[derive(Clone)]
pub struct ScriptNavPaint {
    pub(crate) navs: Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    /// The attached File scenario, told when a renderer painted a slot's
    /// script route.
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(crate) file: Arc<std::sync::OnceLock<crate::scenario_luau::FileRun>>,
}

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
impl ScriptNavPaint {
    /// The request id of `name`'s live script route, if it has one.
    pub fn route_request(&self, name: &str) -> Option<u64> {
        let navs = self.navs.lock().expect("script navs lock poisoned");
        navs.get(name)
            .filter(|bot| bot.has_route())
            .map(|bot| bot.route_request_id)
    }

    /// The renderer painted `frames` frames that drew `name`'s script route
    /// `route`. An attached File scenario credits the walk root that owns
    /// that route.
    pub fn note_painted_route(&self, name: &str, route: u64, frames: u64) {
        if let Some(role) = self.file.get().and_then(|run| run.role(name)) {
            role.note_nav_paint(route, frames);
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ScriptNavPaint {
    /// Read the per-frame host policy only while a native guarded route is live.
    pub fn native_walk_cure_poison_for_test(
        &self,
        name: &str,
    ) -> Option<script::survival::CurePoison> {
        let navs = self.navs.lock().ok()?;
        let bot = navs.get(name)?;
        bot.native_walk.as_ref().filter(|owner| owner.live())?;
        bot.guard.walk_guard.as_ref()?;
        bot.has_route().then_some(bot.guard.cure_poison)
    }
}
