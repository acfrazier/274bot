//! Wall focus, multibox, grid and rail membership.

use super::*;

impl Session {
    /// Mirror `wall.members` into `Focus.wall` so `draw_for_slot` can paint unfocused tiles.
    /// Call on every membership change.
    pub(super) fn sync_wall_focus(&mut self) {
        let members = self.core.members().to_vec();
        self.focus
            .lock()
            .expect("focus lock is never poisoned")
            .wall = members;
    }

    /// Kick every slot thread after a wall-policy change (`only render
    /// selected` toggling flips every member's draw state; a parked thread
    /// must re-read it within a frame, not at the game-tick timeout).
    pub fn wake_all_slots(&self) {
        self.core.wake_all_slots();
    }

    /// Log in every wall member: clear latches, cancel pending removal, and arm a login so
    /// title-screen slots handshake. A finished worker is reaped and recreated with its
    /// retained IO. One-shot unless auto-login is set.
    pub fn login_all(&mut self) {
        // An empty fleet logs in nobody; not an error.
        let submitted = {
            let (core, mut surface) = self.core_and_surface();
            core.submit(OperatorCommand::Login, Targets::Everyone, &mut surface)
        };
        match submitted {
            Ok(submitted) => {
                if let Some(op) = submitted.operation() {
                    self.report_failure(op);
                }
            }
            Err(frontend_core::SubmitError::NoTarget(_)) => {}
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    /// Log out every wall member: latch them (blocks auto-login until [`Session::login_all`])
    /// and arm a clean IF logout. `want_login` is cleared too, so a title-screen member does not
    /// handshake back in.
    pub fn logout_all(&mut self) {
        let (core, mut surface) = self.core_and_surface();
        // Nobody to log out is not an error.
        let _ = core.submit(OperatorCommand::Logout, Targets::Everyone, &mut surface);
    }

    /// MultiBox toggle. On seeds the wall with every running slot and opens the wall draw
    /// policy (`Focus.wall_open`). Off clears the grid and chooser and stops extra rasters
    /// without logging anyone out. Off is staged while the Profiles form's save is unsettled;
    /// the Discard / Keep editing prompt is shown and MultiBox stays on.
    /// Returns whether the toggle was applied.
    pub fn set_multibox(&mut self, on: bool) -> bool {
        let Some(submitted) = self.submit(OperatorCommand::SetMultiBox(on), Targets::Application)
        else {
            return false;
        };
        let staged = self
            .core
            .commands()
            .report(submitted.request())
            .and_then(|report| report.members().first())
            .and_then(|member| member.terminal())
            .is_some_and(|terminal| {
                matches!(
                    terminal,
                    api::identity::Settlement::Completed(
                        frontend_core::command::Completion::Skipped(
                            frontend_core::command::SkipReason::DecisionStaged
                        )
                    )
                )
            });
        if staged {
            self.request_window_focus(PanelWindow::Profiles);
            self.wall.chooser_open = true;
            return false;
        }
        self.apply_multibox(on);
        true
    }

    fn apply_multibox(&mut self, on: bool) {
        let turning_off = self.multibox && !on;
        self.multibox = on;
        if on {
            // `SetMultiBox(true)` re-seeds the fleet (cancelling rail teardown, restoring
            // retained IO) first.
            self.wall.on_multibox_on();
            // After the seed, restore `last_focus` when it is on the wall, else the first member.
            let focused = self.focused_name();
            let need = match focused.as_deref() {
                None => true,
                Some(f) => !self.core.fleet().contains(f),
            };
            if need {
                // Live boots never restore the operator's disk last_focus;
                // the first wall member / later `select(&names[0])` wins.
                let last = if self.persist_ui {
                    self.load_ui_state().and_then(|state| state.last_focus)
                } else {
                    None
                };
                if let Some(name) = frontend_core::pick_focus(self.core.members(), last.as_deref())
                {
                    self.select(&name);
                }
            }
        } else {
            self.wall.on_multibox_off();
            self.cancel_edit_profile();
        }
        self.focus
            .lock()
            .expect("focus lock is never poisoned")
            .wall_open = on;
        self.sync_wall_focus();
        // The wall policy change flips every member's draw state; kick all
        // so parked threads re-read it within a frame.
        self.core.wake_all_slots();
        if turning_off {
            self.maybe_offer_background_ack();
        }
    }

    /// Grid submode of MultiBox: hides the rail in the Game pane. A no-op
    /// while MultiBox is off.
    pub fn set_grid(&mut self, on: bool) {
        if self.multibox {
            self.wall.grid = on;
        }
    }

    /// The MultiBox rail window is on screen: MultiBox is on and Grid is off.
    pub fn rail_shown(&self) -> bool {
        self.multibox && !self.wall.grid
    }

    /// Remove a member from the rail and return immediately. Connected slots
    /// get a bounded clean-logout window advanced by [`Session::pump_status`];
    /// disconnected workers are stopped asynchronously. Neither path sleeps
    /// or joins on the UI call stack.
    pub fn rail_remove(&mut self, name: &str) {
        self.rail_remove_at(name, Instant::now());
    }

    fn rail_remove_at(&mut self, name: &str, now: Instant) {
        self.scripts.stage_cancel_queued("removed");
        self.submit(OperatorCommand::CancelQueuedStart, Targets::Profile(name));
        self.apply_script_notice();
        if self.mem_relog_armed.as_deref() == Some(name) {
            self.mem_relog_armed = None;
        }
        let submitted = {
            let (core, mut surface) = self.core_and_surface();
            core.submit_at(
                OperatorCommand::Remove,
                Targets::Profile(name),
                now,
                &mut surface,
            )
        };
        let submitted = match submitted {
            Ok(submitted) => submitted,
            Err(error) => {
                self.error = Some(error.to_string());
                return;
            }
        };
        let Some(removal) = submitted.removal() else {
            return;
        };
        let (reselected, cleared) = (
            removal.reselected().map(str::to_string),
            removal.selection_cleared(),
        );
        self.cancel_startup_focus_for_removed_profile(name);
        if reselected.is_some() || cleared {
            self.cancel_startup_focus();
        }
        self.sync_wall_focus();
        if let Some(next) = reselected.as_deref() {
            self.select(next);
        } else if cleared {
            {
                self.focus
                    .lock()
                    .expect("focus lock is never poisoned")
                    .focused = None;
            }
            self.core.wake_slot(name);
            self.sync_render_focus();
            self.map_desk.set_input_sender(None);
            // Last focused slot gone and no neighbour: no remaining drawer
            // will publish, so release the flags sidecar here.
            crate::picker::drop_flags_sidecar();
        }
    }
}
