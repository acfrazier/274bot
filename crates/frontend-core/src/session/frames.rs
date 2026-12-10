//! The per-slot frame state the session shares: walk arms, published snapshots
//! and navigation world state, and the test seams that publish or finish them.

#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;

use host_play::WalkArms;

use super::OperatorSession;

impl<Io> OperatorSession<Io> {
    /// Whether a walk ended, was refused or was cancelled since the last
    /// call (clears the flag).
    pub fn take_walk_clear(&self) -> bool {
        self.frames.take_walk_clear()
    }
    /// Read `name`'s walk arm (tests and the live probe proofs).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_walk_arm<R>(
        &self,
        name: &str,
        f: impl FnOnce(&host_play::WalkArm) -> R,
    ) -> Option<R> {
        let arm = self
            .frames
            .walk_arms()
            .lock()
            .expect("lock poisoned")
            .get(name)
            .cloned()?;
        let arm = arm.lock().expect("lock poisoned");
        Some(f(&arm))
    }
    /// Whether `name` has an armed walk route.
    pub fn walk_route_armed(&self, name: &str) -> bool {
        self.frames
            .walk_arms()
            .lock()
            .expect("lock poisoned")
            .get(name)
            .is_some_and(|arm| arm.lock().expect("lock poisoned").route.is_some())
    }
    /// Read `name`'s latest published snapshot.
    pub fn with_slot_snapshot<R>(
        &self,
        name: &str,
        f: impl FnOnce(&api::snapshot::GameSnapshot) -> R,
    ) -> Option<R> {
        self.frames.with_snapshot(name, f)
    }
    /// Demand the projection scene (ground heights and loc hulls) in
    /// `name`'s published snapshot, and in no other slot's; `None` releases
    /// the demand. A viewport asks only while it is on screen; every other
    /// slot's frame pays one atomic load and builds nothing.
    pub fn set_scene_demand(&self, name: Option<&str>) {
        if self.viewport_residency == crate::prefs::ViewportResidency::Headless {
            self.frames.set_scene_demand(None);
        } else {
            self.frames.set_scene_demand(name);
        }
    }
    /// Read `name`'s latest published snapshot with its navigation world
    /// state (kept when the launch asked for it).
    pub fn with_slot_world_state<R>(
        &self,
        name: &str,
        f: impl FnOnce(&api::snapshot::GameSnapshot, &nav_planner::WorldState) -> R,
    ) -> Option<R> {
        self.frames.with_world_state(name, f)
    }
    pub(crate) fn walk_arms(&self) -> &WalkArms {
        self.frames.walk_arms()
    }
    pub(crate) fn frames(&self) -> &crate::frames::FrameShared {
        &self.frames
    }
    /// Hand over the front end's walk arms (the map its WalkTo arms and
    /// its slot hook follows) so the rows show those walks too.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_walk_arms(&mut self, arms: WalkArms) {
        let shared =
            Arc::get_mut(&mut self.frames).expect("walk arms are replaced before any play starts");
        shared.replace_walk_arms(arms);
    }
    /// Publish a retained snapshot and navigation state for frontend tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn publish_test_snapshot(
        &mut self,
        name: &str,
        snapshot: api::snapshot::GameSnapshot,
        world_state: nav_planner::WorldState,
    ) {
        self.frames
            .publish_test_snapshot(name, snapshot, world_state);
    }
    /// Complete a retained walk arm and raise the next-frame clear signal.
    #[cfg(any(test, feature = "test-support"))]
    pub fn finish_walk_for_test(&mut self, name: &str) {
        let arm = self
            .frames
            .walk_arms()
            .lock()
            .expect("walk_arms lock poisoned")
            .get(name)
            .cloned();
        if let Some(arm) = arm {
            arm.lock().expect("arm lock poisoned").route = None;
        }
        self.frames.mark_walk_clear();
    }
}
