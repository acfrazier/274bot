//! Render-world residency, paint flags, and redraw operations on the adapted `Client`.

use super::Client;
use crate::render::Renderer;
use client::render::backend::FrameOutput;
use client::render::budget::{BudgetCharge, RenderLimit};
use client::render::nav_debug::NavDebugPaint;

impl Client {
    /// Paint this client's current frame through `renderer`.
    pub fn redraw_with(&mut self, renderer: &mut Renderer) -> FrameOutput {
        renderer.mainredraw(&mut self.0)
    }

    /// Enable or disable client drawing.
    pub fn set_draw(&mut self, draw: bool) {
        self.0.set_draw(draw);
    }

    /// Keep or drop the resident 3D render world.
    pub fn set_render_world_wanted(&mut self, wanted: bool) {
        self.0.set_render_world_wanted(wanted);
    }

    /// Hydrate the 3D render world when it is absent.
    pub fn ensure_render_world(&mut self) {
        self.0.ensure_render_world();
    }

    /// Strip overlay meshes from the resident render world.
    pub fn dematerialize_world_overlay(&mut self) {
        if let Some(world) = self.0.world_mut() {
            world.dematerialize_overlay();
        }
    }

    /// Re-arm share-light on the resident render world after its loc models were lost.
    pub fn rearm_world_share_light(&mut self) {
        if let Some(world) = self.0.world_mut() {
            world.share_light_pending = true;
        }
    }

    /// Mark the minimap stale so the next frame recomposes it.
    pub fn reset_minimap_level(&mut self) {
        self.0.minimap_level = -1;
    }

    /// Hide or show the quest journal paint.
    pub fn set_journal_paint_hidden(&mut self, hidden: bool) {
        self.0.set_journal_paint_hidden(hidden);
    }

    /// Whether the quest journal paint is hidden.
    pub fn journal_paint_hidden(&self) -> bool {
        self.0.journal_paint_hidden()
    }

    /// Allow or suppress the navigation debug overlay.
    pub fn set_nav_debug_drawable(&mut self, drawable: bool) {
        self.0.set_nav_debug_drawable(drawable);
    }

    /// Replace the navigation debug overlay without a render-budget charge.
    pub fn set_nav_debug_paint(&mut self, paint: Option<NavDebugPaint>) {
        self.0.set_nav_debug_paint(paint);
    }

    /// Install a budgeted navigation debug overlay, or report the render limit it hit.
    pub fn set_budgeted_nav_debug_paint(
        &mut self,
        candidate: Result<(NavDebugPaint, Option<BudgetCharge>), RenderLimit>,
    ) -> Result<(), RenderLimit> {
        self.0.set_budgeted_nav_debug_paint(candidate)
    }

    /// Whether client drawing is enabled.
    pub fn draw_enabled(&self) -> bool {
        self.0.draw
    }

    /// Whether the 3D render world should stay resident.
    pub fn render_world_wanted(&self) -> bool {
        self.0.render_world_wanted()
    }

    /// The installed navigation debug overlay.
    pub fn nav_debug_paint(&self) -> Option<&NavDebugPaint> {
        self.0.nav_debug_paint()
    }

    /// Bytes the resident render world holds in render-only storage, `0` when absent.
    pub fn render_world_storage_bytes(&self) -> usize {
        self.0
            .world()
            .map_or(0, |world| world.render_storage_bytes())
    }

    /// Whether the navigation debug overlay may draw.
    pub fn nav_debug_drawable(&self) -> bool {
        self.0.nav_debug_drawable()
    }

    /// Orbit camera yaw.
    pub fn orbit_camera_yaw(&self) -> i32 {
        self.0.orbit_camera_yaw
    }

    /// Minimap mode; `0` is the clickable minimap.
    pub fn minimap_state(&self) -> i32 {
        self.0.minimap_state
    }

    /// Run `paint` with an in-game scene shown as loading when `loading`, restoring the scene state after.
    #[cfg(any(feature = "render-test-hooks", feature = "draw-memory-case"))]
    pub fn paint_loading_scene<T>(
        &mut self,
        loading: bool,
        paint: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = (loading && self.0.ingame).then_some(self.0.scene_state);
        if previous.is_some() {
            self.0.scene_state = 1;
        }
        let guard = SceneStateRestore {
            client: self,
            previous,
        };
        paint(&mut *guard.client)
    }
}

#[cfg(any(feature = "render-test-hooks", feature = "draw-memory-case"))]
struct SceneStateRestore<'a> {
    client: &'a mut Client,
    previous: Option<i32>,
}

#[cfg(any(feature = "render-test-hooks", feature = "draw-memory-case"))]
impl Drop for SceneStateRestore<'_> {
    fn drop(&mut self) {
        if let Some(previous) = self.previous {
            self.client.0.scene_state = previous;
        }
    }
}
