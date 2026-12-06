//! Watchdog feeding, recovery anchors, surface restart and paint accessors.

use super::*;

/// The isolate's frozen and running state, as one watchdog feed reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsolateRun {
    pub frozen: bool,
    pub running: bool,
}

impl SlotScript {
    pub fn request_recovery_anchor(&self) {
        if let Some(isolate) = &self.surface {
            isolate.request_recovery_anchor();
        }
    }

    pub fn surface_start(&self) -> Option<&SurfaceStart> {
        self.surface_start.as_ref()
    }

    /// The API family captured by the active surface card.
    pub fn surface_family(&self) -> Option<SurfaceFamily> {
        self.surface.as_ref()?;
        self.surface_start.as_ref()?.card.family()
    }

    pub fn watchdog(&self) -> &ProgressWatchdog {
        &self.watchdog
    }

    /// Record the run's current base levels (game-ready observations only).
    pub fn note_levels(&mut self, levels: impl Iterator<Item = i32>) {
        self.watchdog.note_levels(levels);
    }

    /// The armed run's runtime, gameplay idle time and levels gained.
    pub fn progress(&self, now: Instant) -> Option<crate::watchdog::ScriptProgress> {
        self.watchdog.progress(now)
    }

    /// Record a fresh player-info tick observed from game packet input.
    pub fn note_game_packet_tick(&mut self, now: Instant) {
        self.watchdog.stamp_game_packet_tick(now);
    }

    /// Apply the shared drain receipt to the packet-freshness watchdog.
    pub fn note_tick_health(
        &mut self,
        receipt: &api::tick_health::TickHealthReceipt,
        now: Instant,
    ) {
        self.watchdog.observe_tick_health(receipt, now);
    }

    fn duel_fight_pen_anchor_unreachable(player: WatchdogTile, anchor: WatchdogTile) -> bool {
        let pen_index = |tile: WatchdogTile| crate::duel_arena::pen_at(tile.x, tile.z, tile.level);
        let Some(player_pen) = pen_index(player) else {
            return false;
        };
        Some(player_pen) != pen_index(anchor)
    }

    fn hold_fight_pen_recovery_if_needed(
        &mut self,
        player: Option<WatchdogTile>,
        anchor: Option<WatchdogTile>,
    ) -> Option<WatchdogAction> {
        let (Some(player), Some(anchor)) = (player, anchor) else {
            return None;
        };
        if !self.surface_active() || !Self::duel_fight_pen_anchor_unreachable(player, anchor) {
            return None;
        }
        let action = self.watchdog.hold_in_fight_pen(anchor);
        if action != WatchdogAction::HoldInFightPen {
            return None;
        }
        self.pending_logs.push(
            "watchdog: holding recovery in a Duel Arena fight pen; the recovery anchor is outside the pen"
                .into(),
        );
        Some(action)
    }

    /// Apply isolate lifecycle facts and host tile/XP, then decide.
    pub fn feed_watchdog(
        &mut self,
        now: Instant,
        here: Option<(i32, i32, i32)>,
        xp: &[i32],
        IsolateRun { frozen, running }: IsolateRun,
        lifecycle: &[crate::interact::InteractReq],
    ) -> WatchdogAction {
        if !self.surface_active() && self.compiled.is_none() {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            return WatchdogAction::None;
        }
        let frozen = frozen || self.compiled_blocked();
        let freeze_action = self.watchdog.set_frozen(frozen, now);
        let live = running && !frozen;
        self.clear_idle_waits(live, here);
        if matches!(freeze_action, WatchdogAction::AbortWalk) {
            return freeze_action;
        }
        if self.surface_active() {
            self.resume_fight_pen_if_clear(now, here);
        }
        let previous_gameplay = self.watchdog.gameplay_stamp();
        self.stamp_native_progress(now);
        if let Some(reply) = self.apply_lifecycle(now, lifecycle) {
            return self.anchor_action(now, here, reply);
        }
        if let Some((x, z, level)) = here {
            let arrived = self.watchdog.on_tile(now, WatchdogTile { x, z, level });
            if arrived != WatchdogAction::None {
                return arrived;
            }
        }
        self.watchdog.on_xp(now, xp);
        if self.watchdog.gameplay_stamp() != previous_gameplay {
            self.report_gameplay_progress(now);
        }
        let waiting = self.wait_pending(live, here);
        let action = self.watchdog.observe_with_pair_wait(
            now,
            crate::watchdog::PairObservation {
                running: running && self.want_run,
                waiting,
            },
        );
        if action == WatchdogAction::RequestAnchor {
            if let Some(action) = self.request_anchor(now, here) {
                return action;
            }
        }
        self.log_watchdog_warning(action);
        action
    }

    /// Queue the log line that a warning decision carries, if it has one.
    fn log_watchdog_warning(&mut self, action: WatchdogAction) {
        match action {
            WatchdogAction::WarnHungLoop => self
                .pending_logs
                .push("watchdog: hung loop (10s, no scheduler progress)".into()),
            WatchdogAction::WarnNoGamePackets => self
                .pending_logs
                .push("watchdog: no game packets for 10 s".into()),
            _ => {}
        }
    }

    /// Whether the compiled run has reported a blocked status with a failure.
    pub(super) fn compiled_blocked(&self) -> bool {
        let Some(run) = self.compiled.as_ref() else {
            return false;
        };
        let Some(status) = run.output.status.as_ref() else {
            return false;
        };
        status.phase == crate::native::NativePhase::Blocked && status.failure.is_some()
    }

    /// Forget an evidence wait while the run cannot be waiting on evidence.
    fn clear_idle_waits(&mut self, live: bool, here: Option<(i32, i32, i32)>) {
        if !live
            || self.state != RunState::Running
            || !self.want_run
            || here.is_none()
            || self.guardian_held
            || self.seat_host_held
            || self.seat_session_held
            || !self.dispatch_open()
        {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
        }
    }

    /// Resume a held fight pen once the recovery anchor is reachable again.
    fn resume_fight_pen_if_clear(&mut self, now: Instant, here: Option<(i32, i32, i32)>) {
        if let (Some(anchor), Some((x, z, level))) = (self.watchdog.held_fight_pen_anchor(), here) {
            let player = WatchdogTile { x, z, level };
            if !Self::duel_fight_pen_anchor_unreachable(player, anchor) {
                self.watchdog.resume_after_fight_pen(now);
            }
        }
    }

    /// Stamp note progress from the native run, or drop it when none is pending.
    fn stamp_native_progress(&mut self, now: Instant) {
        if self
            .native_run()
            .is_some_and(|run| self.native_runtime.take_note_progress(run))
        {
            self.watchdog.stamp_note_progress(now);
        } else {
            self.native_runtime.clear_note_progress();
        }
    }

    /// Apply this tick's lifecycle requests; returns the recovery-anchor reply
    /// when one arrived (`Some(None)` when the reply is "no anchor").
    fn apply_lifecycle(
        &mut self,
        now: Instant,
        lifecycle: &[crate::interact::InteractReq],
    ) -> Option<Option<WatchdogTile>> {
        use crate::interact::InteractReq;
        let mut anchor_reply = None;
        for op in lifecycle {
            match op {
                InteractReq::NoteProgress => self.watchdog.stamp_note_progress(now),
                InteractReq::LoopSettled => self.watchdog.stamp_scheduler(now),
                InteractReq::WaitEnqueued => self.watchdog.on_wait_enqueued(now),
                InteractReq::WaitSettled => self.watchdog.on_wait_settled(now),
                InteractReq::RecoveryAnchor { x, z, level } => {
                    anchor_reply = Some(Some(WatchdogTile {
                        x: *x,
                        z: *z,
                        level: *level,
                    }));
                }
                InteractReq::RecoveryAnchorNone => anchor_reply = Some(None),
                _ => {}
            }
        }
        anchor_reply
    }

    /// The watchdog's decision for a recovery anchor, holding a fight-pen recovery
    /// whose anchor lies outside the pen.
    fn anchor_action(
        &mut self,
        now: Instant,
        here: Option<(i32, i32, i32)>,
        reply: Option<WatchdogTile>,
    ) -> WatchdogAction {
        let player = here.map(|(x, z, level)| WatchdogTile { x, z, level });
        if let Some(action) = self.hold_fight_pen_recovery_if_needed(player, reply) {
            return action;
        }
        self.watchdog.on_anchor(now, player, reply)
    }

    /// Report gameplay progress to the quest pairs bound to this run's evidence.
    fn report_gameplay_progress(&self, now: Instant) {
        if let (Some(pairs), Some(evidence)) = (&self.quest_pairs, self.pair_evidence) {
            pairs.gameplay_progress(evidence.run, evidence, now);
        }
    }

    /// Whether the quest pair or the live evidence wait holds the watchdog. A
    /// stale evidence wait is dropped here.
    fn wait_pending(&mut self, live: bool, here: Option<(i32, i32, i32)>) -> bool {
        let current_run = self.native_run();
        let pair_wait = self
            .quest_pairs
            .as_ref()
            .zip(current_run)
            .is_some_and(|(pairs, run)| pairs.waiting(run));
        let evidence_wait = current_run.is_some_and(|run| self.evidence_wait_run == Some(run))
            && live
            && !self.watchdog.frozen()
            && self.dispatch_open()
            && here.is_some()
            && !self.guardian_held
            && !self.seat_host_held
            && !self.seat_session_held
            && !self.foreground_action_active()
            && !self.has_native_actions();
        if !evidence_wait {
            self.evidence_wait_run = None;
        }
        pair_wait || evidence_wait
    }

    /// Answer a `RequestAnchor` decision from the compiled run's recovery anchor
    /// or, without a compiled run, from the `api.gather` anchor. `None` leaves
    /// the decision unchanged.
    fn request_anchor(
        &mut self,
        now: Instant,
        here: Option<(i32, i32, i32)>,
    ) -> Option<WatchdogAction> {
        if let Some(run) = &self.compiled {
            let anchor = match catch_unwind(AssertUnwindSafe(|| run.script.recovery_anchor())) {
                Ok(anchor) => anchor.map(|tile| WatchdogTile {
                    x: tile.x,
                    z: tile.z,
                    level: tile.level,
                }),
                Err(payload) => {
                    self.fail_compiled(ScriptFailure {
                        code: "recovery-anchor-panic".into(),
                        message: panic_message(&payload).into(),
                    });
                    return Some(WatchdogAction::None);
                }
            };
            let player = here.map(|(x, z, level)| WatchdogTile { x, z, level });
            return Some(self.watchdog.on_anchor(now, player, anchor));
        }
        // `api.gather` has a separate recovery-anchor path; keep its
        // Duel Arena fight-pen check consistent with lifecycle anchors.
        let anchor = self.api_recovery_anchor()?;
        Some(self.anchor_action(now, here, anchor))
    }

    /// Recreate the active execution kind from its effective identity.
    pub fn restart_from_identity(&mut self, now: Instant) -> Result<(), String> {
        if !self.want_run || self.state == RunState::Paused {
            return Err("watchdog restart cancelled: operator is not running".into());
        }
        if self.watchdog.frozen() {
            return Err("watchdog restart cancelled: frozen".into());
        }
        if self.compiled_blocked() {
            return Err("watchdog restart cancelled: blocked".into());
        }
        if self.compiled.is_some() {
            return self.restart_compiled(now);
        }

        {
            if self.state == RunState::Stopping {
                // A respawn is already queued behind this reap.
                return match self.after_stop {
                    AfterStop::Restart | AfterStop::Start => Ok(()),
                    AfterStop::Idle | AfterStop::Fail(_) | AfterStop::CutLimit(_) => {
                        Err("watchdog restart cancelled: stopping".into())
                    }
                };
            }
            self.apply_surface_restart(now)
        }
    }

    /// Common retained-identity recreate used by the stall watchdog and by a
    /// confirmed JavaScript cut. Policy checks belong to the callers: a
    /// Pause-deadline cut deliberately recreates while operator-paused.
    pub(super) fn apply_surface_restart(&mut self, now: Instant) -> Result<(), String> {
        let Some(identity) = self.surface_start.clone() else {
            return Err("watchdog restart: no retained identity".into());
        };
        if identity.card.extension_dock().is_some() {
            return Err("an extension card cannot reuse its dock on restart".into());
        }
        let next = self
            .next_surface_start_identity()
            .map_err(|error| error.to_string())?;
        self.record_surface_admission(next);
        self.revoke_native_input();
        // Frozen StallGuard: the restarted script finds `pendingRecovery`
        // (`StallGuard.ts:34–39`).
        self.recovery_hints.note_restart();
        if self.begin_surface_stop(AfterStop::Restart) {
            // Stamp the recovery and its cooldown at the decision, as the
            // synchronous restart did; the respawn follows the reap.
            self.watchdog.on_restart_applied(now);
            return Ok(());
        }
        self.spawn_surface(identity, true)
            .map_err(|error| error.to_string())?;
        self.watchdog.on_restart_applied(now);
        Ok(())
    }

    pub fn notify_walk_failed(&mut self, now: Instant) -> WatchdogAction {
        self.watchdog.on_walk_failed(now)
    }

    pub fn notify_hold_during_walk(&mut self) -> WatchdogAction {
        self.watchdog.on_hold_during_walk()
    }

    pub fn abort_owned_recovery(&mut self) -> WatchdogAction {
        self.watchdog.abort_owned_recovery()
    }

    /// Latest shared output frame, from the single active execution kind.
    pub fn paint(&self) -> Option<Arc<crate::paint::ScriptPaint>> {
        if let Some(run) = &self.compiled {
            return run.output.paint.clone();
        }
        self.surface.as_ref().and_then(|surface| surface.paint())
    }

    /// Forward a one-shot paint-button id to the Load isolate. No-op for a
    /// compiled script or a slot with no isolate.
    pub fn paint_click(&self, id: &str) {
        if let Some(isolate) = &self.surface {
            isolate.paint_click(id);
        }
    }

    /// Forward a persistent strip/rail/tabs selection to the Load isolate.
    /// No-op for a compiled script or a slot with no isolate.
    pub fn paint_select(&self, key: &str, name: &str) {
        if let Some(isolate) = &self.surface {
            isolate.paint_select(key, name);
        }
    }

    /// The bot instance's random-ignore list (a Load isolate's
    /// `inst.ignoredRandoms?.()`, default `[]`; empty for a compiled
    /// script — there is no instance). Cached on the isolate thread
    /// after each tick; no probe round-trip.
    pub fn ignored_randoms(&self) -> Vec<String> {
        if self.state != RunState::Running || !self.want_run {
            return Vec::new();
        }
        match &self.surface {
            Some(isolate) => isolate.ignored_randoms(),
            None => Vec::new(),
        }
    }

    /// Evaluate a test or status expression in the active surface.
    pub fn probe(&self, expr: &str) -> Result<serde_json::Value, SurfaceError> {
        match &self.surface {
            Some(isolate) => isolate.probe(expr),
            None => Err(SurfaceError::Probe("no load isolate".to_string())),
        }
    }
    /// Whether this slot's isolate owns an interruptible execution.
    #[doc(hidden)]
    pub fn surface_execution_active(&self) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|surface| surface.execution_active())
    }

    /// Monotonic identity and activity of this slot's latest interruptible
    /// isolate execution.
    #[doc(hidden)]
    pub fn surface_execution_sequence(&self) -> (u64, bool) {
        self.surface
            .as_ref()
            .map_or((0, false), |surface| surface.execution_sequence())
    }
}
