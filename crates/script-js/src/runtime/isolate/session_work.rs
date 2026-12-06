use super::*;

pub(super) fn discarded_walk_id(req: &script::interact::InteractReq) -> Option<u64> {
    match req {
        script::interact::InteractReq::Walk { request_id, .. }
        | script::interact::InteractReq::WalkNear { request_id, .. }
            if *request_id != 0 =>
        {
            Some(*request_id)
        }
        _ => None,
    }
}

/// AbortWalk releases a kept reconnect must drain to the host. Gameplay
/// requests from the prior generation are never carried into the new session.
pub(super) const HELD_RELEASES: usize = api::script_contract::MAX_WALK_RELEASES;

pub(super) fn hold_walk_releases(
    held: &mut Vec<QueuedInteract>,
    reqs: impl IntoIterator<Item = QueuedInteract>,
) {
    for queued in reqs {
        let script::interact::InteractReq::AbortWalk { request_id } = &queued.req else {
            continue;
        };
        if held.iter().any(|held| {
            matches!(
                &held.req,
                script::interact::InteractReq::AbortWalk { request_id: held_id }
                    if held_id == request_id
            )
        }) {
            continue;
        }
        if held.len() < HELD_RELEASES {
            held.push(queued);
        }
    }
}

impl LoadIsolate {
    /// Interrupt the active execution against its own start time; if still inside its horizon, arm
    /// one execution-scoped sleeper for the remaining time.
    pub(super) fn interrupt_slow_execution(&self, ready: bool) {
        interrupt_slow_execution_shared(&self.teardown, self.terminate.get(), &self.logs, ready);
    }

    /// Arm the independent process supervisor against the execution's original
    /// start. Changing Pause/reset ownership never extends that deadline.
    pub(super) fn arm_active_execution_deadline(&self, owner: teardown::ExecutionInterrupt) {
        arm_active_execution_deadline_shared(
            &self.teardown,
            self.terminate.get(),
            &self.logs,
            owner,
        );
    }

    /// Bind the slot-owned lifecycle and activity projection to this isolate.
    pub fn bind_runtime_context(&self, context: Arc<script::surface::ScriptRuntimeContext>) {
        self.send(IsolateCmd::Input(InputCmd::RuntimeContext(context)));
    }

    /// Park future tick dispatch; Pause shares the execution lock with entry. Healthy work that
    /// already owns execution may finish under its deadline, otherwise it is cut immediately.
    pub fn pause(&self) {
        let ready = self.poll_ready() == Ready::Ready;
        self.pump_logs();
        self.interrupt_slow_execution(ready);
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .state
            .request_pause();
        self.arm_active_execution_deadline(teardown::ExecutionInterrupt::Pause);
        self.send(IsolateCmd::Run(RunCmd::Pause));
    }

    /// Latch manual movement before a queued Pause can resume parked machine rows.
    pub(crate) fn note_manual_walk_takeover(&self, user_move_intent_seq: u64) {
        self.walking_ownership.note_takeover(user_move_intent_seq);
        self.send(IsolateCmd::Run(RunCmd::ManualWalkTakeover(
            user_move_intent_seq,
        )));
    }

    /// Re-arm tick dispatch after [`LoadIsolate::pause`].
    pub fn resume(&self) {
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .state
            .clear_pause();
        self.send(IsolateCmd::Run(RunCmd::Resume));
    }

    /// Queue a one-shot paint-button id for the current work generation; dropped on pause, generation
    /// skip, or an unadvertised leftover after paint.
    pub fn paint_click(&self, id: &str) {
        if id.is_empty() {
            return;
        }
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        self.send(IsolateCmd::Host(HostCmd::PaintClick {
            id: id.to_string(),
            generation,
        }));
    }

    /// Store a strip/rail/tabs selection for the current work generation; rejected on pause or
    /// generation skip, kept until `reset_session_work`.
    pub fn paint_select(&self, key: &str, name: &str) {
        if key.is_empty() || name.is_empty() {
            return;
        }
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        self.send(IsolateCmd::Host(HostCmd::PaintSelect {
            key: key.to_string(),
            name: name.to_string(),
            generation,
        }));
    }

    /// Ask the isolate thread to evaluate `recoveryAnchor()` once for this generation; the reply is
    /// a generation-tagged interact.
    pub fn request_recovery_anchor(&self) {
        let ready = self.poll_ready() == Ready::Ready;
        if self.stopped.load(std::sync::atomic::Ordering::Acquire)
            || self.teardown_blocks_dispatch()
        {
            return;
        }
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        self.interrupt_slow_execution(ready);
        *self
            .in_flight
            .lock()
            .expect("in-flight tick mutex is not poisoned") =
            Some((generation, RECOVERY_ANCHOR_TICK, Instant::now()));
        self.send(IsolateCmd::Host(HostCmd::RecoveryAnchor { generation }));
    }

    /// The session ended deliberately: discard the previous connection's work, including batches a
    /// running tick has not forwarded, and end machine rows and task runtimes as `aborted`. Script
    /// state and parked waits survive; returns the new work generation.
    pub fn reset_session_work(&self, execution: Option<api::identity::ExecutionId>) -> u64 {
        self.reset_session(false, execution)
    }

    /// The connection dropped: discard its gameplay work like `reset_session_work`, but hold parked
    /// awaits, rows and clocks until the next session's first tick; AbortWalk releases stay
    /// deliverable.
    pub fn reconnect_session_work(&self, execution: Option<api::identity::ExecutionId>) -> u64 {
        self.reset_session(true, execution)
    }

    /// A host slot discarded a walk after it left the isolate; the owning wait must request it in
    /// the new session, and the old row is not replayed.
    pub(crate) fn rearm_host_discarded_walk(&self, token: u64) {
        self.send(IsolateCmd::Run(RunCmd::RearmDiscardedWalk(token)));
    }

    pub(crate) fn compat_journal_paint_hidden(&self, now: Instant) -> bool {
        let Some(lease) = self.compat_journal.as_ref() else {
            return false;
        };
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        lease.live(generation, now)
    }

    /// The live compatibility journal read with its transaction identity and its hold's wall bound.
    pub(crate) fn compat_journal_wait(&self, now: Instant) -> Option<script::surface::JournalWait> {
        let lease = self.compat_journal.as_ref()?;
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        lease.wait(generation, now)
    }

    /// In-isolate owners whose compatibility journal hold has expired at `now`; their queued rows are
    /// dropped.
    pub(crate) fn compat_journal_expired_owners(
        &self,
        now: Instant,
    ) -> [Option<api::identity::RequestId>; 2] {
        let Some(lease) = self.compat_journal.as_ref() else {
            return [None; 2];
        };
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        lease.expired_owners(generation, now)
    }

    pub(super) fn revoke_compat_journal(&self) {
        if let Some(lease) = &self.compat_journal {
            lease.revoke();
        }
    }

    /// Re-key the pending machine starts after the real host session gate
    /// admits a kept Load run. This command is ordered before the next tick.
    pub(crate) fn align_execution(&self, execution: api::identity::ExecutionId) {
        self.send(IsolateCmd::Run(RunCmd::AlignExecution(execution)));
    }

    pub(super) fn reset_session(
        &self,
        keep_work: bool,
        execution: Option<api::identity::ExecutionId>,
    ) -> u64 {
        if let Some(lease) = &self.compat_journal {
            lease.revoke();
            lease.set_host_generation(u64::MAX);
        }
        // No game ticks arrive while disconnected, so preserve the active
        // execution's existing runaway horizon before clearing `in_flight`.
        self.arm_active_execution_deadline(teardown::ExecutionInterrupt::SessionReset);
        // Fold output sent under the ended generation: a kept reconnect
        // retains AbortWalk releases only; gameplay rows are discarded.
        self.pump_logs();
        let had_active_error = self
            .tick_outcome_error_generation
            .lock()
            .expect("tick outcome error generation mutex is not poisoned")
            .is_some();
        let (generation, undelivered_walks) = self.swap_queued_work(keep_work);
        if let Some(lease) = &self.compat_journal {
            lease.set_host_generation(generation);
        }
        self.tick_errors
            .lock()
            .expect("tick errors mutex is not poisoned")
            .clear();
        *self
            .tick_outcome_error_generation
            .lock()
            .expect("tick outcome error generation mutex is not poisoned") =
            had_active_error.then_some(generation);
        self.tick_outcomes
            .lock()
            .expect("tick outcomes mutex is not poisoned")
            .clear();
        self.restamp_held_paint();
        *self
            .in_flight
            .lock()
            .expect("in-flight tick mutex is not poisoned") = None;
        self.send(IsolateCmd::Run(RunCmd::ResetSession {
            keep_work,
            generation,
            execution,
            undelivered_walks,
        }));
        generation
    }

    /// Moves the ended generation's queued interacts and seat batches: a kept reconnect holds their
    /// AbortWalk releases for the relog and drops the rest. Advances the work and paint generations;
    /// returns the new work generation and the walks the isolate never delivered.
    fn swap_queued_work(&self, keep_work: bool) -> (u64, Vec<u64>) {
        let mut interacts = self
            .interacts
            .lock()
            .expect("interaction queue mutex is not poisoned");
        let mut seat_batches = self
            .seat_batches
            .lock()
            .expect("seat batch queue mutex is not poisoned");
        let undelivered_walks = undelivered_walks(keep_work, &interacts, &seat_batches);
        let generation = self
            .work_generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .wrapping_add(1);
        self.paint_generation.store(
            NEXT_PAINT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::sync::atomic::Ordering::Release,
        );
        self.hold_or_drop_releases(keep_work, &mut interacts, &mut seat_batches);
        self.holding_releases
            .store(keep_work, std::sync::atomic::Ordering::Release);
        *self
            .held_fence
            .lock()
            .expect("held fence mutex is not poisoned") = keep_work.then_some(generation);
        interacts.clear();
        self.lifecycle
            .lock()
            .expect("lifecycle mutex is not poisoned")
            .clear();
        (generation, undelivered_walks)
    }

    /// A kept reconnect holds the queued work's AbortWalk releases; otherwise the held releases and
    /// the seat batches are dropped.
    fn hold_or_drop_releases(
        &self,
        keep_work: bool,
        interacts: &mut Vec<QueuedInteract>,
        seat_batches: &mut VecDeque<QueuedSeatBatch>,
    ) {
        let mut held = self
            .held_releases
            .lock()
            .expect("held releases mutex is not poisoned");
        if keep_work {
            hold_walk_releases(&mut held, interacts.drain(..));
            for batch in seat_batches.drain(..) {
                let observed_walk_outcome_seq = batch.observed_walk_outcome_seq;
                hold_walk_releases(
                    &mut held,
                    batch.batch.reqs.into_iter().map(move |row| QueuedInteract {
                        req: row.request,
                        observed_walk_outcome_seq,
                    }),
                );
            }
        } else {
            held.clear();
            seat_batches.clear();
        }
    }

    /// Re-stamps the held frame with the new generation, so a click or select carried over from
    /// before the reset fails closed until the next frame. One clone per reset.
    fn restamp_held_paint(&self) {
        let generation = self
            .paint_generation
            .load(std::sync::atomic::Ordering::Acquire);
        let mut slot = self.paint.lock().expect("paint mutex is not poisoned");
        if let Some(paint) = slot.as_ref().filter(|p| p.generation != generation) {
            let mut restamped = (**paint).clone();
            restamped.generation = generation;
            *slot = Some(std::sync::Arc::new(restamped));
        }
    }
}

/// The walks of queued work the isolate never delivers: only a kept session keeps them, capped at
/// the held-release bound.
fn undelivered_walks(
    keep_work: bool,
    interacts: &[QueuedInteract],
    seat_batches: &VecDeque<QueuedSeatBatch>,
) -> Vec<u64> {
    if !keep_work {
        return Vec::new();
    }
    let mut walks: Vec<u64> = interacts
        .iter()
        .map(|row| &row.req)
        .filter_map(discarded_walk_id)
        .collect();
    for batch in seat_batches {
        walks.extend(
            batch
                .batch
                .reqs
                .iter()
                .map(|row| &row.request)
                .filter_map(discarded_walk_id),
        );
    }
    walks.truncate(HELD_RELEASES);
    walks
}
