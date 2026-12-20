// Focused Client implementation slice.
use super::*;

impl Client {
    pub fn set_draw(&mut self, draw: bool) {
        self.draw = draw;
        // `map_build` copies `draw` into `overlay_mesh` at rebuild time.
        // Live attach (panel `set_draw(true)` after an unheaded first
        // scene) must flip the same flag so later `set_ground` writes
        // overlay verts, not stamps-only.
        if let Some(world) = self.world.as_deref_mut() {
            world.overlay_mesh = draw;
        }
        // The minimap pixmap lives on the `Renderer`. Draw-off drops that
        // head; dirty the latch so the next attach recomposes from stamps.
        if !draw {
            self.minimap_level = -1;
        }
    }

    pub fn load_tex_averages(&mut self) {
        self.tex_average = crate::graphics::Pix3DDraw::cached_averages(
            &self.session_cache_dir(),
            self.config.lowmem,
        );
    }

    pub fn set_nav_debug_paint(&mut self, paint: Option<NavDebugPaint>) {
        self.nav_debug_paint = paint;
        self.nav_debug_charge = None;
        self.nav_debug_limit = None;
        self.nav_debug_paint_generation = self.nav_debug_paint_generation.wrapping_add(1);
    }

    pub fn set_budgeted_nav_debug_paint(
        &mut self,
        candidate: Result<
            (NavDebugPaint, Option<crate::render::budget::BudgetCharge>),
            crate::render::budget::RenderLimit,
        >,
    ) -> Result<(), crate::render::budget::RenderLimit> {
        match candidate {
            Ok((paint, charge)) => {
                self.nav_debug_paint = Some(paint);
                self.nav_debug_charge = charge;
                self.nav_debug_limit = None;
                self.nav_debug_paint_generation = self.nav_debug_paint_generation.wrapping_add(1);
                Ok(())
            }
            Err(limit) => {
                self.nav_debug_limit = Some(limit);
                Err(limit)
            }
        }
    }

    pub(crate) fn nav_debug_render_limit(&self) -> Option<crate::render::budget::RenderLimit> {
        self.nav_debug_limit
    }

    pub fn nav_debug_paint(&self) -> Option<&NavDebugPaint> {
        self.nav_debug_paint.as_ref()
    }

    pub(crate) fn nav_debug_paint_generation(&self) -> u64 {
        self.nav_debug_paint_generation
    }

    pub fn set_nav_debug_drawable(&mut self, drawable: bool) {
        self.nav_debug_drawable = drawable;
    }

    pub fn nav_debug_drawable(&self) -> bool {
        self.nav_debug_drawable
    }

    pub fn set_journal_paint_hidden(&mut self, hidden: bool) {
        if self.journal_paint_hidden == hidden {
            return;
        }
        self.journal_paint_hidden = hidden;
        if !hidden {
            self.redraw_side = true;
            self.redraw_icons = true;
        }
    }

    pub fn journal_paint_hidden(&self) -> bool {
        self.journal_paint_hidden
    }

    pub fn configure_login_memory(&mut self, lowmem: bool) -> bool {
        let disconnected = !self.ingame && !self.baton;
        debug_assert!(
            disconnected,
            "client memory mode can only be configured while disconnected"
        );
        if !disconnected {
            return false;
        }
        if self.config.lowmem == lowmem {
            return true;
        }
        self.config.lowmem = lowmem;
        self.load_tex_averages();
        if lowmem {
            self.stop_midi();
            self.midi_song = -1;
            self.next_music_delay = 0;
            self.wave_count = 0;
            self.waves
                .lock()
                .expect("wave playback lock poisoned")
                .stop();
        } else {
            self.jagfx = Self::unpack_jagfx(&self.session_cache_dir(), false, self.revision);
        }
        true
    }
}
