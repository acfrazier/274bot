use super::*;

/// Full ticks a stopping run may take before it retires anyway. A `finally` block's native bank
/// transfer ends within its observed-tick bound (`bank/ops.rs` `TRANSFER_OBSERVED_TICK_LIMIT`);
/// one more tick admits its start and one forwards what the settled loop queued.
pub(super) const CLEAN_STOP_TICK_LIMIT: u64 = script::bank::ops::TRANSFER_OBSERVED_TICK_LIMIT + 2;

/// A script's own stop in progress (rs2b0t `ScriptRunner.stop`, `ScriptRunner.ts:275-294`): the
/// run is `stopping`, its waits reject, and it retires once the loop in flight settles.
pub(super) struct CleanStop {
    /// The stop reason the tick loop read; `None` until the requesting tick finishes.
    pub(super) reason: Option<String>,
    /// The run's waits were rejected and its microtasks drained.
    pub(super) drained: bool,
    /// Full ticks dispatched since the stop.
    pub(super) ticks: u64,
}

impl CleanStop {
    pub(super) fn new(reason: Option<String>) -> Self {
        Self {
            reason,
            drained: false,
            ticks: 0,
        }
    }
}

/// A tick read the script's stop request (rs2b0t `ScriptRunner.stop`): from now on the run is
/// stopping, and the first reason is the one its receipt reports.
pub(super) fn note_clean_stop(
    clean_stop: &mut Option<CleanStop>,
    runner: &mut Runner,
    reason: String,
) {
    runner.quiet = true;
    match clean_stop {
        Some(clean) => {
            clean.reason.get_or_insert(reason);
        }
        None => *clean_stop = Some(CleanStop::new(Some(reason))),
    }
}

/// A stopping run's Full tick: no listener, event, `onStart` or new `loop()`. The first one
/// rejects the run's waits and drains its microtasks, so `finally` blocks run (rs2b0t
/// `abortWaiters`, `ScriptContext.ts:121-127`); later ticks settle the native operations those
/// blocks await.
pub(super) fn run_clean_stop_phases(
    runtime: &mut Runtime,
    runner: &mut Runner,
    phases: TickPhases<'_>,
    clean: &mut CleanStop,
    loop_settled: &mut bool,
    iteration_completed: &mut bool,
) -> Result<(), JsError> {
    let TickPhases {
        n,
        generation,
        compat,
        out,
        teardown,
        ..
    } = phases;
    let heap_latch = runtime.heap_latch();
    let settled = runner.poll(runtime, out, n, generation);
    *iteration_completed |= settled;
    *loop_settled |= settled && compat;
    if !clean.drained {
        clean.drained = true;
        call_interruptible(runtime, teardown, |runtime| {
            runtime.call_global::<()>(super::super::super::lifecycle_v8::CLEAN_STOP_DRAIN, ())
        })?;
        if execution_halted(&heap_latch, teardown) {
            return Ok(());
        }
        call_interruptible(runtime, teardown, Runtime::checkpoint)?;
        if execution_halted(&heap_latch, teardown) {
            return Ok(());
        }
    }
    call_interruptible(runtime, teardown, |runtime| {
        runtime.call_global::<()>("__rs2b0t_pump", (n,))
    })
}

/// Sample recoveryAnchor on the isolate thread. Invalid/missing/throw → none.
pub(super) fn eval_recovery_anchor(runtime: &mut Runtime) -> Option<(i32, i32, i32)> {
    let value: Result<Option<Vec<i32>>, JsError> = crate::materialize::lineage_v8::eval(
        runtime,
        r#"(() => {
                try {
                    pub(super) const inst = globalThis.__rs_bot;
                    if (!inst || typeof inst.recoveryAnchor !== 'function') return null;
                    pub(super) const a = inst.recoveryAnchor();
                    if (!a || typeof a !== 'object' || Array.isArray(a)) return null;
                    pub(super) const x = a.x, z = a.z, level = a.level;
                    if (!Number.isInteger(x) || !Number.isInteger(z) || !Number.isInteger(level)) return null;
                    return [x, z, level];
                } catch (_) { return null; }
            })()"#,
    );
    match value {
        Ok(Some(coords)) if coords.len() >= 3 => Some((coords[0], coords[1], coords[2])),
        _ => None,
    }
}

/// Host-handle hooks the tick loop calls by name: the exactly-once `onStop` body and log drain, plus
/// per-tick reads. `__rs2b0t_take_tick_output` runs no user code; `__rs2b0t_after_tick` reads the
/// error, log, paint and click clear, then calls `ignoredRandoms()`.
pub(super) const INSTALL_HOST_HOOKS: &str = r#"void (globalThis.__rs2b0t_invoke_on_stop = function () {
  try {
const inst = globalThis.__rs_bot;
if (!inst || typeof inst.onStop !== 'function') return null;
inst.onStop();
return null;
  } catch (e) {
return String((e && (e.message || e.stack)) || e);
  }
}, globalThis.__rs2b0t_drain_log = function () {
  const h = globalThis.__rs2b0t_host;
  const rows = h && h.log;
  if (!Array.isArray(rows) || rows.length === 0) return [];
  h.log = [];
  return rows.map(String);
}, globalThis.__rs2b0t_take_tick_output = function (facts) {
  const h = globalThis.__rs2b0t_host;
  if (!h) return { interact: [], queue: null, waitEnqueues: 0, waitSettles: 0 };
  const takeRows = globalThis.__rs2b0t_take_interact_rows;
  const rows = typeof takeRows === 'function' ? takeRows() : h.interact;
  if (typeof takeRows !== 'function') h.interact = [];
  let e = 0, s = 0;
  if (facts) {
    e = Math.max(0, h.waitEnqueues | 0);
    s = Math.max(0, h.waitSettles | 0);
    h.waitEnqueues = 0;
    h.waitSettles = 0;
  }
  const ok = Array.isArray(rows);
  return {
    interact: ok ? rows : [],
    queue: ok || rows == null ? null : typeof rows,
    waitEnqueues: e,
    waitSettles: s,
  };
}, globalThis.__rs2b0t_after_tick = function (readPaint, user) {
  const h = globalThis.__rs2b0t_host;
  let error = null, log = [], paint = null;
  if (h) {
    if (h.lastError) {
      error = String(h.lastError);
      h.lastError = null;
    }
    if (Array.isArray(h.log) && h.log.length > 0) {
      log = h.log.map(String);
      h.log = [];
    }
    if (readPaint) paint = h.paint || null;
    if (h.paintClick != null) h.paintClick = null;
  }
  let ignored = null;
  if (user) {
    ignored = [];
    try {
      const activity = globalThis.__rs2b0t_script_activity;
      const child = typeof activity === 'function' ? activity('ignoredRandoms') : undefined;
      if (child !== undefined) {
        if (Array.isArray(child)) ignored = child.filter((x) => typeof x === 'string');
      } else {
        const b = globalThis.__rs_bot;
        if (b && typeof b.ignoredRandoms === 'function') {
          const l = b.ignoredRandoms();
          if (Array.isArray(l)) ignored = l.filter((x) => typeof x === 'string');
        }
      }
    } catch (_) {}
  }
  return { error, log, paint, ignoredRandoms: ignored };
}, 0)"#;

pub(super) const STOP_REASON_MAX_BYTES: usize = 256;

/// ScriptRunner.stop's reason, cut to [`STOP_REASON_MAX_BYTES`] on a char
/// boundary.
pub(super) fn bounded_stop_reason(mut reason: String) -> String {
    if reason.len() > STOP_REASON_MAX_BYTES {
        let mut end = STOP_REASON_MAX_BYTES;
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason.truncate(end);
    }
    reason
}

/// ScriptRunner.stop from the tick's JS: fold the completed tick, log the
/// stop, and run the exactly-once `onStop` teardown. The caller breaks.
pub(super) fn stop_on_script_request(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    reason: String,
    (teardown, proof): (
        &std::sync::Arc<Mutex<Teardown>>,
        &std::sync::Arc<TeardownProofInner>,
    ),
) {
    let _ = out.send(ThreadMsg::ScriptStopped(ScriptStopReceipt {
        tick: n,
        reason,
        failure: None,
    }));
    let _ = out.send(ThreadMsg::Work(WorkMsg::Completed {
        tick: n,
        generation,
        successful: false,
        report_errors: true,
    }));
    let _ = out.send(ThreadMsg::Log(format!(
        "script requested stop on tick {n}; isolate stopping"
    )));
    teardown_once(runtime, out, true, teardown, proof);
}

/// The failure code of a run that V8 ended at its heap limit.
pub(super) const HEAP_LIMIT_FAILURE: &str = "js-memory";

/// The heap limit is final: the runtime admits no entry again, reports nothing it queued, runs no
/// `onStop`, and the caller breaks.
pub(super) fn stop_on_heap_exhaustion(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    tick: u64,
    teardown: &std::sync::Arc<Mutex<Teardown>>,
    proof: &std::sync::Arc<TeardownProofInner>,
) {
    // A watchdog or Pause cut that raced the limit ends with the execution:
    // the run is over either way.
    let _ = finish_interruptible_execution(runtime, teardown);
    let _ = out.send(ThreadMsg::ScriptStopped(ScriptStopReceipt {
        tick,
        reason: format!(
            "the script used more than {} MiB of JavaScript heap",
            MAX_HEAP / (1024 * 1024)
        ),
        failure: Some(HEAP_LIMIT_FAILURE),
    }));
    let _ = out.send(ThreadMsg::Log(format!(
        "JavaScript heap limit reached on tick {tick}; isolate stopping"
    )));
    teardown_once(runtime, out, false, teardown, proof);
}
