//! Surface admission, start, stop, pause/resume and session boundaries.

mod admission;
mod observe;
mod session;
mod start;
mod stop;

use super::*;

impl SlotScript {
    /// True when either a compiled script or a JS isolate is installed.
    pub(super) fn has_instance(&self) -> bool {
        self.compiled.is_some() || self.surface_active()
    }

    pub(super) fn settle_start(&mut self, outcome: StartOutcome) {
        if std::mem::take(&mut self.start_pending) {
            self.start_outcome = Some(outcome);
        }
    }

    /// Resolve the lifecycle and read the latest operator Load Start in one
    /// step, so no observe can settle it between the outcome read and the
    /// in-flight check (the slot thread observes every frame).
    pub fn poll_start(&mut self) -> StartPoll {
        self.observe_lifecycle();
        match self.start_outcome.take() {
            Some(outcome) => StartPoll::Settled(outcome),
            None if self.start_pending => StartPoll::Pending,
            None => StartPoll::NotOwed,
        }
    }

    /// Operator Pause: `want_run` stays false (survives login) until
    /// Resume. Instance kept. The host ends the script's route and carries
    /// it to Resume; a watchdog recovery walk is re-armed on Resume instead
    /// ([`ProgressWatchdog::defer_recovery`]).
    pub fn pause(&mut self) {
        self.pause_with_walk_carry(true);
    }

    /// Pause triggered by manual movement when `pause_owner` is enabled:
    /// active walks were already cancelled and must not rebaseline on Resume.
    pub fn pause_after_manual_move(&mut self) {
        self.pause_with_walk_carry(false);
    }

    fn pause_with_walk_carry(&mut self, preserve_walks: bool) {
        self.guardian_revoke(FightCancel::Paused);
        self.want_run = false;
        self.evidence_wait_run = None;
        self.native_runtime.clear_note_progress();
        self.native_runtime
            .observe_eligibility(Instant::now(), false);
        self.revoke_native_input();
        self.interrupt_compiled(Interrupt::Pause);

        self.interrupt_api(Interrupt::Pause);
        if let Some(pending) = &mut self.pending_withdraw_x {
            pending.freeze();
        }
        if let Some(pending) = &mut self.pending_bank_op {
            pending.freeze();
        }
        if self.has_instance() && matches!(self.state, RunState::Running | RunState::Starting) {
            if let Some(isolate) = &self.surface {
                if preserve_walks {
                    isolate.pause();
                } else {
                    isolate.pause_after_manual_move();
                }
            }
            {
                let _ = self.watchdog.defer_recovery();
                let _ = self.watchdog.set_frozen(true, Instant::now());
            }
            self.state = RunState::Paused;
            self.sync_runtime_state();
        }
    }

    /// Operator Resume: `want_run` back on. Assumes the client is up; the
    /// next `on_is_up(false)` re-gates if it is not. No-op when there is
    /// no instance or the slot errored.
    pub fn resume(&mut self) {
        if self.state == RunState::Error {
            return;
        }

        self.interrupt_compiled(Interrupt::Resume);

        self.interrupt_api(Interrupt::Resume);
        if self.state == RunState::Error {
            return;
        }
        self.want_run = true;
        if let Some(pending) = &mut self.pending_withdraw_x {
            pending.resume();
        }
        if let Some(pending) = &mut self.pending_bank_op {
            pending.resume();
        }
        if self.has_instance() && self.state == RunState::Paused {
            if let Some(isolate) = &self.surface {
                isolate.resume();
            }
            {
                let _ = self.watchdog.set_frozen(false, Instant::now());
            }
            self.state = if self.surface.is_some() && !self.surface_ready {
                RunState::Starting
            } else {
                RunState::Running
            };
            self.runtime_context.native_input().resume();
        }
        self.sync_runtime_state();
    }

    /// Deliver one client-loop frame to a live surface. This is independent
    /// of game ticks and remains gated by the slot-owned lifecycle.
    pub fn on_client_frame(&mut self) -> bool {
        self.begin_client_frame()
            .is_some_and(|dispatch| dispatch.wait_for_ack())
    }
    /// Queue a live surface's client frame without waiting for its isolate.
    /// The caller must release the slot lock before waiting on the returned
    /// dispatch.
    pub fn begin_client_frame(&mut self) -> Option<Arc<dyn crate::surface::ClientFrameDispatch>> {
        if !matches!(
            self.state,
            RunState::Starting | RunState::Running | RunState::Paused
        ) {
            return None;
        }
        self.surface
            .as_deref_mut()
            .and_then(|surface| surface.begin_client_frame())
    }
    /// Whether the current surface has requested projection locs.
    pub fn loc_projection_wanted(&self) -> bool {
        matches!(
            self.state,
            RunState::Starting | RunState::Running | RunState::Paused
        ) && self
            .surface
            .as_deref()
            .is_some_and(|surface| surface.loc_projection_wanted())
    }

    /// Recompute the gate from client presence. With an instance, the slot
    /// is Running only when `up && want_run`; every other combination is
    /// Paused. Without an instance the state is untouched (Idle, or Error
    /// after a panic — `is_up` must not resurrect or wipe an error).
    pub fn on_is_up(&mut self, up: bool) {
        if !up {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            self.runtime_context.native_input().sync_live(false);

            self.discard_mouse_interacts();
            if self.pending_withdraw_x.is_some() {
                self.complete_withdraw_x(false);
            }
            if self.pending_bank_op.is_some() {
                self.complete_bank_op(false);
            }
            self.work_epoch = self.work_epoch.wrapping_add(1);
        }
        if !self.has_instance() {
            return;
        }
        if matches!(self.state, RunState::Starting | RunState::Stopping) {
            return;
        }
        self.state = if up && self.want_run {
            RunState::Running
        } else {
            RunState::Paused
        };
        self.sync_runtime_state();
    }

    /// Re-gate a started script and invalidate deferred actions and snapshot
    /// deltas at a deliberate connection boundary (operator logout, Stop, or
    /// removal): a Load script's in-flight machine rows and task runtimes end.
    /// Operator run intent is retained.
    pub fn reset_session_work(&mut self) {
        self.session_boundary(false);
    }

    /// The connection dropped unexpectedly: like `reset_session_work`, but a
    /// Load script's work is held whole for the next session. Returns whether
    /// the host should re-arm the script walk on the new session.
    pub fn reconnect_session_work(&mut self) -> bool {
        self.session_boundary(true)
    }
}
