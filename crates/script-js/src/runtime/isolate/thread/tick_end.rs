use super::*;

/// Report a failed script phase under tick `n`; a runtime at its heap limit reports none, and the
/// isolate's stop reports it.
pub(super) fn tick_error(
    runtime: &Runtime,
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    message: String,
) {
    if !runtime.heap_exhausted() {
        let _ = out.send(ThreadMsg::TickError {
            tick: n,
            generation,
            message,
        });
    }
}

pub(super) fn deliver_native_events(
    runtime: &mut Runtime,
    events: &[crate::scene::events::NativeEvent],
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    teardown: &Mutex<Teardown>,
) {
    if events.is_empty() {
        return;
    }
    if let Err(e) = call_interruptible(runtime, teardown, |runtime| {
        dispatch_native_events(runtime, events)
    }) {
        tick_error(runtime, out, n, generation, format!("native events: {e}"));
    }
}

/// Run the microtask queue so continuations land in this tick; an unhandled rejection surfaces
/// once and is logged under the tick.
pub(super) fn run_microtasks(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    teardown: &Mutex<Teardown>,
) {
    if let Some(message) = checkpoint_error(runtime, teardown) {
        tick_error(runtime, out, n, generation, message);
    }
}

/// [`run_microtasks`] for a phase that publishes nothing until its tick
/// ends below the heap limit: the error is returned, not sent.
pub(super) fn checkpoint_error(
    runtime: &mut Runtime,
    teardown: &Mutex<Teardown>,
) -> Option<String> {
    call_interruptible(runtime, teardown, Runtime::checkpoint)
        .err()
        .map(|e| e.to_string())
}

/// What the tick's JS left on the host handle, read by the tick's one
/// after-tick call (`__rs2b0t_after_tick`).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AfterTick {
    /// The recorded error: a throwing onPaint or event callback, a rejected
    /// v2 tick.
    pub(super) error: Option<String>,
    /// `LoopingBot.log` / `this.log` lines.
    pub(super) log: Vec<String>,
    pub(super) paint: PaintRecord,
    /// `None` when user code was not run (a claimed tick).
    pub(super) ignored_randoms: Option<Vec<String>>,
}

/// Finish the tick's one paint/readback pass and forward changed host facts; arguments stay
/// borrowed so no aggregate is rebuilt per tick. A runtime that reaches its heap limit publishes
/// nothing and answers `None`, so every output is staged until the last phase.
pub(super) struct FinishTick<'a> {
    pub(super) out: &'a Sender<ThreadMsg>,
    pub(super) n: u64,
    pub(super) generation: u64,
    pub(super) run_paint: bool,
    pub(super) script_paint: bool,
    pub(super) suppress_user_callbacks: bool,
    /// A stopping run reports no tick error (rs2b0t `ScriptRunner.ts:359-362`).
    pub(super) quiet: bool,
    pub(super) teardown: &'a Mutex<Teardown>,
    pub(super) paint_generation: &'a std::sync::atomic::AtomicU64,
}

pub(super) fn finish_tick(
    runtime: &mut Runtime,
    tick: FinishTick<'_>,
    last_paint: &mut Option<std::sync::Arc<script::paint::ScriptPaint>>,
    last_ignored: &mut Vec<String>,
) -> Option<String> {
    let mut paint_microtask_error = None;
    if tick.run_paint {
        let _ = call_interruptible(runtime, tick.teardown, |runtime| {
            runtime.call_global::<()>("__rs2b0t_call_on_paint", ())
        });
        paint_microtask_error = checkpoint_error(runtime, tick.teardown);
    }
    if runtime.heap_exhausted() {
        return None;
    }
    let after: Result<AfterTick, JsError> = call_interruptible(runtime, tick.teardown, |runtime| {
        runtime.call_global(
            "__rs2b0t_after_tick",
            (tick.script_paint, !tick.suppress_user_callbacks),
        )
    });
    // V8 can return the value before its microtask checkpoint reaches the heap limit, so the latch
    // decides, not the result.
    if runtime.heap_exhausted() {
        return None;
    }
    let mut after = read_after_tick(after, tick.script_paint, last_ignored);
    // A compat bot that may not paint yet forwards an empty frame, matching rs2b0t's overlay clear.
    let frame = if tick.script_paint {
        after.paint.take().map(script::canvas::compose_paint)
    } else {
        Some(script::paint::ScriptPaint::default())
    };
    let final_microtask_error = if tick.suppress_user_callbacks {
        None
    } else {
        checkpoint_error(runtime, tick.teardown)
    };
    let foreign_diagnostic = crate::materialize::lineage_v8::take_foreign_diagnostic(runtime);
    if runtime.heap_exhausted() {
        return None;
    }
    let stop = requested_stop(runtime);
    let (script_finish_error, finish_microtask_error) =
        run_script_finish(runtime, tick.teardown, &stop);
    // A `script.finish` listener at the heap limit fails the run it was
    // ending: the caller retires the runtime.
    if runtime.heap_exhausted() {
        return None;
    }
    let outputs = TickOutputs {
        paint_microtask_error,
        after,
        frame,
        final_microtask_error,
        foreign_diagnostic,
        script_finish_error,
        finish_microtask_error,
    };
    emit_tick_outputs(&tick, last_paint, last_ignored, outputs);
    stop.map(|(reason, _)| reason)
}

/// What the tick's after-phase, paint and finish steps produced, staged until the last phase.
struct TickOutputs {
    paint_microtask_error: Option<String>,
    after: AfterRead,
    frame: Option<script::paint::ScriptPaint>,
    final_microtask_error: Option<String>,
    foreign_diagnostic: bool,
    script_finish_error: Option<String>,
    finish_microtask_error: Option<String>,
}

/// The results of `__rs2b0t_after_tick`, read into host values.
struct AfterRead {
    after_error: Option<String>,
    after_logs: Vec<String>,
    paint: Option<Option<script::paint::ScriptPaint>>,
    paint_eval_error: Option<String>,
    ignored_randoms: Option<Vec<String>>,
    after_tick_error: Option<String>,
}

fn read_after_tick(
    after: Result<AfterTick, JsError>,
    script_paint: bool,
    last_ignored: &[String],
) -> AfterRead {
    match after {
        Ok(after) => {
            let (paint, paint_eval_error) = match after.paint.0 {
                Ok(user) => (Some(user), None),
                Err(e) if script_paint => (None, Some(format!("paint eval: {e}"))),
                Err(_) => (None, None),
            };
            AfterRead {
                after_error: after.error,
                after_logs: after.log,
                paint,
                paint_eval_error,
                ignored_randoms: after.ignored_randoms.filter(|list| list != last_ignored),
                after_tick_error: None,
            }
        }
        Err(e) => AfterRead {
            after_error: None,
            after_logs: Vec::new(),
            paint: None,
            paint_eval_error: None,
            ignored_randoms: None,
            after_tick_error: Some(format!("after tick: {e}")),
        },
    }
}

/// `script.finish` for a script that stopped itself: its dispatch and flush. Returns the finish
/// errors to report, a dispatch failure and a microtask failure.
fn run_script_finish(
    runtime: &mut Runtime,
    teardown: &Mutex<Teardown>,
    stop: &Option<(String, bool)>,
) -> (Option<String>, Option<String>) {
    let Some((reason, true)) = stop else {
        return (None, None);
    };
    let event = crate::scene::events::NativeEvent::ScriptFinish {
        reason: reason.clone(),
    };
    let flushed = super::super::super::snapshot::dispatch_native_events(runtime, &[event])
        .map_err(|message| format!("script.finish dispatch: {message}"))
        .and_then(|()| flush_finish_events(runtime, teardown));
    match flushed {
        Ok(()) => (None, checkpoint_error(runtime, teardown)),
        Err(line) => (Some(line), None),
    }
}

/// Flushes the `script.finish` events the script queued.
fn flush_finish_events(runtime: &mut Runtime, teardown: &Mutex<Teardown>) -> Result<(), String> {
    call_interruptible(runtime, teardown, |runtime| {
        runtime.call_global::<()>("__rs2b0t_flush_native_events", ())
    })
    .map_err(|message| format!("script.finish flush: {message}"))
}

/// Sends one tick's staged outputs, in the order the host reads them.
fn emit_tick_outputs(
    tick: &FinishTick<'_>,
    last_paint: &mut Option<std::sync::Arc<script::paint::ScriptPaint>>,
    last_ignored: &mut Vec<String>,
    outputs: TickOutputs,
) {
    let TickOutputs {
        paint_microtask_error,
        after,
        frame,
        final_microtask_error,
        foreign_diagnostic,
        script_finish_error,
        finish_microtask_error,
    } = outputs;
    for message in [paint_microtask_error, after.after_error]
        .into_iter()
        .flatten()
    {
        report_tick_error(tick, message);
    }
    for line in after.after_logs {
        let _ = tick.out.send(ThreadMsg::Log(line));
    }
    if let Some(message) = after.paint_eval_error {
        report_tick_error(tick, message);
    }
    if let Some(list) = after.ignored_randoms {
        last_ignored.clone_from(&list);
        let _ = tick
            .out
            .send(ThreadMsg::Work(WorkMsg::IgnoredRandoms(list)));
    }
    if let Some(message) = after.after_tick_error {
        report_tick_error(tick, message);
    }
    if let Some(frame) = frame {
        forward_paint_if_changed(
            tick.out,
            tick.n,
            tick.generation,
            last_paint,
            tick.paint_generation,
            frame,
        );
    }
    if let Some(message) = final_microtask_error {
        report_tick_error(tick, message);
    }
    if foreign_diagnostic {
        let _ = tick.out.send(ThreadMsg::Log(
            "foreign async context encountered; interact ancestry falls back to the active hook or root"
                .to_string(),
        ));
    }
    if let Some(line) = script_finish_error {
        let _ = tick.out.send(ThreadMsg::Log(line));
    }
    if let Some(message) = finish_microtask_error {
        report_tick_error(tick, message);
    }
}

/// A tick error for the host, unless the tick is quiet (a stopping run reports none).
fn report_tick_error(tick: &FinishTick<'_>, message: String) {
    if tick.quiet {
        return;
    }
    let _ = tick.out.send(ThreadMsg::TickError {
        tick: tick.n,
        generation: tick.generation,
        message,
    });
}

/// Read stop reason and whether AbstractBot.requestFinish requested the
/// stop. ScriptRunner.stop shares the stop flag but does not emit script.finish.
pub(super) fn requested_stop(runtime: &mut Runtime) -> Option<(String, bool)> {
    let requested = crate::materialize::lineage_v8::enter_root(runtime, |runtime| {
        crate::runtime::v8_runtime::scope!(scope, runtime);
        read_stop_request(scope)
    })?;
    // Isolates may be reused for another Load after a clean stop.
    let _ = set_host_field(runtime, "requestFinishRequested", HostValue::Null);
    Some(requested)
}

/// The host's stop request as the script left it, or `None` when none is set.
fn read_stop_request(scope: &mut v8::PinScope<'_, '_>) -> Option<(String, bool)> {
    let global = scope.get_current_context().global(scope);
    let host_key = key_string(scope, "__rs2b0t_host").ok()?;
    let host = global.get(scope, host_key.into())?.to_object(scope)?;
    let flag = key_string(scope, "stopRequested").ok()?;
    if !host.get(scope, flag.into())?.boolean_value(scope) {
        return None;
    }
    let reason = key_string(scope, "stopReason")
        .ok()
        .and_then(|key| host.get(scope, key.into()))
        .filter(|reason| reason.is_string())
        .map(|reason| reason.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let request_finish = request_finish_flag(scope, host);
    Some((bounded_stop_reason(reason), request_finish))
}

/// Whether the host recorded an AbstractBot.requestFinish request.
fn request_finish_flag(scope: &mut v8::PinScope<'_, '_>, host: v8::Local<v8::Object>) -> bool {
    key_string(scope, "requestFinishRequested")
        .ok()
        .and_then(|key| host.get(scope, key.into()))
        .is_some_and(|requested| requested.boolean_value(scope))
}
