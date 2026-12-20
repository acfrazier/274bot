//! The CPU rasterizer backend: the pixel-faithful Pix3D/Pix2D path moved
//! verbatim out of the renderer (task 4). The frame-stage bodies are the
//! old `game_draw` / `game_draw_main` / `title_screen_draw` split at the
//! `begin`/`scene`/`chrome` boundaries; the deep draw helpers (entity
//! passes, `draw_side`, `draw_interface`, the minimap compose, …) stay on
//! `Renderer` in `render/draw.rs` and are reached through `r`. `self.x`
//! became `r.x` and `client` became `core`; nothing else changed, so the
//! composited `draw_area` is byte-identical to the pre-task renderer.

use std::sync::OnceLock;

use super::retained_camera::OverlayCameraScope;
use crate::client::client::Client;
use crate::render::backend::{FrameKind, FrameOutput, RenderBackend, RenderFault, SceneProgress};
use crate::render::budget::RenderLimit;
use crate::render::Renderer;

mod chrome;
mod scene;
mod title;

/// Whether the current CPU scene pass belongs to a host render head.
static CPU_HOST_OVERLAYS: OnceLock<fn() -> bool> = OnceLock::new();

/// Install the host render-state query once. Without it, CPU rendering stays standalone.
pub fn set_cpu_host_overlay_hook(host_active: fn() -> bool) {
    let _ = CPU_HOST_OVERLAYS.set(host_active);
}

pub(crate) fn host_overlays_active() -> bool {
    CPU_HOST_OVERLAYS
        .get()
        .is_some_and(|host_active| host_active())
}

/// The software backend: draws with `Pix3D`/`Pix2D` into the renderer's
/// framebuffers. Its scalar scene state tracks the current paint and whether
/// its last complete live scene can be frozen.
pub struct CpuBackend {
    scene_progress: SceneProgress,
    valid_scene: bool,
    retained_3d: Option<Box<[i32]>>,
    allow_host_retention: bool,
    retained_allocations: u64,
    retained_camera: Option<[i32; 5]>,
    render_fault: Option<RenderFault>,
    recovered_frame: bool,
}

impl Default for CpuBackend {
    fn default() -> Self {
        Self {
            scene_progress: SceneProgress::NoScene,
            valid_scene: false,
            retained_3d: None,
            allow_host_retention: true,
            retained_allocations: 0,
            retained_camera: None,
            render_fault: None,
            recovered_frame: false,
        }
    }
}

impl CpuBackend {
    /// GPU's chrome helper must never retain a second CPU scene image.
    pub(crate) fn embedded() -> Self {
        Self {
            allow_host_retention: false,
            ..Self::default()
        }
    }

    fn host_retention_enabled(&self) -> bool {
        self.allow_host_retention && host_overlays_active()
    }

    fn capture_clean(&mut self, pixels: &[i32], camera: [i32; 5]) {
        const SCENE_PIXELS: usize = 512 * 334;
        assert_eq!(
            pixels.len(),
            SCENE_PIXELS,
            "CPU scene has its fixed dimensions"
        );
        if self.retained_3d.is_none() {
            self.retained_3d = Some(vec![0; SCENE_PIXELS].into_boxed_slice());
            self.retained_allocations = self.retained_allocations.saturating_add(1);
        }
        self.retained_3d
            .as_mut()
            .expect("retained scene was initialized")
            .copy_from_slice(pixels);
        self.retained_camera = Some(camera);
    }

    /// Exercise only the fixed clean-copy owner in the drawing-memory executable.
    #[cfg(feature = "draw-memory-profile")]
    #[doc(hidden)]
    pub fn profile_clean_copy(&mut self, pixels: &[i32]) -> &[i32] {
        self.capture_clean(pixels, [0; 5]);
        self.retained_3d
            .as_deref()
            .expect("the profile copy initialized its storage")
    }

    fn restore_or_clear(&self, r: &mut Renderer) {
        if let Some(game) = r.area_game.as_mut() {
            if let Some(clean) = self.retained_3d.as_ref().filter(|_| self.valid_scene) {
                game.pixels.copy_from_slice(clean);
            } else {
                game.pixels.fill(0);
            }
        }
    }

    fn draw_retained_overlays(
        &self,
        core: &mut Client,
        r: &mut Renderer,
        loading: bool,
    ) -> Result<(), RenderLimit> {
        let mut projection =
            OverlayCameraScope::enter(core, self.retained_camera.filter(|_| self.valid_scene));
        let core = projection.core();
        self.restore_or_clear(r);
        if loading {
            r.scene_loading_splash(core);
        }
        if let Some(game) = r.area_game.as_ref() {
            r.pix3d.set_clipping(game.width, game.height);
        }
        r.entity_overlays(core)?;
        r.coord_arrow(core);
        r.other_overlays(core)
    }

    fn recover_scene(&mut self, core: &mut Client, r: &mut Renderer, error: RenderLimit) {
        self.render_fault = Some(RenderFault::Budget(error));
        self.scene_progress = if self.valid_scene {
            SceneProgress::Retained
        } else {
            SceneProgress::NoScene
        };
        self.recovered_frame = false;
        if self.host_retention_enabled() {
            match self.draw_retained_overlays(core, r, !self.valid_scene) {
                Ok(()) => self.recovered_frame = true,
                Err(error) => self.render_fault = Some(RenderFault::Budget(error)),
            }
        }
    }
}

impl RenderBackend for CpuBackend {
    /// Frame start. In-game: `game_draw`'s pre-draw setup — the
    /// `scroll_cycle` tick, the deferred brightness re-gamma, and
    /// `prepare_game` (the chrome areas/sprites), then the `redraw_frame`
    /// compositing of the chrome strips and the frozen frame while the
    /// scene loads. Title screen: the logout teardown (`unload_title` and
    /// a one-shot `draw_area` cls), then `prepare_title` rebuilding all nine
    /// title regions from shared media.
    fn begin(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        self.render_fault = None;
        self.recovered_frame = false;
        self.scene_progress = SceneProgress::NoScene;
        if kind == FrameKind::Title || core.scene_state == 0 {
            self.valid_scene = false;
        }

        if kind == FrameKind::Title {
            title::begin_title(core, r);
        } else {
            chrome::begin_game(core, r);
        }
    }

    /// `gameDrawMain` from client-ts (4172): the 3D pass, run only
    /// in-game with the scene built. Adds the players, NPCs and projectiles
    /// as dynamic sprites, follows the orbit camera (or the cutscene camera
    /// while `cinema_cam`), applies the per-frame `camShake` jitter,
    /// renders the world into `area_game` (`Pix2D.cls()` + `render_all` +
    /// `removeSprites`, the TS 4238-4245 sequence); `composite_scene`
    /// blits it at (4, 4).
    /// `World.resetVisCalc` runs once on the first pass (TS runs it from the
    /// game-loading flow) so `render_all`'s visibility backing is
    /// populated. The overlay passes are no-ops while their lists/sprites
    /// are not ported; the fps pass is not ported either. `otherOverlays`
    /// (the main overlay and modal, TS 4250) draws into `area_game` before
    /// the blit.
    fn scene(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        self.scene_progress = SceneProgress::NoScene;
        if kind != FrameKind::Game || core.fullscreen_interface_id_0 != -1 {
            return;
        }
        if let Some(RenderFault::Budget(error)) = r.render_fault() {
            self.recover_scene(core, r, error);
            return;
        }
        if core.scene_state != 2 {
            scene::handle_inactive_scene(self, core, r);
            return;
        }
        scene::render_live_scene(self, core, r);
    }

    /// The (4, 4) `area_game` blit — the task-7 composite seam. The 3D
    /// pass rendered into `area_game` (and the overlay passes drew on top
    /// of it); this lands it in `draw_area` ahead of the 2D chrome, which
    /// is the same point the wgpu backend blits its scene texture at.
    fn composite_scene(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        if kind == FrameKind::Game
            && core.fullscreen_interface_id_0 == -1
            && (core.scene_state == 2 || (core.scene_state == 1 && self.host_retention_enabled()))
        {
            if let Some(game) = &r.area_game {
                game.blit_into(&mut r.draw_area, 4, 4);
            }
            #[cfg(feature = "render-diagnostics")]
            crate::render::diagnostics::dump_cpu_slot_pixels(
                r.area_game
                    .as_ref()
                    .map(|g| (g.pixels.as_slice(), g.width, g.height)),
                Some((
                    r.draw_area.pixels.as_slice(),
                    r.draw_area.width,
                    r.draw_area.height,
                )),
                core.scene_state,
            );
        }
    }

    /// 2D chrome. In-game: the rest of `game_draw` after the 3D pass — the
    /// side/chat minimenu triggers, the `draw_side`/`draw_chat` redraw
    /// logic (scrollbar, modal, drag), `minimapDraw` (11279) into `area_map`
    /// with its (550, 4) blit and the chrome re-blit guard, the
    /// icon-strip redraw, and the chat-mode buttons on `backbase1`.
    /// Title screen: `titleScreenDraw` (1489)'s compositing — the login UI
    /// into `image_title4` (360×200), the title regions into `draw_area`
    /// (2/3/5/6/7/8 only while `redraw_frame` is set), and the torch
    /// columns over `image_title0/1`.
    fn chrome(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        if self.render_fault.is_some() && !self.recovered_frame {
            return;
        }
        let result = if kind == FrameKind::Game && core.fullscreen_interface_id_0 != -1 {
            r.draw_fullscreen_377(core)
        } else if kind == FrameKind::Title {
            title::draw_title_chrome(core, r);
            Ok(())
        } else {
            chrome::draw_game_chrome(core, r)
        };
        if let Err(error) = result {
            self.render_fault = Some(RenderFault::Budget(error));
            self.recovered_frame = false;
        }
    }

    /// The composited frame, owned by the backend. `CpuBackend` keeps
    /// compositing into the renderer's `draw_area` (the tests and the
    /// `window` blit read it there) and hands back an owned copy; a
    /// `GpuBackend` (task 7) returns `FrameOutput::Texture` instead.
    fn finish(&mut self, r: &mut Renderer) -> FrameOutput {
        match self.render_fault {
            Some(fault) if !self.recovered_frame => FrameOutput::Refused(fault),
            _ => FrameOutput::PixMap(r.draw_area.clone()),
        }
    }

    fn render_fault(&self) -> Option<RenderFault> {
        self.render_fault
    }

    fn scene_progress(&self) -> SceneProgress {
        self.scene_progress
    }

    fn has_valid_scene(&self) -> bool {
        self.valid_scene
    }

    fn retained_storage_allocations(&self) -> u64 {
        self.retained_allocations
    }

    fn retained_storage_bytes(&self) -> usize {
        self.retained_3d
            .as_ref()
            .map_or(0, |pixels| std::mem::size_of_val(pixels.as_ref()))
    }

    fn render_bytes(&self) -> crate::render::budget::RenderBytes {
        crate::render::budget::RenderBytes {
            cpu_retained_3d: self.retained_storage_bytes(),
            scalar_state: std::mem::size_of::<Self>(),
            ..Default::default()
        }
    }
}
