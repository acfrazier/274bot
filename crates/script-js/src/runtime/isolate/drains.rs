use super::*;


impl LoadIsolate {
    #[cfg(feature = "memory-profile")]
    pub fn memory_metrics(&self) -> serde_json::Value {
        self.counters.snapshot()
    }

    #[cfg(feature = "memory-profile")]
    pub fn memory_metrics_handle(
        &self,
    ) -> std::sync::Arc<crate::runtime::memory_profile::Counters> {
        self.counters.clone()
    }

    /// Read cached counters only; do not pump messages or probe JS.
    #[cfg(feature = "memory-profile")]
    pub fn memory_progress(&self) -> serde_json::Value {
        use std::sync::atomic::Ordering::Relaxed;
        serde_json::json!({"dispatched":self.dispatched.load(Relaxed),
            "last_completed_tick":self.last_completed.load(Relaxed),
            "paint":self.paint.lock().expect("paint mutex is not poisoned").as_ref().map(|p|serde_json::json!({"title":p.title,"lines":p.lines})),
            "in_flight":self.in_flight.lock().expect("in-flight tick mutex is not poisoned").as_ref().map(|(_,tick,t)|(*tick,t.elapsed().as_millis()))})
    }

    /// Active walking family/composer ownership. Reconnects do not carry
    /// gameplay requests from the previous session.
    pub fn live_walking_operation(&self) -> bool {
        self.walking_ownership.live()
    }

    /// Evaluate `expr` in the isolate's global scope and return its
    /// JSON value (test/status read-back; e.g. `"__rs_bot.n"`).
    pub fn probe(&self, expr: &str) -> Result<serde_json::Value, String> {
        let (tx, rx) = mpsc::channel::<Result<serde_json::Value, String>>();
        if !self.send(IsolateCmd::Host(HostCmd::Probe(expr.to_string(), tx))) {
            return Err("probe: isolate thread gone".into());
        }
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|e| format!("probe: {e}"))?
    }

    /// The bot instance's `ignoredRandoms()` list, cached when it changes; a throwing or non-array
    /// method and a native `tick`-shaped card fail closed to `[]`.
    pub fn ignored_randoms(&self) -> Vec<String> {
        self.pump_logs();
        self.ignored_randoms
            .lock()
            .expect("ignored randoms mutex is not poisoned")
            .clone()
    }

    /// Match the host knock against the cache without cloning its list. This
    /// mirrors `RandomEvents.isIgnored`: Unicode lowercase, no whitespace trim.
    pub(crate) fn ignores_random(&self, name: &str) -> bool {
        self.pump_logs();
        self.ignored_randoms
            .lock()
            .expect("ignored randoms mutex is not poisoned")
            .iter()
            .any(|ignored| {
                ignored
                    .chars()
                    .flat_map(char::to_lowercase)
                    .eq(name.chars().flat_map(char::to_lowercase))
            })
    }

    /// Drain the isolate's log lines (tick errors, slow/interrupted
    /// ticks).
    pub fn drain_logs(&self) -> Vec<String> {
        self.pump_logs();
        std::mem::take(&mut *self.logs.lock().expect("isolate log mutex is not poisoned"))
    }

    /// Consume the isolate's one cut notification. Only the owning slot calls
    /// this; a standalone isolate remains stopped at the cut continuation.
    pub(crate) fn take_script_cut(&self) -> bool {
        self.pump_logs();
        self.script_cut
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    /// Drain typed outcomes already folded by `pump_logs`; user log lines never enter this queue.
    pub(crate) fn drain_tick_outcomes(&self) -> Vec<TickOutcome> {
        std::mem::take(
            &mut *self
                .tick_outcomes
                .lock()
                .expect("tick outcomes mutex is not poisoned"),
        )
    }

    /// Cached terminal state, refreshed by the regular log drain.
    pub fn stopped(&self) -> bool {
        self.stopped.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether this live isolate has requested the projection loc list.
    pub(crate) fn loc_projection_wanted(&self) -> bool {
        !self.stopped.load(std::sync::atomic::Ordering::Acquire)
            && self
                .loc_projection_interest
                .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Cached receipt of a run that ended itself: ScriptRunner.stop, or a
    /// final runtime failure. Reading it never drains logs.
    pub fn script_stop_receipt(&self) -> Option<ScriptStopReceipt> {
        self.pump_logs();
        self.script_stop
            .lock()
            .expect("script stop mutex is not poisoned")
            .clone()
    }

    /// Per-isolate teardown evidence. Clone before `join`/`Drop`.
    #[doc(hidden)]
    pub fn teardown_proof(&self) -> TeardownProof {
        self.proof.clone()
    }

    /// Whether the isolate thread owns the current interruptible tick phase.
    #[doc(hidden)]
    pub fn execution_active(&self) -> bool {
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .state
            .execution()
            .is_some()
    }

    /// Identity and activity of the latest interruptible execution; the identity remains after
    /// completion so short executions can be observed.
    #[doc(hidden)]
    pub fn execution_sequence(&self) -> (u64, bool) {
        let st = self
            .teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned");
        (st.executions, st.state.execution().is_some())
    }

    /// Number of per-tick diagnostics still awaiting their matching
    /// completion. Lifecycle regression seam; steady state is zero.
    #[doc(hidden)]
    pub fn pending_tick_error_count(&self) -> usize {
        self.pump_logs();
        self.tick_errors
            .lock()
            .expect("tick errors mutex is not poisoned")
            .len()
    }

    /// Drain current-generation interactions and any AbortWalk releases
    /// retained across a kept reconnect. Prior-session gameplay is discarded.
    pub fn drain_interacts_stamped(&self) -> Vec<QueuedInteract> {
        self.pump_logs();
        let mut interacts = std::mem::take(
            &mut *self
                .interacts
                .lock()
                .expect("interaction queue mutex is not poisoned"),
        );
        if self
            .held_fence
            .lock()
            .expect("held fence mutex is not poisoned")
            .is_none()
        {
            self.holding_releases
                .store(false, std::sync::atomic::Ordering::Release);
            let mut releases = std::mem::take(
                &mut *self
                    .held_releases
                    .lock()
                    .expect("held releases mutex is not poisoned"),
            );
            releases.append(&mut interacts);
            interacts = releases;
        }
        interacts
    }

    /// Current private session-work generation. It is independent of the
    /// slot's run/session stamp and fences isolate-owned output batches.
    pub fn generation(&self) -> u64 {
        self.work_generation
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Drain ordered typed seat batches. Callers may restore an unconsumed
    /// suffix after an interrupted host-side dispatch.
    pub fn drain_seat_batches(&self) -> Vec<QueuedSeatBatch> {
        self.pump_logs();
        self.seat_batches
            .lock()
            .expect("seat batch queue mutex is not poisoned")
            .drain(..)
            .collect()
    }

    /// Restore an unconsumed batch prefix ahead of anything that arrived
    /// afterward. Generation and per-batch walk stamps are never rewritten.
    pub(crate) fn restore_seat_batches(&self, mut drained: Vec<QueuedSeatBatch>) {
        self.pump_logs();
        let mut queued = self
            .seat_batches
            .lock()
            .expect("seat batch queue mutex is not poisoned");
        drained.extend(queued.drain(..));
        *queued = drained.into();
    }

    /// Diagnostics/tests only: this drops each row's enqueue stamp and MUST NOT
    /// be used for production walking dispatch.
    pub fn drain_interacts(&self) -> Vec<script::interact::InteractReq> {
        self.drain_interacts_stamped()
            .into_iter()
            .map(|queued| queued.req)
            .collect()
    }

    /// Put a host-drained batch back in front of later requests; used when Pause wins the final
    /// dispatch fence, so no verb is lost and Resume observes original order.
    pub(crate) fn restore_interacts_stamped(&self, mut drained: Vec<QueuedInteract>) {
        let mut queued = self
            .interacts
            .lock()
            .expect("interaction queue mutex is not poisoned");
        drained.append(&mut queued);
        *queued = drained;
    }

    /// Drop queued canvas mouse rows so Pause/logout cannot replay them.
    pub fn discard_mouse_interacts(&self) {
        self.pump_logs();
        self.interacts
            .lock()
            .expect("interaction queue mutex is not poisoned")
            .retain(|queued| !matches!(&queued.req, script::interact::InteractReq::Mouse { .. }));
    }

    /// Drain generation-matched watchdog lifecycle facts from the same FlatBuffer batch; game
    /// interacts stay on `drain_interacts`.
    pub fn drain_lifecycle(&self) -> Vec<script::interact::InteractReq> {
        self.pump_logs();
        std::mem::take(
            &mut *self
                .lifecycle
                .lock()
                .expect("lifecycle mutex is not poisoned"),
        )
    }

    /// The latest recorded paint frame, shared not copied; `None` until the script paints.
    pub fn paint(&self) -> Option<std::sync::Arc<script::paint::ScriptPaint>> {
        self.pump_logs();
        self.paint
            .lock()
            .expect("paint mutex is not poisoned")
            .clone()
    }
}
