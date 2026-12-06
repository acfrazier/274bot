use super::*;

/// The interact rows a tick's output carries, with the seat overflow count.
type HeldRows = (
    Option<
        Vec<(
            script::interact::InteractReq,
            crate::machine::CapturedLineage,
        )>,
    >,
    Option<Vec<script::interact::InteractReq>>,
    usize,
);

impl LoopState {
    /// A tick the host holds: one paint pass, the held output, and the held lifecycle. It always
    /// ends the command: continuing, or stopping at the heap limit.
    pub(super) fn tick_held(&mut self, frame: &TickFrame) -> Flow {
        let (n, generation) = (frame.n, frame.generation);
        // A stopping run paints nothing (rs2b0t `paintBot`, `ScriptRunner.ts:142-152`).
        let script_paint =
            self.clean_stop.is_none() && (!self.compat || compat_may_paint(&self.runner));
        if let Some(flow) = self.held_paint(n, generation, script_paint) {
            return flow;
        }
        let owned = self.execution.is_some();
        // The owner seat drops held gameplay, but execution stays owned through paint so
        // a late terminate cannot leak into Resume.
        let output = take_tick_output(
            &mut self.runtime,
            &self.out,
            n,
            generation,
            owned,
            &self.teardown,
        );
        output.log_rejected(&self.out, n, generation);
        if owned {
            self.parked_waits = self
                .parked_waits
                .saturating_add(output.enqueued)
                .saturating_sub(output.settled);
        }
        let (lineages, dropped) = self.held_lineages(frame, owned);
        let stop = finish_tick(
            &mut self.runtime,
            FinishTick {
                out: &self.out,
                n,
                generation,
                run_paint: false,
                script_paint,
                suppress_user_callbacks: execution_halted(&self.heap_latch, &self.teardown)
                    || self.clean_stop.is_some(),
                quiet: self.clean_stop.is_some(),
                teardown: &self.teardown,
                paint_generation: &self.paint_generation,
            },
            &mut self.last_forwarded_paint,
            &mut self.last_ignored_randoms,
        );
        // A tick capped in `finish_tick` polls no held work.
        if self.heap_latch.exhausted() {
            stop_on_heap_exhaustion(&mut self.runtime, &self.out, n, &self.teardown, &self.proof);
            return Flow::Break;
        }
        // Work that fulfils under hold is still scheduler progress; the owner seat drops
        // gameplay but keeps lifecycle/releases.
        let (seat_rows, legacy_lifecycle, dropped) =
            self.held_rows(frame, output, lineages, dropped);
        // Polling held work was the tick's last script phase; a heap limit there forwards
        // nothing and ends the run.
        if self.heap_latch.exhausted() {
            stop_on_heap_exhaustion(&mut self.runtime, &self.out, n, &self.teardown, &self.proof);
            return Flow::Break;
        }
        let interrupt = finish_interruptible_execution(&mut self.runtime, &self.teardown);
        report_interrupted_execution(&self.runtime, interrupt, &self.out, n, generation);
        self.send_held_batches(frame, seat_rows, legacy_lifecycle, dropped);
        if let Some(reason) = stop {
            note_clean_stop(&mut self.clean_stop, &mut self.runner, reason);
        }
        let _ = self.out.send(ThreadMsg::Work(WorkMsg::Completed {
            tick: n,
            generation,
            // A guardian-held frame painted but did not run the
            // script loop, so it cannot clear an active error.
            successful: false,
            report_errors: true,
        }));
        Flow::Continue
    }

    /// The held tick's paint pass: one `onPaint` and its microtasks, with no more user JS once the
    /// execution is claimed. `Some` when the heap limit ends the run.
    fn held_paint(&mut self, n: u64, generation: u64, script_paint: bool) -> Option<Flow> {
        // Paint-only held tick: one paint pass using the global `__rs_bot`; run no more
        // user JS if execution was claimed.
        let halted = execution_halted(&self.heap_latch, &self.teardown);
        if script_paint && !halted {
            let _ = call_interruptible(&mut self.runtime, &self.teardown, |runtime| {
                runtime.call_global::<()>("__rs2b0t_call_on_paint", ())
            });
            run_microtasks(&mut self.runtime, &self.out, n, generation, &self.teardown);
        }
        if self.events_consumed && self.runner.started() && self.clean_stop.is_none() && !halted {
            let _ = call_interruptible(&mut self.runtime, &self.teardown, |runtime| {
                runtime.call_global::<()>("__rs2b0t_flush_native_events", ())
            });
        }
        if !halted {
            run_microtasks(&mut self.runtime, &self.out, n, generation, &self.teardown);
        }
        // The heap limit ends the tick and the run.
        if self.heap_latch.exhausted() {
            stop_on_heap_exhaustion(&mut self.runtime, &self.out, n, &self.teardown, &self.proof);
            return Some(Flow::Break);
        }
        None
    }

    /// The tick's interact lineages and seat overflow, read off a claimed execution; an unclaimed
    /// tick clears its lineages and drops its ops.
    fn held_lineages(
        &mut self,
        frame: &TickFrame,
        owned: bool,
    ) -> (Vec<crate::machine::CapturedLineage>, usize) {
        if !owned {
            crate::materialize::lineage_v8::clear_interact_lineages(&mut self.runtime);
            crate::machine::drop_ops();
            return (Vec::new(), 0);
        }
        let lineages =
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
            };
        let dropped =
            take_seat_interact_overflow(&mut self.runtime, &self.out, frame.n, frame.generation);
        (lineages, dropped)
    }

    /// The held tick's rows: a claimed execution sends its seat rows, otherwise its lifecycle rows.
    fn held_rows(
        &mut self,
        frame: &TickFrame,
        output: TickRows,
        lineages: Vec<crate::machine::CapturedLineage>,
        dropped: usize,
    ) -> HeldRows {
        let (n, generation) = (frame.n, frame.generation);
        if self.execution.is_none() {
            let mut lifecycle: Vec<script::interact::InteractReq> = Vec::new();
            if self
                .runner
                .poll(&mut self.runtime, &self.out, n, generation)
                && self.compat
            {
                lifecycle.push(script::interact::InteractReq::LoopSettled);
            }
            if let Some(policy) = crate::materialize::run_policy_v8::take_pending() {
                lifecycle.push(policy);
            }
            return (None, Some(lifecycle), dropped);
        }
        let mut rows = match crate::machine::merge_ops_with_lineage(output.rows, lineages) {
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
        if self
            .runner
            .poll(&mut self.runtime, &self.out, n, generation)
            && self.compat
        {
            rows.push((
                script::interact::InteractReq::LoopSettled,
                crate::machine::CapturedLineage::default(),
            ));
        }
        if let Some(policy) = crate::materialize::run_policy_v8::take_pending() {
            rows.push((policy, crate::machine::CapturedLineage::default()));
        }
        stamp_mouse_gesture_lineage_pairs(
            &mut rows,
            frame.input_identity,
            &mut self.mouse_gestures,
        );
        crate::scene::inspect_wait::filter_public_inspect_wire(&mut rows, |(req, _)| req);
        let dropped = dropped.saturating_add(append_seat_wait_facts(
            &mut rows,
            output.enqueued,
            output.settled,
        ));
        (Some(rows), None, dropped)
    }

    /// Sends the held tick's seat batch, or its lifecycle interact batch.
    fn send_held_batches(
        &mut self,
        frame: &TickFrame,
        seat_rows: Option<
            Vec<(
                script::interact::InteractReq,
                crate::machine::CapturedLineage,
            )>,
        >,
        legacy_lifecycle: Option<Vec<script::interact::InteractReq>>,
        dropped: usize,
    ) {
        if let Some(rows) = seat_rows {
            let mut dropped = dropped;
            match encode_seat_batch(&mut self.ipc, &rows, &mut dropped) {
                Ok(Some((bytes, machine_events))) => {
                    let _ = self.out.send(ThreadMsg::Work(WorkMsg::SeatBatch {
                        bytes,
                        generation: frame.generation,
                        observed_walk_outcome_seq: frame.walk_outcome_seq_at_tick,
                        machine_events,
                    }));
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = self.out.send(ThreadMsg::TickError {
                        tick: frame.n,
                        generation: frame.generation,
                        message: format!("seat interact: {error}"),
                    });
                }
            }
            log_seat_interact_drops(&self.out, dropped);
        }
        if let Some(lifecycle) = legacy_lifecycle {
            if !lifecycle.is_empty() {
                let _ = self.out.send(ThreadMsg::Work(WorkMsg::Interact {
                    bytes: self.ipc.encode_interact_batch(&lifecycle),
                    generation: frame.generation,
                    observed_walk_outcome_seq: frame.walk_outcome_seq_at_tick,
                }));
            }
        }
    }
}
