use super::*;

/// One tick command's fields, as the isolate thread receives them.
pub(super) struct TickSpec {
    pub(super) n: u64,
    pub(super) generation: u64,
    pub(super) input_identity: u64,
    pub(super) evidence_sequence: u64,
    pub(super) mode: TickMode,
}

/// The values one tick's phases share.
pub(super) struct TickFrame {
    pub(super) n: u64,
    pub(super) generation: u64,
    pub(super) input_identity: u64,
    pub(super) evidence_sequence: u64,
    pub(super) wait_only: bool,
    pub(super) seat_page: Option<u64>,
    pub(super) start: Instant,
    pub(super) walk_outcome_seq_at_tick: u64,
    pub(super) stepped: crate::machine::SteppedRows,
    pub(super) loop_settled: bool,
    pub(super) iteration_completed: bool,
}

impl LoopState {
    /// One tick: its gates, its clean-stop and execution checks, the event and machine phases, and,
    /// when the host holds the tick, its held path. The script's own phases follow in
    /// `loop_tick_end`.
    pub(super) fn on_tick(&mut self, spec: TickSpec) -> Flow {
        let Some(mut frame) = self.tick_gate(&spec) else {
            return Flow::Continue;
        };
        if let Some(flow) = self.tick_clean_stop(&frame) {
            return flow;
        }
        if let Some(flow) = self.tick_begin(&mut frame) {
            return flow;
        }
        self.tick_channel_events(&frame);
        if let Some(flow) = self.tick_machines(&mut frame) {
            return flow;
        }
        if self.host_hold {
            return self.tick_held(&frame);
        }
        self.tick_script(frame)
    }

    /// The tick is dropped when the host is paused, the tick's generation is stale, or a wait-only
    /// tick meets a held session; the caller reports it in flight no more.
    fn tick_gate(&mut self, spec: &TickSpec) -> Option<TickFrame> {
        let wait_only = spec.mode != TickMode::Full;
        let seat_page = match spec.mode {
            TickMode::SeatPage { release_floor } => Some(release_floor),
            TickMode::Full | TickMode::WaitOnly => None,
        };
        if !wait_only
            && self.session_held
            && spec.generation
                == self
                    .work_generation
                    .load(std::sync::atomic::Ordering::Acquire)
        {
            // The relogged session's first tick: frozen AutoRelogin resumes the script at
            // ingame on scene 2.
            self.session_held = false;
            crate::machine::on_session_hold(false);
            sync_work_freeze(&mut self.work_frozen, self.paused);
        }
        if self.paused
            || (wait_only && (self.session_held || self.host_hold))
            || spec.generation
                != self
                    .work_generation
                    .load(std::sync::atomic::Ordering::Acquire)
        {
            let _ = self.out.send(ThreadMsg::Work(WorkMsg::InFlightDone {
                generation: spec.generation,
                tick: spec.n,
            }));
            return None;
        }
        Some(TickFrame {
            n: spec.n,
            generation: spec.generation,
            input_identity: spec.input_identity,
            evidence_sequence: spec.evidence_sequence,
            wait_only,
            seat_page,
            start: Instant::now(),
            walk_outcome_seq_at_tick: 0,
            stepped: crate::machine::SteppedRows::default(),
            loop_settled: false,
            iteration_completed: false,
        })
    }

    /// A stop the script asked for between ticks, from a probe or the overlay, and the stop it
    /// reaches once no loop is in flight; `Some` when the tick ends the run.
    fn tick_clean_stop(&mut self, frame: &TickFrame) -> Option<Flow> {
        if frame.wait_only {
            return None;
        }
        if self.clean_stop.is_none()
            && super::super::super::lifecycle_v8::clean_stop_requested(&mut self.runtime)
        {
            self.runner.quiet = true;
            self.clean_stop = Some(CleanStop::new(None));
        }
        let clean = self.clean_stop.as_mut()?;
        clean.ticks += 1;
        // A seat page may have settled the loop's last wait since the last poll.
        self.runner
            .poll(&mut self.runtime, &self.out, frame.n, frame.generation);
        // rs2b0t `finishStop` once no loop is in flight. A tick has passed since
        // the run's last output, so the host has taken that batch.
        let settled = clean.reason.is_some()
            && !self.runner.in_flight()
            && (clean.drained || self.parked_waits == 0);
        if !(settled || clean.ticks > CLEAN_STOP_TICK_LIMIT) {
            return None;
        }
        let reason = clean.reason.take().unwrap_or_default();
        stop_on_script_request(
            &mut self.runtime,
            &self.out,
            frame.n,
            frame.generation,
            reason,
            (&self.teardown, &self.proof),
        );
        Some(Flow::Break)
    }

    /// Opens the tick's bounded execution; the tick's start and walk mark are taken once it has.
    fn tick_begin(&mut self, frame: &mut TickFrame) -> Option<Flow> {
        // Pause intent and execution entry share a lock: either Pause terminates this active
        // eval or the queued tick never enters V8.
        if !begin_interruptible_execution(&self.teardown, frame.n, frame.generation, Instant::now())
        {
            let _ = self.out.send(ThreadMsg::Work(WorkMsg::Completed {
                tick: frame.n,
                generation: frame.generation,
                successful: false,
                report_errors: false,
            }));
            return Some(Flow::Continue);
        }
        #[cfg(feature = "test-hooks")]
        if frame.seat_page.is_some() {
            if let Ok(mut state) = self.teardown.lock() {
                state.executed_seat_pages += 1;
            }
        }
        self.last_tick = frame.n;
        frame.start = Instant::now();
        frame.walk_outcome_seq_at_tick = current_observed_walk_outcome_seq();
        None
    }

    /// Records the tick for its listeners, delivers the held broker messages, dispatches the tick
    /// event, and sets the script's interrupt flag.
    fn tick_channel_events(&mut self, frame: &TickFrame) {
        // Every shape records the tick first, so machine callbacks,
        // listeners and waits all see this tick's number.
        if !frame.wait_only {
            record_tick(&mut self.runtime, frame.n);
        }
        // Broker deliveries held since the last tick run in this bounded execution, one call
        // each, before gameplay reads peers.
        if !frame.wait_only && self.clean_stop.is_none() {
            let events: Vec<ChannelEvent> = self.channel_events.drain(..).collect();
            for event in events {
                self.deliver_channel_event(event);
            }
        }
        if !frame.wait_only
            && self.clean_stop.is_none()
            && !execution_halted(&self.heap_latch, &self.teardown)
        {
            // Frozen producers emit `tick` with `{ tick }`
            // (`producers.ts:58`).
            let events = serde_json::json!([{ "type": "tick", "payload": { "tick": frame.n } }]);
            let _ = call_interruptible(&mut self.runtime, &self.teardown, |runtime| {
                // One argument: the event batch.
                runtime.call_global::<()>("__rs2b0t_dispatch_native_events", (events,))
            });
        }
        // A seat page dispatch runs no script phase: it neither
        // samples the interrupt flag nor moves the tick's event signal.
        if frame.seat_page.is_none() {
            let script_interrupt = if execution_halted(&self.heap_latch, &self.teardown) {
                false
            } else {
                call_interruptible(&mut self.runtime, &self.teardown, |runtime| {
                    runtime.call_global::<bool>("__rs2b0t_interrupt_pending", ())
                })
                .unwrap_or(false)
            };
            crate::scene::event_signal::set(script_interrupt);
        }
    }

    fn deliver_channel_event(&mut self, event: ChannelEvent) {
        let out = &self.out;
        let _ = call_interruptible(&mut self.runtime, &self.teardown, |runtime| match &event {
            ChannelEvent::Message {
                channel_id,
                data,
                sender,
            } => runtime.call_global::<()>("__rs2b0t_channel_deliver", (channel_id, data, sender)),
            ChannelEvent::Refused {
                channel_id,
                message,
            } => {
                let _ = out.send(ThreadMsg::Log(format!(
                    "[rs2b0t] BroadcastChannel refused: {message}"
                )));
                runtime.call_global::<()>("__rs2b0t_channel_refused", (channel_id, message))
            }
        });
    }

    /// Steps the machines for this tick, then delivers its native events. `Some` when the tick
    /// ends here: at the heap limit the run stops, and a machine-absorbed interrupt ends the tick.
    fn tick_machines(&mut self, frame: &mut TickFrame) -> Option<Flow> {
        let (n, generation) = (frame.n, frame.generation);
        if !execution_halted(&self.heap_latch, &self.teardown) {
            self.step_machines(frame);
        }
        // The heap limit ends the tick and the run. The tick reports
        // nothing, not even its completion.
        if self.heap_latch.exhausted() {
            stop_on_heap_exhaustion(&mut self.runtime, &self.out, n, &self.teardown, &self.proof);
            return Some(Flow::Break);
        }
        // A machine callback may absorb an interrupt; finish and cancel under the execution
        // lock before returning, so it cannot leak into Resume or onStop.
        if machines_halted(&self.teardown) {
            let interrupt = finish_interruptible_execution(&mut self.runtime, &self.teardown);
            report_interrupted_execution(&self.runtime, interrupt, &self.out, n, generation);
            let _ = self.out.send(ThreadMsg::Work(WorkMsg::Completed {
                tick: n,
                generation,
                successful: false,
                report_errors: true,
            }));
            return Some(Flow::Continue);
        }
        if !frame.wait_only && self.events_consumed {
            let observed = self.event_producer.take_eligible();
            if let Some(diag) = observed.diagnostic {
                let _ = self.out.send(ThreadMsg::Log(diag));
            }
            // A machine callback may have absorbed join's terminate.
            if self.clean_stop.is_none() && !execution_halted(&self.heap_latch, &self.teardown) {
                deliver_native_events(
                    &mut self.runtime,
                    &observed.events,
                    &self.out,
                    n,
                    generation,
                    &self.teardown,
                );
            }
        }
        None
    }

    /// Steps the machines of the tick's shape: changed rows of a seat page, the opted-in rows of a
    /// snapshot-only dispatch, or every machine. Normal ticks step every machine; snapshot-only
    /// dispatch rechecks opted-in rows without advancing waits; a seat page steps only changed rows.
    fn step_machines(&mut self, frame: &mut TickFrame) {
        let n = frame.n;
        let seat_page = frame.seat_page;
        let wait_only = frame.wait_only;
        let evidence_sequence = frame.evidence_sequence;
        let stepped = &mut frame.stepped;
        let heap_latch = &self.heap_latch;
        let teardown = &self.teardown;
        let halted = || execution_halted(heap_latch, teardown);
        let _ = call_interruptible(&mut self.runtime, teardown, |runtime| {
            if seat_page.is_some() {
                *stepped = crate::materialize::machine_v8::seat_step(runtime, &halted);
            } else if wait_only {
                crate::materialize::machine_v8::snapshot_step(
                    runtime,
                    n,
                    evidence_sequence,
                    &halted,
                );
            } else {
                crate::materialize::machine_v8::step(runtime, &halted);
            }
            Ok::<(), JsError>(())
        });
    }
}
