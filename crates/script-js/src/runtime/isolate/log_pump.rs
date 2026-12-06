use super::*;

/// One tick's completion as the isolate thread reports it.
struct CompletedTick {
    tick: u64,
    generation: u64,
    successful: bool,
    report_errors: bool,
}

impl LoadIsolate {
    /// Fold completed ticks and thread log lines under separate locks; `logs` and `in_flight` are
    /// never held together, or a slow-tick interrupt could deadlock against `on_game_tick`.
    pub(super) fn pump_logs(&self) {
        loop {
            let msg = {
                let rx = lock_after_isolate_failure(&self.rx);
                rx.try_recv().ok()
            };
            let Some(msg) = msg else {
                break;
            };
            self.fold(msg);
        }
    }

    /// Folds one thread message into the host-facing state.
    fn fold(&self, msg: ThreadMsg) {
        match msg {
            ThreadMsg::Log(line) => lock_after_isolate_failure(&self.logs).push(line),
            ThreadMsg::TickError {
                tick,
                generation,
                message,
            } => {
                self.revoke_compat_journal();
                lock_after_isolate_failure(&self.tick_errors)
                    .entry((tick, generation))
                    .or_default()
                    .push(message);
            }
            ThreadMsg::ScriptCut => {
                self.revoke_compat_journal();
                self.script_cut
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            ThreadMsg::ScriptStopped(receipt) => {
                self.revoke_compat_journal();
                *lock_after_isolate_failure(&self.script_stop) = Some(receipt);
            }
            ThreadMsg::SessionReset { generation } => {
                let mut fence = lock_after_isolate_failure(&self.held_fence);
                if *fence == Some(generation) {
                    *fence = None;
                }
            }
            ThreadMsg::Stopped => {
                self.revoke_compat_journal();
                self.stopped
                    .store(true, std::sync::atomic::Ordering::Release);
                *lock_after_isolate_failure(&self.in_flight) = None;
                lock_after_isolate_failure(&self.interacts).clear();
                lock_after_isolate_failure(&self.seat_batches).clear();
                lock_after_isolate_failure(&self.lifecycle).clear();
            }
            ThreadMsg::Work(work) => self.fold_work(work),
        }
    }

    /// Folds one tick's work result into the host-facing state.
    fn fold_work(&self, work: WorkMsg) {
        match work {
            WorkMsg::Interact {
                bytes,
                generation,
                observed_walk_outcome_seq,
            } => self.fold_interact(bytes, generation, observed_walk_outcome_seq),
            WorkMsg::SeatBatch {
                bytes,
                generation,
                observed_walk_outcome_seq,
                machine_events,
            } => self.fold_seat_batch(bytes, generation, observed_walk_outcome_seq, machine_events),
            WorkMsg::IgnoredRandoms(list) => {
                *lock_after_isolate_failure(&self.ignored_randoms) = list;
            }
            WorkMsg::Completed {
                tick,
                generation,
                successful,
                report_errors,
            } => self.fold_completed(CompletedTick {
                tick,
                generation,
                successful,
                report_errors,
            }),
            WorkMsg::InFlightDone { generation, tick } => {
                self.fold_in_flight_done(generation, tick);
            }
            WorkMsg::Paint(frame) => self.fold_paint(frame),
        }
    }

    fn fold_interact(&self, bytes: Vec<u8>, generation: u64, observed_walk_outcome_seq: u64) {
        let mut interacts = lock_after_isolate_failure(&self.interacts);
        if generation
            != self
                .work_generation
                .load(std::sync::atomic::Ordering::Acquire)
        {
            // Prior-generation gameplay never reaches the host;
            // only an AbortWalk release is retained for the relog.
            if self
                .holding_releases
                .load(std::sync::atomic::Ordering::Acquire)
            {
                self.retain_interact_releases(&bytes, observed_walk_outcome_seq);
            }
            return;
        }
        #[cfg(any(test, feature = "test-hooks"))]
        lock_after_isolate_failure(&self.interact_wire).push(bytes.clone());
        match crate::wire::decode_interact_batch(&bytes) {
            Ok(reqs) => {
                let mut lifecycle = lock_after_isolate_failure(&self.lifecycle);
                for req in reqs {
                    if req.is_watchdog_lifecycle() {
                        lifecycle.push(req);
                    } else {
                        interacts.push(QueuedInteract {
                            req,
                            observed_walk_outcome_seq,
                        });
                    }
                }
            }
            Err(e) => lock_after_isolate_failure(&self.logs).push(format!("interact: {e}")),
        }
    }

    /// Keeps an AbortWalk release of a prior generation for the relog, rearming its discarded walk.
    fn retain_interact_releases(&self, bytes: &[u8], observed_walk_outcome_seq: u64) {
        if let Ok(reqs) = crate::wire::decode_interact_batch(bytes) {
            for token in reqs.iter().filter_map(discarded_walk_id) {
                self.send(IsolateCmd::Run(RunCmd::RearmDiscardedWalk(token)));
            }
            hold_walk_releases(
                &mut lock_after_isolate_failure(&self.held_releases),
                reqs.into_iter().map(|req| QueuedInteract {
                    req,
                    observed_walk_outcome_seq,
                }),
            );
        }
    }

    fn fold_seat_batch(
        &self,
        bytes: Vec<u8>,
        generation: u64,
        observed_walk_outcome_seq: u64,
        machine_events: Vec<script::native::seat_rows::SeatMachineEvent>,
    ) {
        if generation
            != self
                .work_generation
                .load(std::sync::atomic::Ordering::Acquire)
        {
            if self
                .holding_releases
                .load(std::sync::atomic::Ordering::Acquire)
            {
                self.retain_seat_releases(&bytes, observed_walk_outcome_seq);
            }
            return;
        }
        match crate::wire::decode_seat_interact_batch(&bytes) {
            Ok(batch) => {
                lock_after_isolate_failure(&self.seat_batches).push_back(QueuedSeatBatch {
                    generation,
                    observed_walk_outcome_seq,
                    batch,
                    machine_events,
                    held_waits: HeldWaitFacts::default(),
                    held_fold: false,
                });
            }
            Err(error) => {
                lock_after_isolate_failure(&self.logs).push(format!("seat interact: {error}"))
            }
        }
    }

    /// Keeps an AbortWalk release of a prior generation's seat batch for the relog.
    fn retain_seat_releases(&self, bytes: &[u8], observed_walk_outcome_seq: u64) {
        if let Ok(batch) = crate::wire::decode_seat_interact_batch(bytes) {
            for token in batch
                .reqs
                .iter()
                .filter_map(|row| discarded_walk_id(&row.request))
            {
                self.send(IsolateCmd::Run(RunCmd::RearmDiscardedWalk(token)));
            }
            hold_walk_releases(
                &mut lock_after_isolate_failure(&self.held_releases),
                batch.reqs.into_iter().map(|row| QueuedInteract {
                    req: row.request,
                    observed_walk_outcome_seq,
                }),
            );
        }
    }

    /// A frame forwarded before a reset arrives under its old generation; install it under the
    /// current one so the pre-reset overlay cannot match.
    fn fold_paint(&self, frame: std::sync::Arc<script::paint::ScriptPaint>) {
        let generation = self
            .paint_generation
            .load(std::sync::atomic::Ordering::Acquire);
        let frame = if frame.generation == generation {
            frame
        } else {
            let mut restamped = (*frame).clone();
            restamped.generation = generation;
            std::sync::Arc::new(restamped)
        };
        *lock_after_isolate_failure(&self.paint) = Some(frame);
    }

    fn fold_completed(&self, done: CompletedTick) {
        let error =
            lock_after_isolate_failure(&self.tick_errors).remove(&(done.tick, done.generation));
        if done.report_errors {
            self.log_tick_errors(done.tick, error.as_ref());
        }
        let current = done.generation
            == self
                .work_generation
                .load(std::sync::atomic::Ordering::Acquire);
        if current {
            self.record_tick_outcome(&done, error);
            self.clear_in_flight(done.tick, done.generation);
        }
    }

    /// Logs one tick's diagnostics, each prefixed with the tick.
    fn log_tick_errors(&self, tick: u64, messages: Option<&Vec<String>>) {
        if let Some(messages) = messages {
            let mut logs = lock_after_isolate_failure(&self.logs);
            logs.extend(
                messages
                    .iter()
                    .map(|message| format!("tick {tick}: {message}")),
            );
        }
    }

    /// Records the outcome of a completed tick of the current generation: an error while
    /// diagnostics are reported, or success once no error is open for it.
    fn record_tick_outcome(&self, done: &CompletedTick, error: Option<Vec<String>>) {
        let CompletedTick {
            tick,
            generation,
            successful,
            report_errors,
        } = *done;
        let mut active = lock_after_isolate_failure(&self.tick_outcome_error_generation);
        let outcome = match error {
            Some(messages) if report_errors => {
                *active = Some(generation);
                Some(TickOutcome::Error {
                    tick,
                    generation,
                    message: messages.join("; "),
                })
            }
            None if successful && *active == Some(generation) => {
                *active = None;
                Some(TickOutcome::Success { tick, generation })
            }
            _ => None,
        };
        if let Some(outcome) = outcome {
            lock_after_isolate_failure(&self.tick_outcomes).push(outcome);
        }
    }

    /// Clears `in_flight` once its tick has completed.
    fn clear_in_flight(&self, tick: u64, generation: u64) {
        let mut in_flight = lock_after_isolate_failure(&self.in_flight);
        #[cfg(feature = "memory-profile")]
        self.last_completed
            .fetch_max(tick, std::sync::atomic::Ordering::Relaxed);
        if in_flight.is_some_and(|(g, t, _)| g == generation && t <= tick) {
            *in_flight = None;
        }
    }

    fn fold_in_flight_done(&self, generation: u64, tick: u64) {
        if generation
            != self
                .work_generation
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        let mut in_flight = lock_after_isolate_failure(&self.in_flight);
        if in_flight.is_some_and(|(g, t, _)| g == generation && t == tick) {
            *in_flight = None;
        }
    }
}
