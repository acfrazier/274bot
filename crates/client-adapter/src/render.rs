//! Render surfaces over `client::render`, with an opaque [`Renderer`] that
//! only builds the stock CPU/GPU backends.

#[cfg(feature = "render-diagnostics")]
pub use client::render::diagnostics;
#[cfg(feature = "draw-memory-case")]
pub use client::render::memory_case;
pub use client::render::{backend, budget, media, nav_debug};

use backend::{BackendKind, FrameOutput, RenderFault, SceneProgress};
use budget::RenderBytes;
use client::client::Client as RawClient;

/// Screen-space overlay box of the NPC in slot `index`, `None` without projectable geometry.
pub fn npc_overlay_box(client: &crate::Client, index: usize) -> Option<[(i32, i32); 8]> {
    client::render::npc_overlay_box(client.raw(), index)
}

/// Per-slot renderer; no caller-supplied `RenderBackend` can reach it.
pub struct Renderer(client::render::Renderer);

impl Renderer {
    /// Build a renderer on `prefer`; a GPU preference falls back to the CPU backend when unavailable.
    pub fn new_prefer(lowmem: bool, prefer: BackendKind) -> Self {
        Self(client::render::Renderer::new_prefer(
            lowmem,
            prefer == BackendKind::Gpu,
        ))
    }

    /// Mutably borrow the underlying `client::render::Renderer` (test fixtures only).
    #[cfg(any(test, feature = "test-support"))]
    pub fn as_raw_mut(&mut self) -> &mut client::render::Renderer {
        &mut self.0
    }

    pub(crate) fn mainredraw(&mut self, client: &mut RawClient) -> FrameOutput {
        self.0.mainredraw(client)
    }

    pub fn backend_kind(&self) -> BackendKind {
        self.0.backend_kind()
    }

    #[cfg(feature = "draw-memory-case")]
    pub fn memory_case_census(&self, output: &FrameOutput) -> memory_case::Census {
        self.0.memory_case_census(output)
    }

    pub fn release_nav_debug_overlay(&mut self) {
        self.0.release_nav_debug_overlay();
    }

    pub fn scene_progress(&self) -> SceneProgress {
        self.0.scene_progress()
    }

    pub fn has_valid_scene(&self) -> bool {
        self.0.has_valid_scene()
    }

    pub fn render_fault(&self) -> Option<RenderFault> {
        self.0.render_fault()
    }

    pub fn retained_storage_allocations(&self) -> u64 {
        self.0.retained_storage_allocations()
    }

    pub fn retained_storage_bytes(&self) -> usize {
        self.0.retained_storage_bytes()
    }

    pub fn render_bytes(&self) -> RenderBytes {
        self.0.render_bytes()
    }
}
