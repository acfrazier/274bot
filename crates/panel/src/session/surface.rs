//! Per-slot frame/input channels and the panel implementation of the slot surface.

use super::*;

/// Panel-side per-slot IO: the frame mailbox each rendered `FrameOutput` is
/// stored into (taken at the consume site), and the input channel drained
/// only while capture is on.
pub struct SlotIo {
    pub input: Arc<SlotInput>,
    pub pixels: Arc<FrameBuf>,
}

/// Panel adapter for the core's slot lifetimes: the per-slot input channel
/// and frame mailbox, the per-slot draw and audio policy fixed at spawn, and
/// the frontend facts dropped at a username-reuse boundary.
pub(super) struct PanelSurface<'a> {
    pub(super) focus: &'a Mutex<crate::focus::Focus>,
    #[cfg(feature = "scenario-luau")]
    pub(super) slot_frames: &'a Mutex<HashMap<String, Arc<FrameBuf>>>,
    pub(super) audio: &'a AudioGate<AudioOut>,
    pub(super) memory_override: Option<bool>,
    pub(super) map_desk: &'a mut frontend_core::MapDesk,
    pub(super) models: frontend_core::Models<'a>,
    /// The panel's per-frame client work, lent only to the vault rows
    /// that start the play.
    pub(super) frame_hook: Option<Arc<dyn frontend_core::frames::FrameHook>>,
}

impl SlotSurface for PanelSurface<'_> {
    type Io = SlotIo;

    fn attach(
        &mut self,
        name: &str,
        profile: &mut frontend_core::SpawnProfile<'_>,
        retained: Option<SlotIo>,
    ) -> SlotAttach<SlotIo> {
        let SlotIo { input, pixels } = retained.unwrap_or_else(|| SlotIo {
            input: SlotInput::new(),
            pixels: FrameBuf::new(),
        });
        #[cfg(feature = "scenario-luau")]
        self.slot_frames
            .lock()
            .expect("slot_frames lock is never poisoned")
            .insert(name.to_owned(), Arc::clone(&pixels));
        // Raster comes from the vault profile (the same source as
        // `bot_client_config`); a focus change never re-roles a live slot.
        let raster = profile.raster();
        // The session-only memory choice applies to this disposable spawn
        // profile only; it is never written to the vault.
        if let Some(lowmem) = self.memory_override {
            profile.set_lowmem(lowmem);
        }
        input.set_prefer_cpu(raster == RasterMode::Cpu);
        let render_focused = {
            let mut focus = self.focus.lock().expect("focus lock is never poisoned");
            focus
                .renderer_by
                .insert(name.to_string(), raster != RasterMode::Off);
            render_focused_for(&focus, name)
        };
        input.set_render_focused(render_focused);
        SlotAttach::new(
            SlotIo {
                input: Arc::clone(&input),
                pixels: Arc::clone(&pixels),
            },
            Some(input),
            Some(pixels),
        )
    }

    fn lifetime_reset(&mut self, _name: &str, walk_was_armed: bool) {
        if walk_was_armed {
            self.map_desk.clear_walk_dest();
        }
    }

    fn released(&mut self, name: &str) {
        self.audio.release(name);
        #[cfg(feature = "scenario-luau")]
        self.slot_frames
            .lock()
            .expect("slot_frames lock is never poisoned")
            .remove(name);
    }

    fn models(&mut self) -> frontend_core::Models<'_> {
        self.models.reborrow().with_map(&mut *self.map_desk)
    }

    /// The render mirror the slot threads read: the focused member's
    /// renderer, the capture pref and the frame cadences.
    fn draw_changed(&mut self, switch: frontend_core::command::DrawSwitch, on: bool) {
        use frontend_core::command::DrawSwitch;
        let mut focus = self.focus.lock().expect("focus lock is never poisoned");
        match switch {
            DrawSwitch::GameRenderer => {
                focus.renderer = on;
                if let Some(name) = focus.focused.clone() {
                    focus.renderer_by.insert(name, on);
                }
            }
            DrawSwitch::CaptureInput => focus.capture = on,
            DrawSwitch::SidecarFullRate => focus.sidecar_50 = on,
            DrawSwitch::FocusedFullRate => focus.focused_50 = on,
            DrawSwitch::LiveFullRate => focus.live_full_rate = on,
        }
    }

    fn frame_hook(&mut self) -> Option<Arc<dyn frontend_core::frames::FrameHook>> {
        self.frame_hook.take()
    }
}
