//! Snapshot-change and game-tick entry points, compiled frame polling and seat answers.

use super::*;
use crate::surface::{InputDelivery, LentOutcome, SurfaceWake};

impl SlotScript {
    /// Poll evidence-ready machines at the latest observed tick. This does
    /// not dispatch a JS game tick, advance real-tick waits or renew the native
    /// event budget. Held runs remain frozen.
    pub fn on_snapshot_change(&mut self, ctx: &mut ScriptCtx<'_>) {
        let _ = self.on_snapshot_change_with_input(ctx, None);
    }

    /// A borrowed evidence wake uses the same gate and seat tail as a posted
    /// wake; it does not dispatch a game tick.
    pub fn on_snapshot_change_lent(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
    ) -> LentOutcome {
        self.on_snapshot_change_with_input(ctx, Some((input, &native)))
    }

    fn on_snapshot_change_with_input(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        lent: Option<(
            &crate::native::snapshot_source::SnapshotInput<'_>,
            &crate::native::snapshot_source::NativeFactsInput<'_>,
        )>,
    ) -> LentOutcome {
        self.observe_lifecycle();
        if self.state != RunState::Running || !self.want_run || ctx.compiled.hold {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            return LentOutcome::Refused;
        }
        if self.surface.is_some() {
            if let Some(failure) = trapped_failure(ctx) {
                self.stop_blocked(failure, ctx.tick);
                return LentOutcome::Refused;
            }
            let outcome = if let Some((input, native)) = lent {
                self.dispatch_lent(SurfaceWake::Evidence, ctx, input, native)
            } else if self.surface_input_delivery() == InputDelivery::Posted {
                let identity = self.runtime_context.native_input().lock().identity();
                self.surface
                    .as_ref()
                    .expect("surface checked above")
                    .on_snapshot_change_at(ctx.tick, identity);
                LentOutcome::Accepted
            } else {
                LentOutcome::Refused
            };
            if !matches!(outcome, LentOutcome::Accepted) {
                return outcome;
            }
            self.tick_surface_native_seats(ctx);
            return outcome;
        }
        self.poll_compiled_frame(ctx);
        LentOutcome::Refused
    }

    fn tick_surface_native_seats(&mut self, ctx: &mut ScriptCtx<'_>) {
        self.tick_api(ctx);
        self.tick_bank_scoped(ctx, bank_seat::BankPoll::All);
        self.tick_shop(ctx);
        self.tick_acquire(ctx);
        self.capture_native_seat_rows();
        self.settle_api_seat_terminals();
    }

    /// The `SeatAnswer` producer: an owed answer page on a seat that is not
    /// held, for a slot whose surface can receive it. A held seat refuses a
    /// prompt and a decision, and the bank loop turns a refused prompt into a
    /// failed row, so nothing runs while held. A slot without a surface
    /// (a compiled run) has nobody to dispatch to.
    pub fn seat_answer_owed(&self) -> bool {
        self.surface.is_some()
            && self
                .seat
                .as_ref()
                .is_some_and(|seat| !seat.held() && seat.answer_page_owed())
    }

    /// New bank requests and callback answers can arrive between game ticks.
    pub fn bank_input_pending(&self) -> bool {
        let Some(seat) = &self.seat else {
            return false;
        };
        !seat.held()
            && (seat.has_untaken_answers()
                || self.bank.as_ref().is_some_and(|bank| bank.has_new_rows()))
    }

    /// Poll just the new requests and owners of untaken answers. Returns
    /// whether observe owes a seat page, without dispatching a game tick.
    pub fn on_seat_answer(&mut self, ctx: &mut ScriptCtx<'_>) -> bool {
        self.on_incoming_seats(ctx, &[])
    }

    pub fn on_incoming_seats(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        incoming: &[Option<RequestId>],
    ) -> bool {
        self.observe_lifecycle();
        if !self.dispatch_open()
            || ctx.compiled.hold
            || self.surface.is_none()
            || self.seat.as_ref().is_none_or(|seat| seat.held())
            || trapped_failure(ctx).is_some()
        {
            return false;
        }
        if incoming.iter().any(Option::is_some) || self.bank_input_pending() {
            self.tick_incoming_owners(ctx, incoming);
        }
        debug_assert!(
            !self
                .seat
                .as_ref()
                .is_some_and(|seat| seat.has_untaken_answers()),
            "a seat answer has an owner runtime that on_seat_answer polls"
        );
        self.seat_answer_owed()
    }

    fn tick_incoming_owners(&mut self, ctx: &mut ScriptCtx<'_>, incoming: &[Option<RequestId>]) {
        let seat = self.seat.as_ref().expect("open seat");
        let mut api = false;
        let mut shop = false;
        let mut acquire = false;
        for id in incoming.iter().flatten().copied() {
            let Some(entry) = seat.live().iter().find(|entry| entry.id == id) else {
                continue;
            };
            api |= self
                .api
                .as_ref()
                .is_some_and(|api| api.phase_for(id).is_some());
            shop |= entry.kind == crate::native::request::NativeKind::Shop;
            acquire |= self.acquire.as_ref().and_then(|run| run.active_owner()) == Some(id);
        }
        if api && self.may_begin_incoming(ctx) {
            self.tick_api(ctx);
        }
        if self.bank_input_pending() {
            self.tick_bank_scoped(ctx, bank_seat::BankPoll::Incoming);
        }
        if shop && self.may_begin_incoming(ctx) {
            self.tick_shop(ctx);
        }
        if acquire && self.may_begin_incoming(ctx) {
            self.tick_acquire(ctx);
        }
        self.capture_native_seat_rows();
        self.settle_api_seat_terminals();
    }

    fn may_begin_incoming(&mut self, ctx: &ScriptCtx<'_>) -> bool {
        let Some(revision) = self
            .surface_start
            .as_ref()
            .and_then(|start| start.game_data.as_deref())
            .and_then(|data| compiled::selected_revision(data).ok())
        else {
            return false;
        };
        let run = self.seat.as_ref().expect("open seat").run();
        let mut retained = self
            .retained
            .get_or_insert_with(|| Arc::new(std::sync::Mutex::new(RetainedMemory::default())))
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        compiled::frame_context(ctx, run, revision, &mut retained, &mut self.native_runtime)
            .may_begin_this_tick()
    }

    /// Dispatch the page that observe posted for a seat answer to the rows it
    /// changed. `release_floor` is [`Self::seat_terminal_dispatched`] as of
    /// the capture. Returns whether the surface accepted the dispatch.
    pub fn on_seat_page_at(&self, snap_tick: u64, release_floor: u64) -> bool {
        let identity = self.runtime_context.native_input().lock().identity();
        self.surface
            .as_ref()
            .is_some_and(|surface| surface.on_seat_page_at(snap_tick, identity, release_floor))
    }

    /// The seat answer was polled earlier in this pass. Prepare its current
    /// page now, then dispatch it before releasing the borrowed host facts.
    pub fn on_seat_page_lent(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        release_floor: u64,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
    ) -> LentOutcome {
        if !self.dispatch_open()
            || ctx.compiled.hold
            || self.seat.as_ref().is_none_or(|seat| seat.held())
        {
            return LentOutcome::Refused;
        }
        self.dispatch_lent(SurfaceWake::SeatPage { release_floor }, ctx, input, &native)
    }

    /// The seat's answer-page change counter, for the capture before a post.
    pub fn seat_answer_seq(&self) -> u64 {
        self.seat.as_ref().map_or(0, |seat| seat.answer_seq())
    }

    /// The seat's newest result sequence, for the capture before a post.
    pub fn seat_result_seq(&self) -> u64 {
        self.seat.as_ref().map_or(0, |seat| seat.result_seq())
    }

    /// The release floor of the next seat page dispatch.
    pub fn seat_terminal_dispatched(&self) -> u64 {
        self.seat
            .as_ref()
            .map_or(0, |seat| seat.terminal_dispatched())
    }

    /// Record an accepted `SeatPage` dispatch: it carried every change up to
    /// `carried` and every result up to `carried_terminal`.
    pub fn mark_seat_answer_dispatched(&mut self, carried: u64, carried_terminal: u64) {
        if let Some(seat) = &mut self.seat {
            seat.mark_answer_dispatched(carried, carried_terminal);
        }
    }

    /// Count one attempted `SeatPage` dispatch for the receipt line and
    /// return the counts so far.
    pub fn note_seat_page(
        &mut self,
        outcome: crate::native::seat::SeatPageOutcome,
    ) -> crate::native::seat::SeatPageCounts {
        self.seat.as_mut().map_or_else(Default::default, |seat| {
            seat.note_seat_page(outcome);
            seat.seat_page_counts()
        })
    }

    /// Call only on observed server tick. Dispatch the compiled `on_game_tick`
    /// only while Running && want_run; a panic goes Error and drops the run.
    /// The slot's own interact queue is installed as the tick's enqueue sink.
    pub fn on_game_tick(&mut self, ctx: &mut ScriptCtx<'_>) {
        let held = ctx.compiled.hold;
        let _ = self.on_game_tick_with_input(ctx, held, None, None);
    }

    /// Build the posted page after native seats settle, before waking the isolate.
    pub fn on_game_tick_posted(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        mut post: impl FnMut(&mut Self),
    ) {
        let _ = self.on_game_tick_with_input(ctx, ctx.compiled.hold, None, Some(&mut post));
    }

    /// Deliver one borrowed tick inside the host input builder, with the same
    /// gate and seat tail as a posted tick.
    pub fn on_game_tick_lent(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        held: bool,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
    ) -> LentOutcome {
        let held = held || ctx.compiled.hold;
        self.on_game_tick_with_input(ctx, held, Some((input, &native)), None)
    }

    fn on_game_tick_with_input(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        held: bool,
        lent: Option<(
            &crate::native::snapshot_source::SnapshotInput<'_>,
            &crate::native::snapshot_source::NativeFactsInput<'_>,
        )>,
        post: Option<&mut dyn FnMut(&mut Self)>,
    ) -> LentOutcome {
        self.observe_lifecycle();
        self.native_runtime.observe_run_policy_tick(ctx.tick);
        if self.state != RunState::Running || !self.want_run {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            return LentOutcome::Refused;
        }
        if self.surface.is_some() {
            return self.tick_surface(ctx, held, lent, post);
        }
        if self.compiled.is_none() {
            return LentOutcome::Refused;
        }
        self.ticks += 1;
        self.poll_compiled_frame(ctx);
        LentOutcome::Refused
    }

    /// A lent surface must accept its tick before the native seats can run.
    /// A posted surface instead receives the outcomes from this tick.
    fn tick_surface(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        held: bool,
        lent: Option<(
            &crate::native::snapshot_source::SnapshotInput<'_>,
            &crate::native::snapshot_source::NativeFactsInput<'_>,
        )>,
        post: Option<&mut dyn FnMut(&mut Self)>,
    ) -> LentOutcome {
        if let Some(failure) = trapped_failure(ctx) {
            self.stop_blocked(failure, ctx.tick);
            return LentOutcome::Refused;
        }
        if let Some((input, native)) = lent {
            let outcome = self.dispatch_lent(SurfaceWake::Tick { held }, ctx, input, native);
            if !matches!(outcome, LentOutcome::Accepted) {
                return outcome;
            }
        } else if self.surface_input_delivery() != InputDelivery::Posted {
            return LentOutcome::Refused;
        }
        if !held {
            self.tick_surface_native_seats(ctx);
        }
        if lent.is_none() {
            if let Some(post) = post {
                post(self);
            }
            self.surface
                .as_ref()
                .expect("surface checked above")
                .on_game_tick_at(
                    ctx.tick,
                    self.runtime_context.native_input().lock().identity(),
                );
        }
        if held {
            self.seat_held_tick();
        }
        LentOutcome::Accepted
    }

    /// Both real ticks and evidence wakes use the same compiled frame path.
    /// `Runtime::frame_context` observes the tick idempotently, so a wake can
    /// consume evidence but cannot replenish an already-spent event budget.
    fn poll_compiled_frame(&mut self, ctx: &mut ScriptCtx<'_>) {
        self.evidence_wait_run = None;
        let dispatch_open = self.dispatch_open();
        if self.compiled.is_none() {
            self.native_runtime.clear_note_progress();
            return;
        }
        if !dispatch_open
            || self.watchdog.frozen()
            || ctx.compiled.hold
            || self.guardian_held
            || self.seat_host_held
            || self.seat_session_held
        {
            self.native_runtime.clear_note_progress();
        }

        {
            ctx.compiled.interacts = Some(std::mem::take(&mut self.compiled_interacts));
        }
        let result = self.run_compiled_tick(ctx);
        self.update_manual_route_run_from_fact_writer();
        if result.is_ok() {
            self.watchdog.stamp_scheduler(Instant::now());
        }
        self.settle_compiled_interacts(ctx);
        self.capture_native_seat_rows();

        self.capture_compiled_seat_interacts();
        let ready = Self::ready_observation(ctx);
        if !ready {
            self.native_runtime.clear_note_progress();
        }
        if self.compiled_wait_is_safe(ctx, &result, ready) && !self.arm_evidence_wait() {
            return;
        }
        self.apply_compiled_flow(ctx, result);
    }

    /// One tick of the compiled card, or the trapped-square failure that
    /// replaces it. The card's interact queue is parked in the ctx first.
    fn run_compiled_tick(&mut self, ctx: &mut ScriptCtx<'_>) -> Result<ScriptFlow, ScriptFailure> {
        match trapped_failure(ctx) {
            Some(failure) => Ok(ScriptFlow::Blocked(failure)),
            None => {
                let run = self.compiled.as_mut().expect("compiled run retained");
                let mut retained = self
                    .retained
                    .as_ref()
                    .expect("compiled retention")
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                self.pair_evidence = Some(api::quest_progress::EvidenceStamp {
                    run: run.run,
                    tick: ctx.tick,
                    sequence: ctx.tick,
                });
                let service_authority = match ctx.compiled.service_gate {
                    Some(gate) => self.seat_fence.current().map(|execution| {
                        crate::native::ServiceAuthority::new(execution, &self.seat_fence, gate)
                    }),
                    None => None,
                };
                let (result, interacts) = run.tick(
                    ctx,
                    &mut retained,
                    &mut self.native_runtime,
                    self.quest_pairs.as_deref(),
                    self.local_state.as_deref(),
                    compiled::SeatTickPorts {
                        authority: service_authority,
                        prompt: self
                            .seat
                            .as_mut()
                            .map(|seat| seat.as_mut() as &mut dyn crate::native::SeatPromptPort),
                    },
                );

                {
                    ctx.compiled.interacts = interacts;
                }
                run.finish_tick();
                result
            }
        }
    }

    /// Hand the card's interact queue back to the slot and resize its outcome
    /// sequences to match.
    fn settle_compiled_interacts(&mut self, ctx: &mut ScriptCtx<'_>) {
        self.compiled_interacts = ctx.compiled.interacts.take().unwrap_or_default();
        self.compiled_interact_outcome_seqs.resize(
            self.compiled_interacts.len(),
            self.native_runtime.observed_walk_outcome.seq(),
        );
    }

    /// Whether this compiled frame may arm an evidence wait: a clean continue on a
    /// ready scene, with nothing holding the seat.
    fn compiled_wait_is_safe(
        &self,
        ctx: &ScriptCtx<'_>,
        result: &Result<ScriptFlow, ScriptFailure>,
        ready: bool,
    ) -> bool {
        matches!(result, Ok(ScriptFlow::Continue))
            && ready
            && !ctx.compiled.hold
            && !self.watchdog.frozen()
            && self.dispatch_open()
            && !self.guardian_held
            && !self.seat_host_held
            && !self.seat_session_held
            && !self.foreground_action_active()
            && !self.has_native_actions()
    }

    /// Arm the evidence wait the compiled run asks for. `false` when asking
    /// panicked, after the run was failed.
    fn arm_evidence_wait(&mut self) -> bool {
        let (run_key, waits) = {
            let run = self.compiled.as_ref().expect("compiled run retained");
            (
                run.run,
                catch_unwind(AssertUnwindSafe(|| run.script.waits_for_evidence())),
            )
        };
        match waits {
            Ok(true) => {
                self.evidence_wait_run = Some(run_key);
                true
            }
            Ok(false) => true,
            Err(payload) => {
                self.fail_compiled(ScriptFailure {
                    code: "evidence-wait-panic".into(),
                    message: panic_message(&payload).into(),
                });
                false
            }
        }
    }

    /// Apply one compiled frame's flow: stop on a blocked status or a failure,
    /// or finish the run when it completed.
    fn apply_compiled_flow(
        &mut self,
        ctx: &ScriptCtx<'_>,
        result: Result<ScriptFlow, ScriptFailure>,
    ) {
        match result {
            Ok(ScriptFlow::Continue | ScriptFlow::Complete) if self.compiled_blocked() => {
                let failure = self
                    .compiled
                    .as_ref()
                    .and_then(|run| run.output.status.as_ref())
                    .and_then(|status| status.failure.clone())
                    .expect("terminal blocked status");
                self.stop_blocked(failure, ctx.tick);
            }
            Ok(ScriptFlow::Continue) => {}
            Ok(ScriptFlow::Blocked(failure)) => self.stop_blocked(failure, ctx.tick),
            Ok(ScriptFlow::Complete) => self.complete_compiled(ctx.tick),
            Err(failure) => self.fail_compiled(failure),
        }
    }

    /// Finish a compiled run that completed: hand back its owner, drop its
    /// interacts and tear it down.
    fn complete_compiled(&mut self, tick: u64) {
        if let Some(id) = self.seat_compiled_owner.take() {
            if let Some(seat) = &mut self.seat {
                let _ = seat.complete(id, false);
            }
        }
        self.revoke_native_input();
        self.compiled_interacts.clear();
        self.compiled_interact_outcome_seqs.clear();
        self.terminal_native_status = self
            .compiled
            .as_ref()
            .and_then(|run| run.output.status.as_ref().map(Arc::clone));
        self.teardown_compiled(StopReason::Completed);
        self.watchdog.cancel_clear();
        self.state = RunState::Idle;
        self.want_run = false;
        self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
            runtime_generation: self.runtime_generation,
            state: ScriptTerminalState::Completed,
            tick,
            reason: "completed".into(),
        });
        self.surface_subject_generation = None;
    }

    /// Whether this tick observed the in-game scene with live hitpoints and a known tile.
    fn ready_observation(ctx: &ScriptCtx<'_>) -> bool {
        ctx.here.is_some()
            && ctx.snapshot.is_some_and(|snapshot| {
                snapshot.ingame()
                    && snapshot.scene_state() == 2
                    && !crate::native::death::hitpoints_zero(Some(snapshot.stats()))
            })
    }

    pub(super) fn publish_terminal_native_failure(
        &mut self,
        failure: ScriptFailure,
    ) -> Option<Arc<crate::native::ScriptStatus>> {
        use crate::native::NativeOutput;
        let run = self.compiled.as_mut()?;
        let status = crate::native::ScriptStatus {
            run: run.run,
            card: run.config.card(),
            phase: crate::native::NativePhase::Blocked,
            active_settings: run.config.revision(),
            pending_settings: run.pending.as_ref().map(|next| next.revision()),
            fields: run
                .output
                .status
                .as_ref()
                .map_or_else(|| Arc::from([]), |status| Arc::clone(&status.fields)),
            survival: run
                .output
                .status
                .as_ref()
                .map_or_else(crate::survival::SurvivalReport::default, |status| {
                    status.survival
                }),
            failure: Some(failure),
        };
        run.output.status(status);
        run.output.status.clone()
    }

    /// Use the operator Stop cleanup, retaining only the terminal diagnostic.
    /// A Blocked flow is terminal even when the card omitted its status;
    /// a published Blocked phase is terminal only when it carries a failure.
    pub(super) fn stop_blocked(&mut self, failure: ScriptFailure, tick: u64) {
        if self.compiled.is_none() {
            let generation = self.runtime_generation;
            let reason = format!("{}: {}", failure.code, failure.message);
            self.stop_with_reason(StopReason::Error, "blocked");
            self.pending_logs.push(reason.clone());
            self.last_error = Some(reason.clone());
            self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
                runtime_generation: generation,
                state: ScriptTerminalState::Failed,
                tick,
                reason,
            });
            return;
        }

        let status = self
            .publish_terminal_native_failure(failure)
            .expect("blocked compiled run");
        let generation = self.runtime_generation;
        self.stop();
        self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
            runtime_generation: generation,
            state: ScriptTerminalState::Failed,
            tick,
            reason: status
                .failure
                .as_ref()
                .expect("blocked failure")
                .message
                .to_string(),
        });
        self.terminal_native_status = Some(status);
    }
}
