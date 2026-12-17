//! Renderer, draw, capture, raster and low-memory settings.

use super::*;
use frontend_core::command::{
    AccountCommand, DisplayCommand, NoticesCommand, PreferencesCommand, ProfileCommand, RunCommand,
    ScriptsCommand, SessionCommand,
};

/// The Game-pane raster switch a confirmation would guard: the mode being
/// switched to, the client's current CPU preference and whether its slot is
/// already spawned.
pub struct RasterSwitch {
    pub next: RasterMode,
    pub prefer_cpu: bool,
    pub slot_spawned: bool,
}

impl Session {
    /// Focused member's game renderer ([`DrawSwitch::GameRenderer`]); mirrored onto
    /// `Focus.renderer`, read by the slot's frame hook.
    pub fn set_renderer(&mut self, on: bool) {
        self.submit(
            OperatorCommand::Preferences(PreferencesCommand::Display(DisplayCommand::SetDraw(
                DrawSwitch::GameRenderer,
                on,
            ))),
            Targets::Application,
        );
    }

    /// Sidecar-50 pref: wall/grid members render at 50 fps instead of the 1 fps watch cadence.
    /// The core wakes parked members so the raise is not held up by the 1 s watch bound.
    pub fn set_sidecar_50(&mut self, on: bool) {
        self.submit_draw(DrawSwitch::SidecarFullRate, on);
    }

    /// Game-pane 50 fps for whoever is focused. Does not follow that
    /// client onto the rail.
    pub fn set_focused_50(&mut self, on: bool) {
        self.submit_draw(DrawSwitch::FocusedFullRate, on);
    }

    /// Choose how 3D viewport worlds and render heads stay resident across slots.
    pub fn set_viewport_residency(&mut self, residency: frontend_core::ViewportResidency) {
        self.setting_drafts.viewport_residency = Some(residency);
        self.submit(
            OperatorCommand::Preferences(PreferencesCommand::Display(
                DisplayCommand::SetViewportResidency(residency),
            )),
            Targets::Application,
        );
        self.settle_setting_drafts();
    }

    /// Viewport residency shown by the selector: the pending choice, else the saved value.
    pub fn viewport_residency_shown(&self) -> frontend_core::ViewportResidency {
        self.setting_drafts.viewport_residency.unwrap_or_else(|| {
            self.focus
                .lock()
                .expect("focus lock is never poisoned")
                .residency()
        })
    }

    /// Submit a saved draw switch. The checkbox shows the pending draft
    /// ([`Self::setting_drafts`]); policy and render mirror change once the saved value does.
    fn submit_draw(&mut self, switch: DrawSwitch, on: bool) {
        match switch {
            DrawSwitch::CaptureInput => self.setting_drafts.capture = Some(on),
            DrawSwitch::SidecarFullRate => self.setting_drafts.sidecar_50 = Some(on),
            DrawSwitch::FocusedFullRate => self.setting_drafts.focused_50 = Some(on),
            DrawSwitch::GameRenderer | DrawSwitch::LiveFullRate => {}
        }
        self.submit(
            OperatorCommand::Preferences(PreferencesCommand::Display(DisplayCommand::SetDraw(
                switch, on,
            ))),
            Targets::Application,
        );
        self.settle_setting_drafts();
    }

    /// What a saved draw switch's checkbox shows: the operator's choice
    /// while its write is pending, else the saved value.
    pub(crate) fn draw_shown(&self, switch: DrawSwitch) -> bool {
        let focus = self.focus.lock().expect("focus lock is never poisoned");
        match switch {
            DrawSwitch::CaptureInput => self.setting_drafts.capture.unwrap_or(focus.capture),
            DrawSwitch::SidecarFullRate => {
                self.setting_drafts.sidecar_50.unwrap_or(focus.sidecar_50)
            }
            DrawSwitch::FocusedFullRate => {
                self.setting_drafts.focused_50.unwrap_or(focus.focused_50)
            }
            DrawSwitch::GameRenderer => focus.renderer,
            DrawSwitch::LiveFullRate => focus.live_full_rate,
        }
    }

    /// Confirm the render-all warning. OK draws wall members for this launch only. "Don't show
    /// again" submits the acknowledgement; members draw and the confirm closes only once the
    /// saved value holds ([`Self::settle_notice_windows`]).
    pub fn confirm_render_all(&mut self, remember: bool) {
        if remember && self.persist_ui {
            self.core
                .stage_notice(frontend_core::OperatorNotice::RenderAllWarning);
            self.submit(
                OperatorCommand::Preferences(PreferencesCommand::Notices(
                    NoticesCommand::AcknowledgeNotice,
                )),
                Targets::Application,
            );
            self.wall.render_all_confirming = true;
            self.settle_notice_windows();
        } else {
            self.set_render_all(true);
            self.wall.render_all_warn_open = false;
            self.core
                .dismiss_setting_failure(frontend_core::Setting::Notice(
                    frontend_core::OperatorNotice::RenderAllWarning,
                ));
            if remember {
                self.ui.render_all_warning_ack = true;
            }
        }
    }

    /// Render every wall member (`all`) or only the focused one; the core records the policy and
    /// wakes every slot.
    pub(crate) fn set_render_all(&mut self, all: bool) {
        if all && self.viewport_residency_shown() == frontend_core::ViewportResidency::ActiveOnly {
            self.set_viewport_residency(frontend_core::ViewportResidency::Pinned);
        }
        self.submit(
            OperatorCommand::Preferences(PreferencesCommand::Display(
                DisplayCommand::SetRenderAll(all),
            )),
            Targets::Application,
        );
        self.focus
            .lock()
            .expect("focus lock is never poisoned")
            .only_render_selected = !all;
        self.core.wake_all_slots();
    }

    /// Ephemeral: every drawing slot at 50 fps, focused included. Not sidecar-50, not persisted.
    pub fn set_live_full_rate(&mut self, on: bool) {
        self.submit_draw(DrawSwitch::LiveFullRate, on);
    }

    /// Mirror the sidecar-50 pref onto every slot's frame-cadence latch each UI frame.
    pub(super) fn sync_sidecar_cadence(&mut self) {
        let focus = self.focus.lock().expect("focus lock is never poisoned");
        for (name, slot) in self.core.slots() {
            slot.input.set_full_rate(full_rate_for(&focus, name));
        }
    }

    /// Mirror the Game-pane owner independently of either frame-cadence
    /// latch. Only changed bits wake their corresponding slot.
    pub(super) fn sync_render_focus(&self) {
        let focus = self.focus.lock().expect("focus lock is never poisoned");
        for (name, slot) in self.core.slots() {
            let render_focused = render_focused_for(&focus, name);
            if slot.input.render_focused() != render_focused {
                slot.input.set_render_focused(render_focused);
                self.core.wake_slot(name);
            }
        }
    }

    /// Mirror effective nav settings onto slot threads. Repeated UI frames
    /// retain the same Arc and generation so they do not invalidate the
    /// focused slot's materialized nav view.
    pub(super) fn sync_nav_publish(&self) {
        let next = self.effective_nav();
        let mut publish = self
            .nav_publish
            .lock()
            .expect("nav_publish lock is never poisoned");
        if *publish.settings != next {
            publish.settings = Arc::new(next);
            publish.generation = publish.generation.wrapping_add(1);
        }
    }

    /// Live overlay when a scenario armed one, else the operator prefs.
    pub fn effective_nav(&self) -> NavSettings {
        let settings = self
            .nav_overlay
            .clone()
            .unwrap_or_else(|| self.ui.nav.clone());
        crate::nav_settings::apply_paint_override(&settings, self.nav_paints_override)
    }

    /// Set the headed live paint choice without changing saved preferences.
    pub fn set_nav_paints_override(&mut self, value: Option<bool>) {
        self.nav_paints_override = value;
        self.sync_nav_publish();
    }

    /// Game window open/close. Closing drops the live drain but keeps the capture pref;
    /// reopening re-attaches it.
    pub fn set_game_pane_open(&mut self, open: bool) {
        let mut focus = self.focus.lock().expect("focus lock is never poisoned");
        let was = focus.game_pane_open;
        focus.game_pane_open = open;
        let name = focus.focused.clone();
        let capture = focus.capture;
        drop(focus);
        if was && !open {
            if capture {
                self.capture_off();
            }
        } else if !was && open && capture {
            if let Some(name) = name.as_deref() {
                self.capture_on(name);
            }
        }
        if let Some(name) = name {
            self.core.wake_slot(&name);
        }
    }

    /// Capture checkbox ([`DrawSwitch::CaptureInput`]). On attaches a fresh channel and enables
    /// the focused slot's drain; off detaches user input, and the consumer releases its own held
    /// keys even without queued ups.
    pub fn set_capture(&mut self, on: bool) {
        self.submit_draw(DrawSwitch::CaptureInput, on);
    }

    pub(super) fn capture_on(&mut self, name: &str) {
        if let Some(slot) = self.core.slot_io(name) {
            let tx = InputSender::connect(&slot.input);
            slot.input.set_enabled(true);
            self.map_desk.set_input_sender(Some(tx));
        } else {
            self.map_desk.set_input_sender(None);
        }
    }

    pub(super) fn capture_off(&mut self) {
        if let Some(slot) = self.focused_slot() {
            slot.input.set_enabled(false);
        }
        self.map_desk.set_input_sender(None);
    }

    /// Memory control: the pending choice for the focused bot, else the queued next-login mode.
    /// The mode changes only once the choice is durable ([`Self::apply_lowmem_choice`]).
    pub fn focused_lowmem(&self) -> bool {
        let focused = self.core.selected();
        self.launch_previews
            .lowmem(focused)
            .or_else(|| self.queued_lowmem(focused))
            .unwrap_or(self.ui.lowmem)
    }

    /// The queued memory mode for the focused bot, if it has one.
    fn queued_lowmem(&self, focused: Option<&str>) -> Option<bool> {
        focused.and_then(|name| self.core.memory_mode(name))
    }

    /// Game-pane none/GPU/CPU control: pending choice for the focused bot, else the applied mode.
    /// Rail members stay GPU (CPU/none only as fallback via `set_draw` / `prefer_cpu`).
    pub fn focused_raster(&self) -> RasterMode {
        self.launch_previews
            .raster(self.core.selected())
            .unwrap_or(self.ui.raster)
    }

    /// Choose the Game-pane raster. A launch choice takes effect only once its write is durable
    /// ([`Self::apply_raster_choice`]). Returns whether the choice was accepted.
    pub fn set_focused_raster(&mut self, raster: RasterMode) -> bool {
        let effect = LaunchEffect::Raster {
            raster,
            profile: self.focused_name(),
        };
        self.choose_launch(&["raster"], serde_json::to_value(raster).ok(), effect)
    }

    /// Apply a durable raster. Off is `set_draw` on the focused client; Gpu↔Cpu flips
    /// `prefer_cpu` and reattaches the backend on the same client, never a restart.
    /// Rail members are untouched. `profile` is the bot focused when the choice was made; the
    /// focused client follows only while it is still focused.
    pub(super) fn apply_raster_choice(&mut self, raster: RasterMode, profile: Option<String>) {
        let focused = self.focused_name() == profile;
        if focused {
            self.ui.raster = raster;
        }
        if let Some(name) = &profile {
            if let Err(error) = self.submit_profile_write(
                OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetRaster(
                    raster,
                ))),
                name,
            ) {
                self.error = Some(error);
            }
        }
        if focused {
            self.set_renderer(raster != RasterMode::Off);
        }
        let Some(name) = profile else {
            return;
        };
        if raster == RasterMode::Off {
            return;
        }
        if let Some(slot) = self.core.slot_io(&name) {
            slot.input.set_prefer_cpu(raster == RasterMode::Cpu);
        }
    }

    /// Choose the Game pane's memory mode for its next login. Durable-only, like
    /// [`Self::set_focused_raster`].
    pub fn set_focused_lowmem(&mut self, lowmem: bool) -> bool {
        self.clear_message();
        let effect = LaunchEffect::Lowmem {
            lowmem,
            profile: self.focused_name(),
        };
        self.choose_launch(&["lowmem"], Some(serde_json::Value::Bool(lowmem)), effect)
    }

    /// Apply a durable memory choice: queue the next login mode of `profile`, the bot focused
    /// when it was made.
    /// Neither the client nor its speaker changes while the setting is saved.
    pub(super) fn apply_lowmem_choice(&mut self, lowmem: bool, profile: Option<String>) {
        if self.focused_name() == profile {
            self.ui.lowmem = lowmem;
        }
        let Some(name) = profile else {
            return;
        };
        let mode = if lowmem {
            api::lifecycle::MemoryMode::Low
        } else {
            api::lifecycle::MemoryMode::High
        };
        if let Err(error) = self.submit_profile_write(
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetMemoryMode(mode))),
            &name,
        ) {
            self.error = Some(error);
        }
    }

    /// Login-time vs current memory mode for the focused slot: drives the
    /// mem notice and the Relog-now button. `None` without a focused slot
    /// that has both a recorded login and a vault row.
    pub fn focused_memory_notice(&self) -> Option<frontend_core::MemoryNotice> {
        let name = self.focused_name()?;
        self.core.memory_status(&name)
    }

    /// Whether the focused slot has work a Relog-now would interrupt or
    /// discard, including a Start still waiting for admission.
    pub fn focused_memory_relog_warning(&self) -> bool {
        let Some(name) = self.focused_name() else {
            return false;
        };
        self.core.memory_relog_warning(&name) || self.scripts.start_waiting(&name)
    }

    /// Explicit Relog-now through the login FIFO. Running or queued script work needs a second
    /// confirming click. The button is drawn only for a focused bot with a memory notice, so the
    /// early return is not clickable.
    pub fn request_focused_memory_relog(&mut self) -> bool {
        let Some(name) = self.focused_name() else {
            return false;
        };
        let armed = self.mem_relog_armed.as_deref() == Some(name.as_str());
        if self.focused_memory_relog_warning() && !armed {
            self.mem_relog_armed = Some(name);
            return false;
        }
        self.mem_relog_armed = None;
        self.scripts.stage_cancel_queued("logged out");
        self.submit(
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::CancelQueuedStart)),
            Targets::Profile(&name),
        );
        self.apply_script_notice();
        self.submit_reporting(
            OperatorCommand::Session(SessionCommand::RelogNow),
            Targets::Profile(&name),
        );
        true
    }

    /// Whether the mem-popup Relog-now is armed for the focused bot (a
    /// running script needs the second confirming click).
    pub fn mem_relog_armed(&self) -> bool {
        let focused = self.focused_name();
        focused.is_some_and(|name| self.mem_relog_armed.as_deref() == Some(name.as_str()))
    }

    /// GPU↔CPU (not Off) reattaches the renderer on the same client,
    /// never a restart or logout.
    pub fn raster_switch_needs_confirm(_switch: RasterSwitch) -> bool {
        false
    }

    /// Pick a raster. Off is `set_draw`. GPU↔CPU on the Game-pane client
    /// drops + reattaches the renderer (never a logout). Rail members stay
    /// GPU/lowmem.
    pub fn request_focused_raster(&mut self, raster: RasterMode) {
        if self.focused_raster() == raster {
            return;
        }
        let _ = self.set_focused_raster(raster);
    }

    /// Queue the Game pane's memory mode for its next login.
    pub fn request_focused_lowmem(&mut self, lowmem: bool) {
        if self.focused_lowmem() == lowmem {
            return;
        }
        let _ = self.set_focused_lowmem(lowmem);
    }

    /// Apply a session-only memory choice to every slot, including companions.
    pub fn set_memory_override(&mut self, memory_override: Option<bool>) {
        self.memory_override = memory_override;
    }
}
