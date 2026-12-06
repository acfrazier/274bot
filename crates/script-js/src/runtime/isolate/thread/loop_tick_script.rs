use super::*;

impl LoopState {
    /// The script's own phases of a tick, then the tick's output and completion.
    pub(super) fn tick_script(&mut self, mut frame: TickFrame) -> Flow {
        let mut result = self.run_script_phases(&mut frame);
        self.settle_script_phases(&mut frame, &mut result);
        if self.heap_latch.exhausted() {
            stop_on_heap_exhaustion(
                &mut self.runtime,
                &self.out,
                frame.n,
                &self.teardown,
                &self.proof,
            );
            return Flow::Break;
        }
        let elapsed = frame.start.elapsed();
        #[cfg(feature = "memory-profile")]
        self.counters.tick(elapsed);
        let result_error = result.err().map(|error| error.to_string());
        self.end_tick(frame, elapsed, result_error)
    }

    /// The tick's phase selection: a halted execution or seat page runs none, a wait-only tick
    /// pumps, a stopping run runs its stop phases, and every other tick runs the script's phases.
    fn run_script_phases(&mut self, frame: &mut TickFrame) -> Result<(), JsError> {
        let heap_latch = &self.heap_latch;
        let teardown = &self.teardown;
        let phases = TickPhases {
            n: frame.n,
            generation: frame.generation,
            compat: self.compat,
            events_consumed: self.events_consumed,
            out: &self.out,
            teardown,
        };
        if execution_halted(heap_latch, teardown) || frame.seat_page.is_some() {
            // A callback or operator action claimed this execution: no later user phase may start
            // through that boundary. A seat page runs no pump, listener, loop or runner.
            return Ok(());
        }
        if frame.wait_only {
            return call_interruptible(&mut self.runtime, teardown, |runtime| {
                runtime.call_global::<()>("__rs2b0t_pump", (frame.n,))
            });
        }
        if let Some(clean) = self.clean_stop.as_mut() {
            return run_clean_stop_phases(
                &mut self.runtime,
                &mut self.runner,
                phases,
                clean,
                &mut frame.loop_settled,
                &mut frame.iteration_completed,
            );
        }
        run_tick_phases(
            &mut self.runtime,
            &mut self.runner,
            phases,
            &mut frame.loop_settled,
            &mut frame.iteration_completed,
        )
    }

    /// The phases after the script's own: the checkpoint, the resumed callbacks, the settled waits
    /// and the runner's poll.
    fn settle_script_phases(&mut self, frame: &mut TickFrame, result: &mut Result<(), JsError>) {
        if !execution_halted(&self.heap_latch, &self.teardown) {
            // Keep execution ownership through remaining V8 phases; Pause/watchdog and this
            // thread's cancel serialize on the teardown mutex.
            let drained =
                call_interruptible(&mut self.runtime, &self.teardown, Runtime::checkpoint);
            if result.is_ok() {
                *result = drained;
            }
        }
        if !execution_halted(&self.heap_latch, &self.teardown) {
            // A machine callback whose promise the pump settled resumes its row in this tick.
            let heap_latch = &self.heap_latch;
            let teardown = &self.teardown;
            let stepped = &frame.stepped;
            let seat_page = frame.seat_page;
            let halted = || execution_halted(heap_latch, teardown);
            let _ = call_interruptible(&mut self.runtime, teardown, |runtime| {
                if seat_page.is_some() {
                    crate::materialize::machine_v8::resume_callbacks_seat(
                        runtime, stepped, &halted,
                    );
                } else {
                    crate::materialize::machine_v8::resume_callbacks(runtime, &halted);
                }
                Ok::<(), JsError>(())
            });
        }
        if !execution_halted(&self.heap_latch, &self.teardown) {
            self.settle_machine_waits(frame);
        }
        if frame.seat_page.is_none() && !execution_halted(&self.heap_latch, &self.teardown) {
            // A loop that finished in the drain frees the
            // single-flight for the next tick.
            let settled = self
                .runner
                .poll(&mut self.runtime, &self.out, frame.n, frame.generation);
            frame.iteration_completed |= settled;
            frame.loop_settled |= settled && self.compat;
        }
    }

    /// A row that ended in this tick settles its machine wait before the tick's output is taken.
    fn settle_machine_waits(&mut self, frame: &TickFrame) {
        let heap_latch = &self.heap_latch;
        let teardown = &self.teardown;
        let seat_page = frame.seat_page;
        let halted = || execution_halted(heap_latch, teardown);
        let settled = call_interruptible(&mut self.runtime, teardown, |runtime| {
            match seat_page {
                Some(release_floor) => crate::materialize::machine_v8::settle_waits_seat(
                    runtime,
                    release_floor,
                    &halted,
                )?,
                None => crate::materialize::machine_v8::settle_waits(runtime, &halted)?,
            }
            runtime.checkpoint()
        });
        if let Err(e) = settled {
            tick_error(
                &self.runtime,
                &self.out,
                frame.n,
                frame.generation,
                format!("machines: {e}"),
            );
        }
    }

    /// The tick's output: the taken rows, encoded and sent after `finish_tick`, the completion, and
    /// any stale ticks the slow tick let queue up.
    fn end_tick(
        &mut self,
        frame: TickFrame,
        elapsed: Duration,
        result_error: Option<String>,
    ) -> Flow {
        let (n, generation) = (frame.n, frame.generation);
        let taken = take_tick_output(
            &mut self.runtime,
            &self.out,
            n,
            generation,
            true,
            &self.teardown,
        );
        self.parked_waits = self
            .parked_waits
            .saturating_add(taken.enqueued)
            .saturating_sub(taken.settled);
        taken.log_rejected(&self.out, n, generation);
        let lineages = self.tick_lineages(&frame);
        let mut dropped = if self.execution.is_some() {
            take_seat_interact_overflow(&mut self.runtime, &self.out, n, generation)
        } else {
            0
        };
        // Encode here and send after `finish_tick`; a heap limit there forwards nothing queued.
        let batch = self.encode_tick_batch(&frame, taken, lineages, &mut dropped);
        let script_paint =
            self.clean_stop.is_none() && (!self.compat || compat_may_paint(&self.runner));
        let halted = execution_halted(&self.heap_latch, &self.teardown);
        let stop = finish_tick(
            &mut self.runtime,
            FinishTick {
                out: &self.out,
                n,
                generation,
                run_paint: !frame.wait_only && script_paint && !halted,
                script_paint,
                suppress_user_callbacks: halted || frame.wait_only || self.clean_stop.is_some(),
                quiet: self.clean_stop.is_some(),
                teardown: &self.teardown,
                paint_generation: &self.paint_generation,
            },
            &mut self.last_forwarded_paint,
            &mut self.last_ignored_randoms,
        );
        if self.heap_latch.exhausted() {
            stop_on_heap_exhaustion(&mut self.runtime, &self.out, n, &self.teardown, &self.proof);
            return Flow::Break;
        }
        let interrupt = finish_interruptible_execution(&mut self.runtime, &self.teardown);
        let was_cut = interrupt.is_some_and(|interrupt| interrupt.consumed);
        self.send_tick_batch(&frame, batch, dropped, result_error, was_cut);
        report_interrupted_execution(&self.runtime, interrupt, &self.out, n, generation);
        // The script's own stop retires the run at a later tick boundary, after its
        // `finally` blocks ran and the host took what they queued.
        if let Some(reason) = stop {
            note_clean_stop(&mut self.clean_stop, &mut self.runner, reason);
        }
        let latest = self.skip_stale_ticks(n, generation, elapsed);
        let _ = self.out.send(ThreadMsg::Work(WorkMsg::Completed {
            tick: n,
            generation,
            successful: frame.iteration_completed && interrupt.is_none(),
            report_errors: true,
        }));
        if latest != n {
            let _ = self.out.send(ThreadMsg::Work(WorkMsg::InFlightDone {
                generation,
                tick: latest,
            }));
        }
        Flow::Continue
    }

    /// Sends the tick's batch, its seat drops, and its script error unless the tick was cut or
    /// stopping.
    fn send_tick_batch(
        &mut self,
        frame: &TickFrame,
        batch: Result<Option<ThreadMsg>, String>,
        dropped: usize,
        result_error: Option<String>,
        was_cut: bool,
    ) {
        let (n, generation) = (frame.n, frame.generation);
        match batch {
            Ok(Some(batch)) => {
                let _ = self.out.send(batch);
            }
            Ok(None) => {}
            Err(error) => {
                let _ = self.out.send(ThreadMsg::TickError {
                    tick: n,
                    generation,
                    message: format!("seat interact: {error}"),
                });
            }
        }
        log_seat_interact_drops(&self.out, dropped);
        // A stopping run ends what it aborted without an error (`ScriptRunner.ts:359-362`).
        if !was_cut && self.clean_stop.is_none() {
            if let Some(message) = result_error {
                let _ = self.out.send(ThreadMsg::TickError {
                    tick: n,
                    generation,
                    message,
                });
            }
        }
    }

    /// The tick's interact lineages, read off a claimed execution; an unclaimed tick clears them.
    fn tick_lineages(&mut self, frame: &TickFrame) -> Vec<crate::machine::CapturedLineage> {
        if self.execution.is_none() {
            crate::materialize::lineage_v8::clear_interact_lineages(&mut self.runtime);
            return Vec::new();
        }
        match crate::materialize::lineage_v8::take_interact_lineages(&mut self.runtime) {
            Ok(lineages) => lineages,
            Err(error) => {
                let _ = self.out.send(ThreadMsg::TickError {
                    tick: frame.n,
                    generation: frame.generation,
                    message: format!("interact lineage: {error}"),
                });
                Vec::new()
            }
        }
    }

    /// The tick's output as the message the host reads: a seat batch on a claimed execution, else an
    /// interact batch of the tick's ops.
    fn encode_tick_batch(
        &mut self,
        frame: &TickFrame,
        taken: TickRows,
        lineages: Vec<crate::machine::CapturedLineage>,
        dropped: &mut usize,
    ) -> Result<Option<ThreadMsg>, String> {
        if self.execution.is_some() {
            return self.encode_seat_tick(frame, taken, lineages, dropped);
        }
        self.encode_interact_tick(frame, taken)
    }

    /// The seat batch of a claimed execution's tick: its rows, lineage-merged and encoded.
    fn encode_seat_tick(
        &mut self,
        frame: &TickFrame,
        taken: TickRows,
        lineages: Vec<crate::machine::CapturedLineage>,
        dropped: &mut usize,
    ) -> Result<Option<ThreadMsg>, String> {
        let (n, generation) = (frame.n, frame.generation);
        let mut rows = match crate::machine::merge_ops_with_lineage(taken.rows, lineages) {
            Ok(rows) => rows,
            Err(error) => {
                crate::machine::drop_ops();
                let _ = self.out.send(ThreadMsg::TickError {
                    tick: n,
                    generation,
                    message: format!("interact lineage: {error}"),
                });
                Vec::new()
            }
        };
        if let Some(policy) = crate::materialize::run_policy_v8::take_pending() {
            rows.push((policy, crate::machine::CapturedLineage::default()));
        }
        stamp_mouse_gesture_lineage_pairs(
            &mut rows,
            frame.input_identity,
            &mut self.mouse_gestures,
        );
        crate::scene::inspect_wait::filter_public_inspect_wire(&mut rows, |(req, _)| req);
        if frame.loop_settled {
            rows.push((
                script::interact::InteractReq::LoopSettled,
                crate::machine::CapturedLineage::default(),
            ));
        }
        *dropped = dropped.saturating_add(append_seat_wait_facts(
            &mut rows,
            taken.enqueued,
            taken.settled,
        ));
        match encode_seat_batch(&mut self.ipc, &rows, dropped)? {
            Some((bytes, machine_events)) => Ok(Some(ThreadMsg::Work(WorkMsg::SeatBatch {
                bytes,
                generation,
                observed_walk_outcome_seq: frame.walk_outcome_seq_at_tick,
                machine_events,
            }))),
            None => Ok(None),
        }
    }

    /// The interact batch of an unclaimed tick: the tick's ops, or none when it has none.
    fn encode_interact_tick(
        &mut self,
        frame: &TickFrame,
        taken: TickRows,
    ) -> Result<Option<ThreadMsg>, String> {
        let generation = frame.generation;
        let mut reqs = crate::machine::merge_ops(taken.rows);
        if let Some(policy) = crate::materialize::run_policy_v8::take_pending() {
            reqs.push(policy);
        }
        stamp_mouse_gesture_identities(&mut reqs, frame.input_identity, &mut self.mouse_gestures);
        crate::scene::inspect_wait::filter_public_inspect_wire(&mut reqs, |req| req);
        if frame.loop_settled {
            reqs.push(script::interact::InteractReq::LoopSettled);
        }
        append_wait_facts(&mut reqs, taken.enqueued, taken.settled);
        Ok((!reqs.is_empty()).then(|| {
            ThreadMsg::Work(WorkMsg::Interact {
                bytes: self.ipc.encode_interact_batch(&reqs),
                generation,
                observed_walk_outcome_seq: frame.walk_outcome_seq_at_tick,
            })
        }))
    }

    /// A slow tick skips the stale queued ticks of its generation that the window reaches; returns
    /// the newest tick the skip covers (the tick itself when none was skipped).
    fn skip_stale_ticks(&mut self, n: u64, generation: u64, elapsed: Duration) -> u64 {
        let mut latest = n;
        if elapsed <= EXECUTION_WATCHDOG_HORIZON {
            return latest;
        }
        let _ = self
            .out
            .send(ThreadMsg::Log(format!("slow tick {n}: {elapsed:?}")));
        // Skip stale queued ticks but complete the tick that produced diagnostics; a
        // separate acknowledgement clears the newest skipped host tick.
        let mut window = self
            .pending
            .iter()
            .take_while(|cmd| extends_stale_window(cmd, generation, &mut latest))
            .count();
        if window == self.pending.len() {
            while let Some(cmd) = self.cmds.try_recv() {
                let open = extends_stale_window(&cmd, generation, &mut latest);
                self.pending.push_back(cmd);
                if !open {
                    break;
                }
                window += 1;
            }
        }
        if latest != n {
            let mut at = 0;
            self.pending.retain(|cmd| {
                at += 1;
                at > window
                    || !matches!(
                        cmd,
                        IsolateCmd::Run(RunCmd::Tick { generation: g, mode, .. })
                            if *g == generation && !matches!(mode, TickMode::SeatPage { .. })
                    )
            });
            let _ = self
                .out
                .send(ThreadMsg::Log(format!("skipped stale ticks -> {latest}")));
        }
        latest
    }
}
