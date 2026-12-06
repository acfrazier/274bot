use super::*;

/// The settle promise of a compat method invoker or a v1 native tick: it
/// fulfils `null` on success or the error text, and never rejects.
pub(super) type Settle = HeldPromise;

/// Record whether this V8 call consumed the active `TerminateExecution`; a no-op entry succeeds only
/// when it did. A termination fired after the call returned is consumed there, leaving this uncut.
pub(super) fn call_interruptible<T, E>(
    runtime: &mut Runtime,
    teardown: &Mutex<Teardown>,
    call: impl FnOnce(&mut Runtime) -> Result<T, E>,
) -> Result<T, E> {
    let result = crate::materialize::lineage_v8::enter_root(runtime, call);
    note_interrupt_consumed(teardown, || {
        crate::materialize::lineage_v8::eval::<()>(runtime, "void 0").is_ok()
    });
    result
}

/// Whether the active execution must start no further script phase: teardown or a budget interrupt
/// claimed it, or its runtime reached the heap limit and ends the run.
pub(super) fn execution_halted(
    heap: &crate::runtime::v8_runtime::HeapLatch,
    teardown: &Mutex<Teardown>,
) -> bool {
    heap.exhausted() || machines_halted(teardown)
}

pub(super) struct PendingLifecycle {
    pub(super) promise: Settle,
}

/// Rust-owned single-flight for non-v2 shapes: compat `onStart` runs once and gates `loop()`, which
/// is never re-entered while pending. Only the runner's own promise holds it, not parked waits.
pub(super) struct Runner {
    pub(super) phase: Phase,
    /// `onStart` settled successfully — rs2b0t `ScriptRunner.startupComplete`
    /// (`ScriptRunner.ts:220`). Native shapes have no onStart: always set.
    pub(super) start_ok: bool,
    /// The run is stopping: rs2b0t ends the loop it aborted without an error
    /// (`ScriptRunner.ts:359-362`).
    pub(super) quiet: bool,
}

pub(super) enum Phase {
    /// Compat card whose `onStart` has not been invoked.
    Unstarted,
    /// Compat `onStart` in flight.
    Starting(PendingLifecycle),
    /// `onStart` failed during this tick; the first `loop()` waits for the next eligible tick.
    StartFailed,
    /// Nothing in flight: the next eligible tick invokes `loop()`/tick.
    Idle,
    /// `loop()` or the native tick in flight.
    Running(PendingLifecycle),
}

impl Runner {
    pub(super) fn new(compat: bool) -> Self {
        Self {
            phase: if compat {
                Phase::Unstarted
            } else {
                Phase::Idle
            },
            start_ok: !compat,
            quiet: false,
        }
    }

    /// `onStart` or `loop()`/tick is in flight.
    pub(super) fn in_flight(&self) -> bool {
        matches!(self.phase, Phase::Starting(_) | Phase::Running(_))
    }

    /// `onStart` has settled, so its subscriptions exist.
    pub(super) fn started(&self) -> bool {
        matches!(self.phase, Phase::Idle | Phase::Running(_))
    }

    /// Observe the in-flight promise; on settle logs its error and goes idle. `true` when a
    /// `loop()`/tick fulfilled cleanly.
    pub(super) fn poll(
        &mut self,
        runtime: &mut Runtime,
        out: &Sender<ThreadMsg>,
        n: u64,
        generation: u64,
    ) -> bool {
        let (state, is_loop) = match &self.phase {
            Phase::Starting(pending) => (pending.promise.poll::<Option<String>>(runtime), false),
            Phase::Running(pending) => (pending.promise.poll::<Option<String>>(runtime), true),
            Phase::Unstarted | Phase::StartFailed | Phase::Idle => return false,
        };
        let err = match state {
            std::task::Poll::Pending => return false,
            std::task::Poll::Ready(Ok(err)) => err,
            std::task::Poll::Ready(Err(e)) => Some(e.to_string()),
        };
        self.settle_poll(is_loop, &err);
        match err {
            Some(e) => {
                self.report_poll_error(out, n, generation, e);
                false
            }
            None => is_loop,
        }
    }

    /// Moves the phase on once a started promise settled: a failed start stops, anything else goes
    /// idle, and a clean start records its startup.
    fn settle_poll(&mut self, is_loop: bool, err: &Option<String>) {
        self.phase = if err.is_some() && !is_loop {
            Phase::StartFailed
        } else {
            Phase::Idle
        };
        self.start_ok |= !is_loop && err.is_none();
        if !is_loop && err.is_none() {
            crate::runtime::recovery_hints_v8::startup_complete();
        }
    }

    fn report_poll_error(&self, out: &Sender<ThreadMsg>, n: u64, generation: u64, message: String) {
        if !self.quiet {
            let _ = out.send(ThreadMsg::TickError {
                tick: n,
                generation,
                message,
            });
        }
    }
}

/// Report the cut of a tick, frame or recovery eval. A runtime at its heap
/// limit reports none: it is retired, and a cut would recreate it.
pub(super) fn report_interrupted_execution(
    runtime: &Runtime,
    interrupt: Option<InterruptedExecution>,
    out: &Sender<ThreadMsg>,
    tick: u64,
    generation: u64,
) {
    let Some(interrupt) =
        interrupt.filter(|interrupt| interrupt.consumed && !runtime.heap_exhausted())
    else {
        return;
    };
    let message = match interrupt.owner {
        ExecutionInterrupt::Watchdog => "runaway execution interrupted by watchdog",
        ExecutionInterrupt::Pause => "runaway execution interrupted by Pause deadline",
        ExecutionInterrupt::SessionReset => {
            "runaway execution interrupted by session-reset deadline"
        }
        ExecutionInterrupt::NoDeadline(super::super::teardown::DeadlineRefusal::Capacity) => {
            "execution interrupted: JS deadline supervisor is at capacity"
        }
        ExecutionInterrupt::NoDeadline(super::super::teardown::DeadlineRefusal::Stopped) => {
            "execution interrupted: JS deadline supervisor worker stopped"
        }
    };
    let _ = out.send(ThreadMsg::TickError {
        tick,
        generation,
        message: message.into(),
    });
    let _ = out.send(ThreadMsg::ScriptCut);
}

pub(super) fn arm_execution_watchdog(
    runtime: &mut Runtime,
    teardown: &std::sync::Arc<Mutex<Teardown>>,
    out: &Sender<ThreadMsg>,
) {
    let handle = runtime.isolate().thread_safe_handle();
    let armed =
        arm_active_execution_deadline(teardown, &handle, ExecutionInterrupt::Watchdog, |id, at| {
            super::register_execution_deadline(
                teardown,
                handle.clone(),
                id,
                ExecutionInterrupt::Watchdog,
                at,
            )
        });
    if let Err(error) = armed {
        let _ = out.send(ThreadMsg::Log(error.to_string()));
    }
}

/// [`report_interrupted_execution`] for a compat lifecycle hook.
pub(super) fn report_interrupted_lifecycle_hook(
    runtime: &Runtime,
    interrupt: Option<InterruptedExecution>,
    out: &Sender<ThreadMsg>,
    hook: &str,
) {
    let Some(interrupt) =
        interrupt.filter(|interrupt| interrupt.consumed && !runtime.heap_exhausted())
    else {
        return;
    };
    let reason = match interrupt.owner {
        ExecutionInterrupt::Watchdog => "runaway execution interrupted by watchdog",
        ExecutionInterrupt::Pause => "runaway execution interrupted by Pause deadline",
        ExecutionInterrupt::SessionReset => {
            "runaway execution interrupted by session-reset deadline"
        }
        ExecutionInterrupt::NoDeadline(DeadlineRefusal::Capacity) => {
            "execution interrupted: JS deadline supervisor is at capacity"
        }
        ExecutionInterrupt::NoDeadline(DeadlineRefusal::Stopped) => {
            "execution interrupted: JS deadline supervisor worker stopped"
        }
    };
    let _ = out.send(ThreadMsg::Log(format!("{hook} interrupted: {reason}")));
    let _ = out.send(ThreadMsg::ScriptCut);
}

pub(super) fn fire_compat_lifecycle_hook(
    runtime: &mut Runtime,
    teardown: &std::sync::Arc<Mutex<Teardown>>,
    out: &Sender<ThreadMsg>,
    generation: u64,
    hook: &str,
    function: &str,
) {
    if !begin_lifecycle_hook_execution(teardown, generation, Instant::now()) {
        return;
    }
    arm_execution_watchdog(runtime, teardown, out);
    let result = call_interruptible(runtime, teardown, |runtime| {
        runtime.call_global::<Option<String>>(function, ())
    });
    let interrupt = finish_interruptible_execution(runtime, teardown);
    let was_cut = interrupt.is_some_and(|interrupt| interrupt.consumed);
    report_interrupted_lifecycle_hook(runtime, interrupt, out, hook);
    if !was_cut && !runtime.heap_exhausted() {
        match result {
            Ok(Some(message)) => {
                let _ = out.send(ThreadMsg::Log(format!("{hook} threw: {message}")));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = out.send(ThreadMsg::Log(format!("{hook} failed: {error}")));
            }
        }
        drain_bot_log(runtime, out);
    }
}

pub(super) fn fire_tick_listeners(runtime: &mut Runtime, teardown: &Mutex<Teardown>) {
    let _ = call_interruptible(runtime, teardown, |runtime| {
        crate::runtime::bindings::event_callbacks::emit_no_args(
            runtime,
            crate::runtime::bindings::event_callbacks::BOT_TICK_EVENT,
        )
        .map_err(JsError::Host)?;
        runtime.checkpoint()
    });
}

pub(super) fn fire_frame_listeners(
    runtime: &mut Runtime,
    teardown: &Mutex<Teardown>,
    out: &Sender<ThreadMsg>,
    frame_interest: &std::sync::atomic::AtomicUsize,
    generation: u64,
) {
    if frame_interest.load(std::sync::atomic::Ordering::Acquire) == 0
        || !begin_frame_execution(
            teardown,
            super::FRAME_CALLBACK_TICK,
            generation,
            Instant::now(),
        )
    {
        return;
    }
    let started = Instant::now();
    let result = call_interruptible(runtime, teardown, |runtime| {
        crate::runtime::bindings::event_callbacks::emit_no_args(runtime, "frame")
            .map_err(JsError::Host)
    });
    let interrupt = finish_interruptible_execution(runtime, teardown);
    let was_cut = interrupt.is_some_and(|interrupt| interrupt.consumed);
    report_interrupted_execution(
        runtime,
        interrupt,
        out,
        super::FRAME_CALLBACK_TICK,
        generation,
    );
    if !was_cut && !runtime.heap_exhausted() {
        if let Err(error) = result {
            let _ = out.send(ThreadMsg::Log(format!("frame listener dispatch: {error}")));
        }
        if started.elapsed() > EXECUTION_WATCHDOG_HORIZON {
            let _ = out.send(ThreadMsg::Log(format!(
                "slow client-frame callback: {:?}",
                started.elapsed()
            )));
        }
    }
}

/// One eligible non-v2 tick in phase order (tick recorded, machines stepped): listeners, wait
/// settle, `onStart`, native events, then `loop()`/tick when idle. A running `loop()` is polled
/// first; at most one start per tick, and a settling `onStart` is re-polled after the pump.
pub(super) struct TickPhases<'a> {
    pub(super) n: u64,
    pub(super) generation: u64,
    pub(super) compat: bool,
    pub(super) events_consumed: bool,
    pub(super) out: &'a Sender<ThreadMsg>,
    pub(super) teardown: &'a Mutex<Teardown>,
}

pub(super) fn run_tick_phases(
    runtime: &mut Runtime,
    runner: &mut Runner,
    phases: TickPhases<'_>,
    loop_settled: &mut bool,
    iteration_completed: &mut bool,
) -> Result<(), JsError> {
    let TickPhases {
        n,
        generation,
        compat,
        events_consumed,
        out,
        teardown,
    } = phases;
    let heap_latch = runtime.heap_latch();
    let settled = runner.poll(runtime, out, n, generation);
    *iteration_completed |= settled;
    *loop_settled |= settled && compat;
    if let Phase::StartFailed = runner.phase {
        runner.phase = Phase::Idle;
    }
    // BotHost tick listeners run before waits. Cards without BotHost keep
    // their optional listener entry behavior.
    fire_tick_listeners(runtime, teardown);
    if execution_halted(&heap_latch, teardown) {
        return Ok(());
    }
    call_interruptible(runtime, teardown, |runtime| {
        runtime.call_global::<()>("__rs2b0t_pump", (n,))
    })?;
    if execution_halted(&heap_latch, teardown) {
        return Ok(());
    }
    advance_start(runtime, runner, out, n, generation, teardown)?;
    if events_consumed && runner.started() && !execution_halted(&heap_latch, teardown) {
        call_interruptible(runtime, teardown, |runtime| {
            runtime.call_global::<()>("__rs2b0t_flush_native_events", ())
        })?;
    }
    if execution_halted(&heap_latch, teardown) {
        return Ok(());
    }
    if let Phase::Idle = runner.phase {
        let promise: Settle = call_interruptible(runtime, teardown, |runtime| {
            runtime.call_global_promise("__rs2b0t_compat_loop", ())
        })?;
        runner.phase = Phase::Running(PendingLifecycle { promise });
    }
    Ok(())
}

/// Starts the script's lifecycle on this tick: an unstarted runner calls `onStart`, and a started
/// one's pending `onStart` is re-polled once a listener or a settled wait has run.
fn advance_start(
    runtime: &mut Runtime,
    runner: &mut Runner,
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    teardown: &Mutex<Teardown>,
) -> Result<(), JsError> {
    match runner.phase {
        // An onStart a listener or a settled wait just finished lets the
        // first `loop()` run on this tick.
        Phase::Starting(_) => {
            runner.poll(runtime, out, n, generation);
        }
        Phase::Unstarted => {
            // onStart is invoked exactly once: a failed call counts as a
            // failed onStart.
            runner.phase = Phase::StartFailed;
            let start: Settle = call_interruptible(runtime, teardown, |runtime| {
                runtime.call_global_promise("__rs2b0t_compat_on_start", ())
            })?;
            runner.phase = Phase::Starting(PendingLifecycle { promise: start });
            // Microtasks run as the call returns, so a synchronous
            // onStart has settled here.
            runner.poll(runtime, out, n, generation);
        }
        Phase::StartFailed | Phase::Idle | Phase::Running(_) => {}
    }
    Ok(())
}
