//! Focus and selection of slots, background acknowledgement and startup-focus cancellation.

use super::*;
use frontend_core::command::{NoticesCommand, PreferencesCommand, SessionCommand};

impl Session {
    /// Frames for the Game pane: the focused slot's mailbox, else the first spawned slot.
    pub fn focused_pixels(&self) -> Option<Arc<FrameBuf>> {
        if let Some(slot) = self.focused_slot() {
            return Some(Arc::clone(&slot.pixels));
        }
        self.core
            .slots()
            .values()
            .next()
            .map(|s| Arc::clone(&s.pixels))
    }

    /// Username of the focused slot, else the first spawned slot.
    pub fn tv_name(&self) -> Option<String> {
        self.focused_name()
            .filter(|n| self.core.slots().contains_key(n))
            .or_else(|| self.core.slots().keys().next().cloned())
    }

    pub(super) fn focused_slot(&self) -> Option<&SlotIo> {
        self.core.slot_io(self.core.selected()?)
    }

    /// Switch focus only onto an already-live slot. Capture sequencing uses
    /// this instead of [`Self::select`] so a missing actor cannot spawn.
    pub fn focus_existing(&mut self, name: &str) -> Result<(), String> {
        if !self.core.slots().contains_key(name) {
            return Err(format!("pair capture actor {name} is not a live slot"));
        }
        self.apply_focus(name);
        self.clear_resolved_error();
        Ok(())
    }

    /// Switch the focused profile. A parked vault name spawns on first select (login FIFO);
    /// running slots stay up. Capture follows focus when the capture toggle is on. The profile
    /// editor stays on the profile being edited.
    /// New slots inherit the vault profile's auto-login and logout latch.
    ///
    /// Clicking a member is pure focus: no socket is swapped and every slot keeps running.
    pub fn select(&mut self, name: &str) {
        if self.refuse_saving(OperatorCommand::Session(SessionCommand::Select), name) {
            return;
        }
        self.core.stage_select_opens_slot();
        if let Some(submitted) = self.submit(
            OperatorCommand::Session(SessionCommand::Select),
            Targets::Profile(name),
        ) {
            if let Some(error) = self.core.command_failure(submitted.request()) {
                self.error = Some(error.to_string());
            }
        }
        self.apply_focus(name);
        self.restore_script_heading(name);
        self.clear_resolved_error();
        if !self.multibox {
            self.maybe_offer_background_ack();
        }
    }

    pub fn background_bot_count(&self) -> usize {
        self.core.background_bot_count()
    }

    pub(super) fn maybe_offer_background_ack(&mut self) {
        if !self.persist_ui
            || self.ui.background_bots_ack
            || frontend_core::resources::background_bots_acked(&self.preferences)
        {
            return;
        }
        if self.background_bot_count() == 0 {
            return;
        }
        self.background_ack_open = true;
    }

    /// Persist "don't show again" for the background-bots notice; the dialog closes once saved.
    pub fn ack_background_bots(&mut self) {
        if self.persist_ui {
            self.core
                .stage_notice(frontend_core::OperatorNotice::BackgroundBots);
            self.submit(
                OperatorCommand::Preferences(PreferencesCommand::Notices(
                    NoticesCommand::AcknowledgeNotice,
                )),
                Targets::Application,
            );
            frontend_core::resources::clear_background_bots_ack_error(&mut self.error);
        } else {
            self.background_ack_open = false;
        }
    }

    /// Dismiss the notice this time; it can appear again on the next trigger.
    /// Closing it resolves a failed save the dialog showed.
    pub fn dismiss_background_ack(&mut self) {
        self.background_ack_open = false;
        self.core
            .dismiss_setting_failure(frontend_core::Setting::Notice(
                frontend_core::OperatorNotice::BackgroundBots,
            ));
    }

    pub(super) fn cancel_startup_focus(&mut self) {
        self.startup_focus_pending = None;
    }

    pub(super) fn cancel_startup_focus_for_removed_profile(&mut self, name: &str) {
        if self.startup_focus_pending.as_ref().is_some_and(|focus| {
            matches!(focus, StartupFocus::Restore)
                || matches!(focus, StartupFocus::SavedProfile(target) if target == name)
        }) {
            self.cancel_startup_focus();
        }
    }

    pub(crate) fn apply_focus(&mut self, name: &str) {
        self.cancel_startup_focus();
        self.persist_last_focus(name);
        let (old, capture, pane_open) = {
            let focus = self.focus.lock().expect("focus lock is never poisoned");
            if focus.focused.as_deref() == Some(name) {
                let attach = focus.capture && focus.game_pane_open;
                drop(focus);
                if attach {
                    self.ensure_capture_attached(name);
                }
                self.submit(
                    OperatorCommand::Session(SessionCommand::Select),
                    Targets::Profile(name),
                );
                return;
            }
            (focus.focused.clone(), focus.capture, focus.game_pane_open)
        };
        self.debug_panel.clear_target_feedback();
        let mut focus = self.focus.lock().expect("focus lock is never poisoned");
        focus.focused = Some(name.to_string());
        drop(focus);
        if let Some(old) = old.as_deref() {
            self.core.wake_slot(old);
        }
        self.core.wake_slot(name);
        self.sync_render_focus();
        self.route_gen += 1;
        self.transfer_capture(old, capture && pane_open, name);
        self.submit(
            OperatorCommand::Session(SessionCommand::Select),
            Targets::Profile(name),
        );
        self.mirror_profile_display(name);
    }

    pub(super) fn ensure_capture_attached(&mut self, name: &str) {
        let needs_attach = self
            .core
            .slot_io(name)
            .is_some_and(|slot| !slot.input.enabled() || !self.map_desk.input_connected());
        if needs_attach {
            self.capture_on(name);
            self.core.wake_slot(name);
        }
    }

    /// Persist the last focused bot for the next startup.
    fn persist_last_focus(&mut self, name: &str) {
        if self.persist_ui {
            let focus = name.to_string();
            self.ui.last_focus = Some(focus.clone());
            let _ =
                self.persist_panel_member(&["last_focus"], Some(serde_json::Value::String(focus)));
        }
    }

    /// Move capture input from the outgoing slot to the newly focused bot;
    /// with capture off, the map desk's input sender is released.
    fn transfer_capture(&mut self, old: Option<String>, capture: bool, name: &str) {
        if capture {
            if let Some(old) = old {
                if let Some(slot) = self.core.slot_io(&old) {
                    slot.input.set_enabled(false);
                }
            }
            self.capture_on(name);
        } else {
            self.map_desk.set_input_sender(None);
        }
    }

    /// The General config display-only mirror of the profile's raster/mem;
    /// the profile editor's fields stay put.
    fn mirror_profile_display(&mut self, name: &str) {
        if let Some(p) = self.core.profile(name) {
            self.ui.raster = p.raster();
            self.ui.lowmem = p.lowmem();
        }
    }
}
