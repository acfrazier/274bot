use super::teardown::*;
use super::*;
use script::native::seat_rows::{MAX_SEAT_GAMEPLAY_ROWS, MAX_SEAT_RESERVED_ROWS};

struct LocProjectionInterestReset(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for LocProjectionInterestReset {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct MouseGestureIdentities {
    pub(super) pairs: VecDeque<u64>,
    /// Number of leading ups that cannot be paired after overflow. The
    /// count is bounded storage and makes them fail closed at identity 0.
    pub(super) unpairable: u64,
}

fn stamp_mouse_gesture_identity(
    req: &mut script::interact::InteractReq,
    input_identity: u64,
    gestures: &mut MouseGestureIdentities,
) {
    if let script::interact::InteractReq::KeyGesture { identity, .. } = req {
        *identity = input_identity;
        return;
    }
    let script::interact::InteractReq::Mouse { down, identity, .. } = req else {
        return;
    };
    if *down {
        *identity = input_identity;
        if gestures.unpairable != 0 {
            gestures.unpairable = gestures.unpairable.saturating_add(1);
        } else if gestures.pairs.len() >= MAX_MOUSE_GESTURES {
            gestures.unpairable = (gestures.pairs.len() as u64).saturating_add(1);
            gestures.pairs.clear();
        } else {
            gestures.pairs.push_back(input_identity);
        }
    } else if gestures.unpairable != 0 {
        gestures.unpairable -= 1;
        *identity = 0;
    } else {
        // FIFO is deliberate: if a second down precedes the first
        // up, that old up must retain the oldest gesture identity.
        *identity = gestures.pairs.pop_front().unwrap_or(0);
    }
}

pub(super) fn stamp_mouse_gesture_identities(
    reqs: &mut [script::interact::InteractReq],
    input_identity: u64,
    gestures: &mut MouseGestureIdentities,
) {
    for req in reqs {
        stamp_mouse_gesture_identity(req, input_identity, gestures);
    }
}

fn stamp_mouse_gesture_lineage_pairs(
    reqs: &mut [(
        script::interact::InteractReq,
        crate::machine::CapturedLineage,
    )],
    input_identity: u64,
    gestures: &mut MouseGestureIdentities,
) {
    for (req, _) in reqs {
        stamp_mouse_gesture_identity(req, input_identity, gestures);
    }
}

/// A value Rust writes onto the host handle without running any JS.
enum HostValue<'a> {
    Number(f64),
    Str(&'a str),
    Null,
}

/// Set `__rs2b0t_host[key]` through V8 directly: typed, no script eval.
/// `false` when the host handle is missing or the write failed.
fn set_host_field(runtime: &mut Runtime, key: &str, value: HostValue<'_>) -> bool {
    crate::materialize::lineage_v8::enter_root(runtime, |runtime| {
        crate::runtime::v8_runtime::scope!(scope, runtime);
        let global = scope.get_current_context().global(scope);
        let (Ok(host_key), Ok(field)) =
            (key_string(scope, "__rs2b0t_host"), key_string(scope, key))
        else {
            return false;
        };
        let Some(host) = global
            .get(scope, host_key.into())
            .and_then(|host| host.to_object(scope))
        else {
            return false;
        };
        let value: v8::Local<v8::Value> = match value {
            HostValue::Number(n) => v8::Number::new(scope, n).into(),
            HostValue::Str(s) => match v8::String::new(scope, s) {
                Some(s) => s.into(),
                None => return false,
            },
            HostValue::Null => v8::null(scope).into(),
        };
        host.set(scope, field.into(), value).is_some()
    })
}

/// Record the eligible tick number on the host handle
/// (`__rs2b0t_host.tick`) before any of the tick's JS runs.
fn record_tick(runtime: &mut Runtime, n: u64) {
    set_host_field(runtime, "tick", HostValue::Number(n as f64));
}
fn current_observed_walk_outcome_seq() -> u64 {
    crate::scene::observed::with(|scene| scene.latest().walk_outcome_seq().unwrap_or(0))
}

/// Drops every machine row when the tick loop ends (Stop, script stop).
struct MachinesStop;
impl Drop for MachinesStop {
    fn drop(&mut self) {
        crate::compat::quest_journal::on_stop();
        crate::machine::on_stop();
        script::hunt::on_stop();
    }
}

/// Counts actual Runtime ownership, not merely live JoinHandles.
struct RuntimeLifetime;

impl RuntimeLifetime {
    fn enter() -> Self {
        LIVE_RUNTIMES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self
    }
}

impl Drop for RuntimeLifetime {
    fn drop(&mut self) {
        LIVE_RUNTIMES.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// The channel endpoints and shared cells the isolate thread owns.
pub(super) struct IsolateHost {
    pub(super) cmds: CmdQueue,
    pub(super) out: Sender<ThreadMsg>,
    pub(super) setup: Sender<SetupMessage>,
    pub(super) work_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) walking_ownership: std::sync::Arc<crate::machine::WalkingOwnership>,
    pub(super) compat_journal:
        Option<std::sync::Arc<crate::compat::quest_journal::CompatJournalLease>>,
    pub(super) paint_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) teardown: std::sync::Arc<Mutex<Teardown>>,
    pub(super) frame_interest: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub(super) frame_ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) loc_projection_interest: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) frame_ack_tx: std::sync::mpsc::SyncSender<()>,
    pub(super) terminate_cell: std::sync::Arc<std::sync::OnceLock<v8::IsolateHandle>>,
    pub(super) proof: std::sync::Arc<TeardownProofInner>,
    #[cfg(feature = "memory-profile")]
    pub(super) counters: std::sync::Arc<crate::runtime::memory_profile::Counters>,
}

/// The isolate thread: create the Runtime, wire the module, hand the
/// thread-safe isolate handle back, then run the tick loop.
pub(super) fn isolate_main(load: IsolateLoad, host: IsolateHost) {
    let IsolateLoad {
        js: source,
        card_name,
        checked,
        siblings,
        game_data,
        named_banks,
        wilderness_rules,
        execution,
        local_state,
    } = load;
    let IsolateHost {
        cmds,
        out,
        setup,
        work_generation,
        walking_ownership,
        compat_journal,
        paint_generation,
        teardown,
        frame_interest,
        frame_ready,
        loc_projection_interest,
        frame_ack_tx,
        terminate_cell,
        proof,
        #[cfg(feature = "memory-profile")]
        counters,
    } = host;
    let _loc_projection_reset = LocProjectionInterestReset(loc_projection_interest.clone());
    // The hunt steppers read the posted scene, the selected content and the
    // walk-wait table through `script::hunt`'s lens; lend them this
    // thread's stores before any script hook can run.
    crate::compat::hunt_host::install();
    #[cfg(feature = "memory-profile")]
    let _heap_lifetime = crate::runtime::memory_profile::HeapLifetime(counters.clone());
    #[cfg(feature = "memory-profile")]
    let _current_counters =
        crate::runtime::memory_profile::CurrentCountersScope::enter(counters.clone());
    // Declared before `runtime` so the counter decrements only after the
    // Runtime destructor has completed.
    let _runtime_lifetime: RuntimeLifetime;
    let mut runtime = match Runtime::new(Some(MAX_HEAP)) {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = setup.send(SetupMessage::Ready(Err(format!("js engine init: {e}"))));
            return;
        }
    };
    _runtime_lifetime = RuntimeLifetime::enter();
    let terminate = runtime.isolate().thread_safe_handle();
    let setup_handle = terminate.clone();
    let _ = terminate_cell.set(setup_handle.clone());
    let setup_failed = setup.send(SetupMessage::Interrupt(terminate)).is_err();
    {
        let st = teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned");
        if setup_failed || st.state.is_stopping() {
            setup_handle.terminate_execution();
        }
    }
    // Declared after `runtime`, so a failed wire (whose module code may
    // have started a machine) drops the rows before the isolate.
    let _machines = MachinesStop;
    crate::machine::set_walking_publication(walking_ownership);
    crate::machine::set_execution(execution);
    #[cfg(feature = "memory-profile")]
    counters
        .heap_live
        .store(1, std::sync::atomic::Ordering::Relaxed);
    let carrier_ready = crate::materialize::lineage_v8::install(&mut runtime, execution.is_some())
        .and_then(|()| {
            crate::materialize::lineage_v8::enter_root(&mut runtime, |runtime| {
                crate::materialize::lineage_v8::install_interact_capture(runtime)
            })
        });
    if let Err(e) = carrier_ready {
        let _ = setup.send(SetupMessage::Ready(Err(e)));
        return;
    }
    let wired = crate::materialize::lineage_v8::enter_root(&mut runtime, |runtime| {
        wire_runtime(
            runtime,
            WireInputs {
                source: &source,
                checked,
                siblings: &siblings,
                game_data,
                named_banks,
                wilderness_rules,
                local_state,
                frame_interest: std::sync::Arc::clone(&frame_interest),
                loc_projection_interest,
                card_name: card_name.as_ref(),
            },
        )
    });
    if let Err(e) = wired {
        let _ = setup.send(SetupMessage::Ready(Err(e)));
        crate::runtime::bindings::event_callbacks::clear_all();
        super::super::lifecycle_v8::clear_all(&mut runtime);
        super::super::activity_v8::clear_all(&mut runtime);
        return;
    }
    // The native-event consumer ships only with the compat runner; native and v2 shapes have no
    // events API, so no batch is built. A future v2 `api.on` only has to define the flush global.
    let events_consumed = crate::materialize::lineage_v8::eval::<bool>(
        &mut runtime,
        "typeof globalThis.__rs2b0t_flush_native_events === 'function'",
    )
    .unwrap_or(false);
    let _ =
        crate::materialize::lineage_v8::eval::<serde_json::Value>(&mut runtime, INSTALL_HOST_HOOKS);
    frame_ready.store(true, std::sync::atomic::Ordering::Release);
    let _ = setup.send(SetupMessage::Ready(Ok(())));
    tick_loop(
        runtime,
        TickLoopHost {
            cmds,
            out,
            work_generation,
            compat_journal,
            paint_generation,
            teardown,
            frame_interest,
            frame_ack_tx,
            proof,
            #[cfg(feature = "memory-profile")]
            counters,
        },
        events_consumed,
        matches!(
            checked.shape(),
            LoadShape::CompatDefineBot | LoadShape::CompatClass
        ),
        execution,
    );
}

/// Report a failed script phase under tick `n`; a runtime at its heap limit reports none, and the
/// isolate's stop reports it.
fn tick_error(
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

fn deliver_native_events(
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

/// rs2b0t `ScriptRunner.paintBot` parity: `onPaint` runs only after `onStart` completed and while
/// in game (scene 2, local tile, stats ready) or detached. The host empties stats at logout and
/// session change, so the gate stays closed until the new session's first stat update.
fn compat_may_paint(runner: &Runner) -> bool {
    runner.start_ok
        && crate::scene::observed::with(|scene| {
            let scene = scene.latest();
            match scene.ingame() {
                None => true,
                Some(ingame) => {
                    ingame
                        && scene.scene_state() == Some(2)
                        && scene.here().is_some()
                        && scene.stats().is_some_and(|stats| stats.ready)
                }
            }
        })
}

/// Forward the recorder's frame when it differs from the last, stamped with its session; it crosses
/// as the typed value with no codec round trip or per-reader copy.
fn forward_paint_if_changed(
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    last: &mut Option<std::sync::Arc<script::paint::ScriptPaint>>,
    paint_generation: &std::sync::atomic::AtomicU64,
    mut frame: script::paint::ScriptPaint,
) {
    frame.generation = paint_generation.load(std::sync::atomic::Ordering::Acquire);
    if last.as_deref() == Some(&frame) {
        return;
    }
    let frame = std::sync::Arc::new(frame);
    // Remembered even when it is capped, so an over-cap frame is logged once
    // per change (the wire decoder used to drop it on the host side).
    *last = Some(std::sync::Arc::clone(&frame));
    if let Err(e) = crate::wire::cap_paint(&frame) {
        let _ = out.send(ThreadMsg::TickError {
            tick: n,
            generation,
            message: format!("paint: {e}"),
        });
        return;
    }
    let _ = out.send(ThreadMsg::Paint(frame));
}

/// Drop an unconsumed one-shot so a later paint cannot return a stale id.
fn clear_unconsumed_paint_click(runtime: &mut Runtime) {
    set_host_field(runtime, "paintClick", HostValue::Null);
}

/// What the tick's JS queued on the host handle, read and cleared by one
/// call (`__rs2b0t_take_tick_output`, no user code runs in it).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TickOutput {
    /// Each row read on its own, so no row can cost its siblings or the
    /// wait facts beside them.
    interact: Vec<crate::shim::QueuedRow>,
    /// `typeof` a non-array queue the script left in place of the array.
    queue: Option<String>,
    wait_enqueues: u32,
    wait_settles: u32,
}

/// The tick's taken interact queue and wait facts.
#[derive(Default)]
struct TickRows {
    rows: Vec<crate::shim::MaybeInteractReq>,
    /// `typeof` a non-array queue the script left in place of the array.
    queue: Option<String>,
    enqueued: u32,
    settled: u32,
}

impl TickRows {
    /// Name, under the tick, every row that will not reach the host
    /// because it is malformed — never dropped silently.
    fn log_rejected(&self, out: &Sender<ThreadMsg>, n: u64, generation: u64) {
        if let Some(kind) = &self.queue {
            let _ = out.send(ThreadMsg::TickError {
                tick: n,
                generation,
                message: format!("interact queue: dropped a {kind}, not an array"),
            });
        }
        for row in &self.rows {
            if let crate::shim::MaybeInteractReq::Skip(rejected) = row {
                let _ = out.send(ThreadMsg::TickError {
                    tick: n,
                    generation,
                    message: format!("dropped malformed interact row: {}", rejected.message()),
                });
            }
        }
    }
}

/// Take and clear this tick's shim interact queue, and with `facts` its Execution wait counters; an
/// unreadable queue is logged under the tick.
fn take_tick_output(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    facts: bool,
    teardown: &Mutex<Teardown>,
) -> TickRows {
    match call_interruptible(runtime, teardown, |runtime| {
        runtime.call_global::<TickOutput>("__rs2b0t_take_tick_output", (facts,))
    }) {
        Ok(output) => TickRows {
            rows: output
                .interact
                .into_iter()
                .map(crate::shim::QueuedRow::into_inner)
                .collect(),
            queue: output.queue,
            enqueued: output.wait_enqueues,
            settled: output.wait_settles,
        },
        Err(e) => {
            tick_error(runtime, out, n, generation, format!("interact queue: {e}"));
            TickRows::default()
        }
    }
}

fn append_wait_facts(reqs: &mut Vec<script::interact::InteractReq>, enqueued: u32, settled: u32) {
    for _ in 0..enqueued {
        reqs.push(script::interact::InteractReq::WaitEnqueued);
    }
    for _ in 0..settled {
        reqs.push(script::interact::InteractReq::WaitSettled);
    }
}

fn seat_interact_is_reserved(request: &script::interact::InteractReq) -> bool {
    matches!(
        request,
        script::interact::InteractReq::AbortWalk { .. }
            | script::interact::InteractReq::RunPolicyOverride { .. }
    )
}

fn append_seat_wait_facts(
    rows: &mut Vec<(
        script::interact::InteractReq,
        crate::machine::CapturedLineage,
    )>,
    enqueued: u32,
    settled: u32,
) -> usize {
    let gameplay_rows = rows
        .iter()
        .filter(|(request, _)| !seat_interact_is_reserved(request))
        .count();
    let available = MAX_SEAT_GAMEPLAY_ROWS.saturating_sub(gameplay_rows);
    let enqueue_rows = (enqueued as usize).min(available);
    let settle_rows = (settled as usize).min(available - enqueue_rows);
    rows.reserve(enqueue_rows + settle_rows);
    for _ in 0..enqueue_rows {
        rows.push((
            script::interact::InteractReq::WaitEnqueued,
            crate::machine::CapturedLineage::default(),
        ));
    }
    for _ in 0..settle_rows {
        rows.push((
            script::interact::InteractReq::WaitSettled,
            crate::machine::CapturedLineage::default(),
        ));
    }
    (enqueued as usize)
        .saturating_sub(enqueue_rows)
        .saturating_add((settled as usize).saturating_sub(settle_rows))
}

type EncodedSeatBatch = (Vec<u8>, Vec<script::native::seat_rows::SeatMachineEvent>);

fn encode_seat_batch(
    ipc: &mut crate::wire::IsolateBuf,
    rows: &[(
        script::interact::InteractReq,
        crate::machine::CapturedLineage,
    )],
    dropped: &mut usize,
) -> Result<Option<EncodedSeatBatch>, String> {
    if !crate::machine::has_pending_seat_batch() && rows.is_empty() {
        return Ok(None);
    }
    crate::machine::with_seat_batch(|carry| {
        let Some(carry) = carry else {
            return Ok(None);
        };
        let has_control_work = carry.has_work();
        let starts = carry.starts?;
        let decisions = &carry.decisions;
        let max_rows = MAX_SEAT_RESERVED_ROWS.saturating_add(MAX_SEAT_GAMEPLAY_ROWS);
        let mut requests = Vec::with_capacity(rows.len().min(max_rows));
        let mut walk_releases = [0u64; api::script_contract::MAX_WALK_RELEASES];
        let mut walk_release_count = 0;
        let mut run_policy = false;
        // Controls and releases must precede gameplay in the physical batch.
        for (request, lineage) in rows {
            if !seat_interact_is_reserved(request) {
                continue;
            }
            let keep = match request {
                script::interact::InteractReq::AbortWalk { request_id } => {
                    if walk_releases[..walk_release_count].contains(request_id) {
                        false
                    } else if walk_release_count < walk_releases.len() {
                        walk_releases[walk_release_count] = *request_id;
                        walk_release_count += 1;
                        true
                    } else {
                        *dropped = dropped.saturating_add(1);
                        false
                    }
                }
                script::interact::InteractReq::RunPolicyOverride { .. } if run_policy => false,
                script::interact::InteractReq::RunPolicyOverride { .. } => {
                    run_policy = true;
                    true
                }
                _ => unreachable!("reserved seat row has a non-reserved request"),
            };
            if keep {
                requests.push(crate::wire::SeatInteractRequest {
                    lineage: lineage.lineage,
                    mirror_owner: lineage.mirror_owner,
                    request,
                });
            }
        }

        let mut gameplay_rows = 0;
        for (request, lineage) in rows {
            if seat_interact_is_reserved(request) || lineage.dropped {
                continue;
            }
            if gameplay_rows < MAX_SEAT_GAMEPLAY_ROWS {
                gameplay_rows += 1;
                requests.push(crate::wire::SeatInteractRequest {
                    lineage: lineage.lineage,
                    mirror_owner: lineage.mirror_owner,
                    request,
                });
            } else {
                *dropped = dropped.saturating_add(1);
            }
        }
        if !has_control_work && requests.is_empty() {
            return Ok(None);
        }
        let input = crate::wire::SeatInteractBatchInput {
            consumed_terminal_seq: carry.consumed_terminal_seq,
            starts: &starts,
            decisions,
            cancels: &carry.cancels,
            mirror_revokes: &carry.mirror_revokes,
            reqs: &requests,
        };
        let bytes = ipc.encode_seat_interact_batch(&input)?;
        Ok(Some((bytes, carry.machine_events)))
    })
}

fn take_seat_interact_overflow(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    tick: u64,
    generation: u64,
) -> usize {
    match crate::materialize::lineage_v8::take_interact_overflow(runtime) {
        Ok(dropped) => dropped,
        Err(error) => {
            let _ = out.send(ThreadMsg::TickError {
                tick,
                generation,
                message: format!("interact overflow: {error}"),
            });
            0
        }
    }
}

fn log_seat_interact_drops(out: &Sender<ThreadMsg>, dropped: usize) {
    if dropped > 0 {
        let _ = out.send(ThreadMsg::Log(format!(
            "[rs2b0t] dropped {dropped} over-cap seat interact rows"
        )));
    }
}

/// Run the microtask queue so continuations land in this tick; an unhandled rejection surfaces
/// once and is logged under the tick.
fn run_microtasks(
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
fn checkpoint_error(runtime: &mut Runtime, teardown: &Mutex<Teardown>) -> Option<String> {
    call_interruptible(runtime, teardown, Runtime::checkpoint)
        .err()
        .map(|e| e.to_string())
}

/// What the tick's JS left on the host handle, read by the tick's one
/// after-tick call (`__rs2b0t_after_tick`).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AfterTick {
    /// The recorded error: a throwing onPaint or event callback, a rejected
    /// v2 tick.
    error: Option<String>,
    /// `LoopingBot.log` / `this.log` lines.
    log: Vec<String>,
    paint: PaintRecord,
    /// `None` when user code was not run (a claimed tick).
    ignored_randoms: Option<Vec<String>>,
}

/// The user `Paint.end` record. Read on its own terms: a malformed record
/// is logged without losing the rest of the after-tick read.
struct PaintRecord(Result<Option<script::paint::ScriptPaint>, String>);

impl<'de> serde::Deserialize<'de> for PaintRecord {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self(
            Option::<script::paint::ScriptPaint>::deserialize(d).map_err(|e| e.to_string()),
        ))
    }
}
/// Finish the tick's one paint/readback pass and forward changed host facts; arguments stay
/// borrowed so no aggregate is rebuilt per tick. A runtime that reaches its heap limit publishes
/// nothing and answers `None`, so every output is staged until the last phase.
struct FinishTick<'a> {
    out: &'a Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    run_paint: bool,
    script_paint: bool,
    suppress_user_callbacks: bool,
    /// A stopping run reports no tick error (rs2b0t `ScriptRunner.ts:359-362`).
    quiet: bool,
    teardown: &'a Mutex<Teardown>,
    paint_generation: &'a std::sync::atomic::AtomicU64,
}

fn finish_tick(
    runtime: &mut Runtime,
    tick: FinishTick<'_>,
    last_paint: &mut Option<std::sync::Arc<script::paint::ScriptPaint>>,
    last_ignored: &mut Vec<String>,
) -> Option<String> {
    let FinishTick {
        out,
        n,
        generation,
        run_paint,
        script_paint,
        suppress_user_callbacks,
        quiet,
        teardown,
        paint_generation,
    } = tick;
    let send_tick_error = |message: String| {
        if quiet {
            return;
        }
        let _ = out.send(ThreadMsg::TickError {
            tick: n,
            generation,
            message,
        });
    };
    let mut paint_microtask_error = None;
    if run_paint {
        let _ = call_interruptible(runtime, teardown, |runtime| {
            runtime.call_global::<()>("__rs2b0t_call_on_paint", ())
        });
        paint_microtask_error = checkpoint_error(runtime, teardown);
    }
    if runtime.heap_exhausted() {
        return None;
    }
    let after: Result<AfterTick, JsError> = call_interruptible(runtime, teardown, |runtime| {
        runtime.call_global(
            "__rs2b0t_after_tick",
            (script_paint, !suppress_user_callbacks),
        )
    });
    // V8 can return the value before its microtask checkpoint reaches the heap limit, so the latch
    // decides, not the result.
    if runtime.heap_exhausted() {
        return None;
    }
    let mut after_error = None;
    let mut after_logs = Vec::new();
    let mut paint_eval_error = None;
    let mut ignored_randoms = None;
    let mut after_tick_error = None;
    let mut paint = None;
    match after {
        Ok(after) => {
            after_error = after.error;
            after_logs = after.log;
            match after.paint.0 {
                Ok(user) => paint = Some(user),
                Err(e) if script_paint => paint_eval_error = Some(format!("paint eval: {e}")),
                Err(_) => {}
            }
            ignored_randoms = after.ignored_randoms.filter(|list| list != last_ignored);
        }
        Err(e) => after_tick_error = Some(format!("after tick: {e}")),
    }
    // A compat bot that may not paint yet forwards an empty frame, matching rs2b0t's overlay clear.
    let frame = if script_paint {
        paint.map(script::canvas::compose_paint)
    } else {
        Some(script::paint::ScriptPaint::default())
    };
    let final_microtask_error = if suppress_user_callbacks {
        None
    } else {
        checkpoint_error(runtime, teardown)
    };
    let foreign_diagnostic = crate::materialize::lineage_v8::take_foreign_diagnostic(runtime);
    if runtime.heap_exhausted() {
        return None;
    }
    let stop = requested_stop(runtime);
    let mut script_finish_error = None;
    let mut finish_microtask_error = None;
    if let Some((reason, true)) = &stop {
        let event = crate::scene::events::NativeEvent::ScriptFinish {
            reason: reason.clone(),
        };
        let flushed = super::super::snapshot::dispatch_native_events(runtime, &[event])
            .map_err(|message| format!("script.finish dispatch: {message}"))
            .and_then(|()| {
                call_interruptible(runtime, teardown, |runtime| {
                    runtime.call_global::<()>("__rs2b0t_flush_native_events", ())
                })
                .map_err(|message| format!("script.finish flush: {message}"))
            });
        match flushed {
            Ok(()) => finish_microtask_error = checkpoint_error(runtime, teardown),
            Err(line) => script_finish_error = Some(line),
        }
    }
    // A `script.finish` listener at the heap limit fails the run it was
    // ending: the caller retires the runtime.
    if runtime.heap_exhausted() {
        return None;
    }
    for message in [paint_microtask_error, after_error].into_iter().flatten() {
        send_tick_error(message);
    }
    for line in after_logs {
        let _ = out.send(ThreadMsg::Log(line));
    }
    if let Some(message) = paint_eval_error {
        send_tick_error(message);
    }
    if let Some(list) = ignored_randoms {
        last_ignored.clone_from(&list);
        let _ = out.send(ThreadMsg::IgnoredRandoms(list));
    }
    if let Some(message) = after_tick_error {
        send_tick_error(message);
    }
    if let Some(frame) = frame {
        forward_paint_if_changed(out, n, generation, last_paint, paint_generation, frame);
    }
    if let Some(message) = final_microtask_error {
        send_tick_error(message);
    }
    if foreign_diagnostic {
        let _ = out.send(ThreadMsg::Log(
            "foreign async context encountered; interact ancestry falls back to the active hook or root"
                .to_string(),
        ));
    }
    if let Some(line) = script_finish_error {
        let _ = out.send(ThreadMsg::Log(line));
    }
    if let Some(message) = finish_microtask_error {
        send_tick_error(message);
    }
    stop.map(|(reason, _)| reason)
}

/// Read stop reason and whether AbstractBot.requestFinish requested the
/// stop. ScriptRunner.stop shares the stop flag but does not emit script.finish.
fn requested_stop(runtime: &mut Runtime) -> Option<(String, bool)> {
    let requested = crate::materialize::lineage_v8::enter_root(runtime, |runtime| {
        crate::runtime::v8_runtime::scope!(scope, runtime);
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
        let request_finish = key_string(scope, "requestFinishRequested")
            .ok()
            .and_then(|key| host.get(scope, key.into()))
            .is_some_and(|requested| requested.boolean_value(scope));
        Some((bounded_stop_reason(reason), request_finish))
    })?;
    // Isolates may be reused for another Load after a clean stop.
    let _ = set_host_field(runtime, "requestFinishRequested", HostValue::Null);
    Some(requested)
}

/// The settle promise of a compat method invoker or a v1 native tick: it
/// fulfils `null` on success or the error text, and never rejects.
type Settle = HeldPromise;

/// Record whether this V8 call consumed the active `TerminateExecution`; a no-op entry succeeds only
/// when it did. A termination fired after the call returned is consumed there, leaving this uncut.
fn call_interruptible<T, E>(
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
fn execution_halted(
    heap: &crate::runtime::v8_runtime::HeapLatch,
    teardown: &Mutex<Teardown>,
) -> bool {
    heap.exhausted() || machines_halted(teardown)
}

struct PendingLifecycle {
    promise: Settle,
}

/// Rust-owned single-flight for non-v2 shapes: compat `onStart` runs once and gates `loop()`, which
/// is never re-entered while pending. Only the runner's own promise holds it, not parked waits.
struct Runner {
    phase: Phase,
    /// `onStart` settled successfully — rs2b0t `ScriptRunner.startupComplete`
    /// (`ScriptRunner.ts:220`). Native shapes have no onStart: always set.
    start_ok: bool,
    /// The run is stopping: rs2b0t ends the loop it aborted without an error
    /// (`ScriptRunner.ts:359-362`).
    quiet: bool,
}

enum Phase {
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
    fn new(compat: bool) -> Self {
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
    fn in_flight(&self) -> bool {
        matches!(self.phase, Phase::Starting(_) | Phase::Running(_))
    }

    /// `onStart` has settled, so its subscriptions exist.
    fn started(&self) -> bool {
        matches!(self.phase, Phase::Idle | Phase::Running(_))
    }

    /// Observe the in-flight promise; on settle logs its error and goes idle. `true` when a
    /// `loop()`/tick fulfilled cleanly.
    fn poll(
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
        self.phase = if err.is_some() && !is_loop {
            Phase::StartFailed
        } else {
            Phase::Idle
        };
        self.start_ok |= !is_loop && err.is_none();
        if !is_loop && err.is_none() {
            crate::runtime::recovery_hints_v8::startup_complete();
        }
        match err {
            Some(e) => {
                if !self.quiet {
                    let _ = out.send(ThreadMsg::TickError {
                        tick: n,
                        generation,
                        message: e,
                    });
                }
                false
            }
            None => is_loop,
        }
    }
}

/// Report the cut of a tick, frame or recovery eval. A runtime at its heap
/// limit reports none: it is retired, and a cut would recreate it.
fn report_interrupted_execution(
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
        ExecutionInterrupt::NoDeadline(super::teardown::DeadlineRefusal::Capacity) => {
            "execution interrupted: JS deadline supervisor is at capacity"
        }
        ExecutionInterrupt::NoDeadline(super::teardown::DeadlineRefusal::Stopped) => {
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

fn arm_execution_watchdog(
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
fn report_interrupted_lifecycle_hook(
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

fn fire_compat_lifecycle_hook(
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

fn fire_tick_listeners(runtime: &mut Runtime, teardown: &Mutex<Teardown>) {
    let _ = call_interruptible(runtime, teardown, |runtime| {
        crate::runtime::bindings::event_callbacks::emit_no_args(
            runtime,
            crate::runtime::bindings::event_callbacks::BOT_TICK_EVENT,
        )
        .map_err(JsError::Host)?;
        runtime.checkpoint()
    });
}

fn fire_frame_listeners(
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
struct TickPhases<'a> {
    n: u64,
    generation: u64,
    compat: bool,
    events_consumed: bool,
    out: &'a Sender<ThreadMsg>,
    teardown: &'a Mutex<Teardown>,
}

fn run_tick_phases(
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

/// Full ticks a stopping run may take before it retires anyway. A `finally` block's native bank
/// transfer ends within its observed-tick bound (`bank/ops.rs` `TRANSFER_OBSERVED_TICK_LIMIT`);
/// one more tick admits its start and one forwards what the settled loop queued.
const CLEAN_STOP_TICK_LIMIT: u64 = script::bank::ops::TRANSFER_OBSERVED_TICK_LIMIT + 2;

/// A script's own stop in progress (rs2b0t `ScriptRunner.stop`, `ScriptRunner.ts:275-294`): the
/// run is `stopping`, its waits reject, and it retires once the loop in flight settles.
struct CleanStop {
    /// The stop reason the tick loop read; `None` until the requesting tick finishes.
    reason: Option<String>,
    /// The run's waits were rejected and its microtasks drained.
    drained: bool,
    /// Full ticks dispatched since the stop.
    ticks: u64,
}

impl CleanStop {
    fn new(reason: Option<String>) -> Self {
        Self {
            reason,
            drained: false,
            ticks: 0,
        }
    }
}

/// A tick read the script's stop request (rs2b0t `ScriptRunner.stop`): from now on the run is
/// stopping, and the first reason is the one its receipt reports.
fn note_clean_stop(clean_stop: &mut Option<CleanStop>, runner: &mut Runner, reason: String) {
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
fn run_clean_stop_phases(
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
            runtime.call_global::<()>(super::super::lifecycle_v8::CLEAN_STOP_DRAIN, ())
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
fn eval_recovery_anchor(runtime: &mut Runtime) -> Option<(i32, i32, i32)> {
    let value: Result<Option<Vec<i32>>, JsError> = crate::materialize::lineage_v8::eval(
        runtime,
        r#"(() => {
                try {
                    const inst = globalThis.__rs_bot;
                    if (!inst || typeof inst.recoveryAnchor !== 'function') return null;
                    const a = inst.recoveryAnchor();
                    if (!a || typeof a !== 'object' || Array.isArray(a)) return null;
                    const x = a.x, z = a.z, level = a.level;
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
const INSTALL_HOST_HOOKS: &str = r#"void (globalThis.__rs2b0t_invoke_on_stop = function () {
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

const STOP_REASON_MAX_BYTES: usize = 256;

/// ScriptRunner.stop's reason, cut to [`STOP_REASON_MAX_BYTES`] on a char
/// boundary.
fn bounded_stop_reason(mut reason: String) -> String {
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
fn stop_on_script_request(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    reason: String,
    teardown: &std::sync::Arc<Mutex<Teardown>>,
    proof: &std::sync::Arc<TeardownProofInner>,
) {
    let _ = out.send(ThreadMsg::ScriptStopped(ScriptStopReceipt {
        tick: n,
        reason,
        failure: None,
    }));
    let _ = out.send(ThreadMsg::Completed {
        tick: n,
        generation,
        successful: false,
        report_errors: true,
    });
    let _ = out.send(ThreadMsg::Log(format!(
        "script requested stop on tick {n}; isolate stopping"
    )));
    teardown_once(runtime, out, true, teardown, proof);
}

/// The failure code of a run that V8 ended at its heap limit.
const HEAP_LIMIT_FAILURE: &str = "js-memory";

/// The heap limit is final: the runtime admits no entry again, reports nothing it queued, runs no
/// `onStop`, and the caller breaks.
fn stop_on_heap_exhaustion(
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

/// One queued command seen by a slow tick's stale-skip; per-tick posts keep the window open, and
/// any operator command ends it as a fresh dispatch.
fn extends_stale_window(cmd: &IsolateCmd, generation: u64, latest: &mut u64) -> bool {
    match cmd {
        IsolateCmd::Tick {
            tick,
            generation: g,
            mode,
            ..
        } => {
            // A queued seat page keeps the window open and raises nothing; the skip never drops it.
            if *g == generation && !matches!(mode, TickMode::SeatPage { .. }) {
                *latest = (*latest).max(*tick);
            }
            true
        }
        IsolateCmd::Snapshot(_) | IsolateCmd::Settings(_) | IsolateCmd::Loadouts(_) => true,
        _ => false,
    }
}

/// Apply `frozen` to the script's work when it differs from the freeze in
/// force (`applied`): operator Pause and a reconnect's hold share it.
fn sync_work_freeze(applied: &mut bool, frozen: bool) {
    if *applied == frozen {
        return;
    }
    *applied = frozen;
    if frozen {
        crate::compat::periodic_bank::on_pause();
        crate::compat::cake_stall::on_pause();
        crate::scene::walk_wait::on_pause();
        crate::scene::inspect_wait::on_pause();
        crate::machine::on_pause();
        script::hunt::fight::on_pause();
        script::hunt::lair::on_pause();
        script::hunt::leave::on_pause();
        script::hunt::key::on_pause();
        script::hunt::cell::on_pause();
        script::hunt::bank::on_pause();
        crate::compat::quest_journal::on_pause();
        crate::compat::clue::on_pause();
    } else {
        crate::compat::periodic_bank::on_resume();
        crate::compat::cake_stall::on_resume();
        crate::scene::walk_wait::on_resume();
        crate::scene::inspect_wait::on_resume();
        crate::machine::on_resume();
        script::hunt::fight::on_resume();
        script::hunt::lair::on_resume();
        script::hunt::leave::on_resume();
        script::hunt::key::on_resume();
        script::hunt::cell::on_resume();
        script::hunt::bank::on_resume();
        crate::compat::quest_journal::on_resume();
        crate::compat::clue::on_resume();
    }
    // Frozen `ScriptContext.resume` shifts parked waits by the paused span
    // (`ScriptContext.ts:101-117`).
    crate::runtime::wait_clock::set_paused(frozen, Instant::now());
}

/// One broker delivery held for the script's next tick.
enum ChannelEvent {
    Message {
        channel_id: u64,
        data: serde_json::Value,
        sender: String,
    },
    Refused {
        channel_id: u64,
        message: String,
    },
}

/// The most deliveries held for one tick; the oldest drops first.
const CHANNEL_EVENTS_MAX: usize = 64;

/// The tick loop: commands serialize on this thread, ticks run with a time budget, slow ticks are
/// logged with stale queued ticks skipped, and errors never kill the isolate. `events_consumed` is
/// false for native shapes, which build no event batch. After a slow tick the stale-skip drains
/// commands in order up to the window end and drops that generation's ticks; the window runs past
/// snapshots, since the host posts one before every tick.
struct TickLoopHost {
    cmds: CmdQueue,
    out: Sender<ThreadMsg>,
    work_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    compat_journal: Option<std::sync::Arc<crate::compat::quest_journal::CompatJournalLease>>,
    paint_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    teardown: std::sync::Arc<Mutex<Teardown>>,
    frame_interest: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    frame_ack_tx: std::sync::mpsc::SyncSender<()>,
    proof: std::sync::Arc<TeardownProofInner>,
    #[cfg(feature = "memory-profile")]
    counters: std::sync::Arc<crate::runtime::memory_profile::Counters>,
}

fn tick_loop(
    mut runtime: Runtime,
    host: TickLoopHost,
    events_consumed: bool,
    compat: bool,
    mut execution: Option<api::identity::ExecutionId>,
) {
    let TickLoopHost {
        cmds,
        out,
        work_generation,
        compat_journal,
        paint_generation,
        teardown,
        frame_interest,
        frame_ack_tx,
        proof,
        #[cfg(feature = "memory-profile")]
        counters,
    } = host;
    let _finish = TickLoopFinish(proof.clone());
    // Locals drop before the `runtime` parameter: machine rows (and any
    // V8 handles they hold) never outlive the isolate.
    let _machines = MachinesStop;
    if let Some(lease) = compat_journal.as_ref() {
        crate::compat::quest_journal::bind_compat_runtime(lease.clone());
    }
    #[cfg(feature = "memory-profile")]
    let mut last_heap_sample = None::<Instant>;
    let mut paused = false;
    // A reconnect holds the script's work until the relogged session's first tick; it and Pause
    // each freeze that work, and `work_frozen` is the freeze last applied.
    let mut session_held = false;
    let mut work_frozen = false;
    // Execution waits parked, as this thread's tick batches counted them; a session boundary
    // restates the host's zeroed count.
    let mut parked_waits: u32 = 0;
    let mut pending: VecDeque<IsolateCmd> = VecDeque::new();
    // Host-owned hold gate, set from the posted snapshot, never from a JS-writable value.
    let mut host_hold = false;
    let mut event_producer = crate::scene::events::NativeEventProducer::new();
    // One reusable encode buffer for interact batches; paint frames cross typed, not encoded.
    let mut ipc = crate::wire::IsolateBuf::new();
    let mut last_forwarded_paint: Option<std::sync::Arc<script::paint::ScriptPaint>> = None;
    // The ignore list last forwarded; the host starts from the same empty
    // list, so a bot without one never sends it.
    let mut last_ignored_randoms: Vec<String> = Vec::new();
    let mut mouse_gestures = MouseGestureIdentities::default();
    // Broker deliveries held for the next tick, oldest first.
    let mut channel_events: VecDeque<ChannelEvent> = VecDeque::new();
    let mut runner = Runner::new(compat);
    // The script's own stop, until the run retires.
    let mut clean_stop: Option<CleanStop> = None;
    // The last tick that entered V8, for a stop no tick reports itself.
    let mut last_tick = 0;
    let heap_latch = runtime.heap_latch();
    loop {
        // Whatever command reached the heap limit has returned. No other
        // command runs on this runtime.
        if heap_latch.exhausted() {
            stop_on_heap_exhaustion(&mut runtime, &out, last_tick, &teardown, &proof);
            break;
        }
        #[cfg(feature = "memory-profile")]
        if last_heap_sample.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            use std::sync::atomic::Ordering::Relaxed;
            let heap = runtime.isolate().get_heap_statistics();
            counters
                .heap_used
                .store(heap.used_heap_size() as u64, Relaxed);
            counters
                .heap_total
                .store(heap.total_heap_size() as u64, Relaxed);
            counters.heap_updated_ms.store(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64,
                Relaxed,
            );
            counters.heap_samples.fetch_add(1, Relaxed);
            last_heap_sample = Some(Instant::now());
        }
        let Some(cmd) = pending.pop_front().or_else(|| cmds.recv()) else {
            break;
        };
        match cmd {
            IsolateCmd::Snapshot(bytes) => {
                // Decode the posted FlatBuffer once into the scene and the JS shim object; a
                // malformed blob is logged, never fatal.
                match crate::wire::Snapshot::from_bytes(&bytes.bytes) {
                    Ok(snap) => {
                        // A native terminal may share this snapshot with its family's final page;
                        // make the page visible before the seat settles the promise.
                        crate::scene::observed::apply(&snap);
                        if let Err(error) = crate::machine::on_snapshot(&snap) {
                            let _ = out.send(ThreadMsg::Log(format!("seat page: {error}")));
                        }
                        crate::materialize::reach_query::apply(&snap);
                        crate::scene::walk_wait::on_snapshot(&snap);
                        crate::scene::inspect_wait::on_snapshot(&snap);
                        if let Some((seq, inspect_generation)) =
                            crate::scene::inspect_wait::take_pending_ack()
                        {
                            let generation =
                                work_generation.load(std::sync::atomic::Ordering::Acquire);
                            let req = script::interact::InteractReq::InspectAck {
                                seq,
                                generation: inspect_generation,
                            };
                            if execution.is_some() {
                                let rows = [(req, crate::machine::CapturedLineage::default())];
                                let mut dropped = 0;
                                match encode_seat_batch(&mut ipc, &rows, &mut dropped) {
                                    Ok(Some((bytes, machine_events))) => {
                                        let _ = out.send(ThreadMsg::SeatBatch {
                                            bytes,
                                            generation,
                                            observed_walk_outcome_seq:
                                                current_observed_walk_outcome_seq(),
                                            machine_events,
                                        });
                                    }
                                    Ok(None) => {}
                                    Err(error) => {
                                        let _ = out.send(ThreadMsg::Log(format!(
                                            "seat interact: {error}"
                                        )));
                                    }
                                }
                                log_seat_interact_drops(&out, dropped);
                            } else {
                                let _ = out.send(ThreadMsg::Interact {
                                    bytes: ipc.encode_interact_batch(&[req]),
                                    generation,
                                    observed_walk_outcome_seq: current_observed_walk_outcome_seq(),
                                });
                            }
                        }
                        crate::compat::reach::on_snapshot(&snap);
                        if snap.has_hold() {
                            host_hold = snap.hold();
                            crate::compat::periodic_bank::on_hold(host_hold);
                            crate::compat::cake_stall::on_hold(host_hold);
                            crate::scene::walk_wait::on_hold(host_hold);
                            crate::scene::inspect_wait::on_hold(host_hold);
                            crate::machine::on_hold(host_hold);
                            script::hunt::fight::on_hold(host_hold);
                            script::hunt::lair::on_hold(host_hold);
                            script::hunt::leave::on_hold(host_hold);
                            script::hunt::key::on_hold(host_hold);
                            script::hunt::cell::on_hold(host_hold);
                            script::hunt::bank::on_hold(host_hold);
                            crate::compat::quest_journal::on_hold(host_hold);
                            crate::compat::clue::on_hold(host_hold);
                        }
                        if let Err(e) = materialize_snapshot(&mut runtime, &snap, host_hold) {
                            let _ = out.send(ThreadMsg::Log(format!("snapshot: {e}")));
                        } else {
                            if snap.has_chat_lines() {
                                if let Err(e) =
                                    crate::materialize::chatbox_v8::ingest_posted(&mut runtime)
                                {
                                    let _ =
                                        out.send(ThreadMsg::Log(format!("chatbox snapshot: {e}")));
                                }
                            }
                            if events_consumed {
                                let observed = event_producer.observe(&snap);
                                if let Some(diag) = observed.diagnostic {
                                    let _ = out.send(ThreadMsg::Log(diag));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let _ = out.send(ThreadMsg::Log(format!("snapshot: {e}")));
                    }
                }
            }
            IsolateCmd::Channel(bytes) => match crate::wire::decode_interact_batch(&bytes) {
                Ok(rows) => {
                    for row in rows {
                        let event = match row {
                            script::interact::InteractReq::ChannelMessage {
                                channel_id,
                                sender,
                                data,
                                ..
                            } => match script::channel::decode(&data) {
                                Ok(data) => ChannelEvent::Message {
                                    channel_id,
                                    data,
                                    sender,
                                },
                                Err(error) => {
                                    let _ = out.send(ThreadMsg::Log(format!(
                                        "BroadcastChannel delivery: {error}"
                                    )));
                                    continue;
                                }
                            },
                            script::interact::InteractReq::ChannelStatus {
                                channel_id,
                                message,
                            } => ChannelEvent::Refused {
                                channel_id,
                                message,
                            },
                            _ => {
                                let _ = out.send(ThreadMsg::Log(
                                    "BroadcastChannel delivery contained an outbound row".into(),
                                ));
                                continue;
                            }
                        };
                        if channel_events.len() == CHANNEL_EVENTS_MAX {
                            channel_events.pop_front();
                            let _ = out.send(ThreadMsg::Log(
                                "[rs2b0t] BroadcastChannel delivery queue overflow".into(),
                            ));
                        }
                        channel_events.push_back(event);
                    }
                }
                Err(error) => {
                    let _ = out.send(ThreadMsg::Log(format!(
                        "BroadcastChannel delivery batch: {error}"
                    )));
                }
            },
            IsolateCmd::Loadouts(rows) => crate::materialize::loadout_v8::post(rows),
            IsolateCmd::RecoveryHints(hints) => crate::runtime::recovery_hints_v8::post(hints),
            IsolateCmd::WorldMembers(world) => {
                crate::scene::selected_data::set_world_members(world)
            }
            IsolateCmd::Settings(bag) => {
                if let Err(e) = materialize_settings_bag(&mut runtime, &bag) {
                    let _ = out.send(ThreadMsg::Log(format!("settings: {e}")));
                }
            }
            IsolateCmd::Tick {
                tick: n,
                generation,
                input_identity,
                evidence_sequence,
                mode,
            } => {
                let wait_only = mode != TickMode::Full;
                let seat_page = match mode {
                    TickMode::SeatPage { release_floor } => Some(release_floor),
                    TickMode::Full | TickMode::WaitOnly => None,
                };
                if !wait_only
                    && session_held
                    && generation == work_generation.load(std::sync::atomic::Ordering::Acquire)
                {
                    // The relogged session's first tick: frozen AutoRelogin resumes the script at
                    // ingame on scene 2.
                    session_held = false;
                    crate::machine::on_session_hold(false);
                    sync_work_freeze(&mut work_frozen, paused);
                }
                if paused
                    || (wait_only && (session_held || host_hold))
                    || generation != work_generation.load(std::sync::atomic::Ordering::Acquire)
                {
                    let _ = out.send(ThreadMsg::InFlightDone {
                        generation,
                        tick: n,
                    });
                    continue;
                }
                if !wait_only {
                    // A stop the script asked for between ticks, from a probe or the overlay.
                    if clean_stop.is_none()
                        && super::super::lifecycle_v8::clean_stop_requested(&mut runtime)
                    {
                        runner.quiet = true;
                        clean_stop = Some(CleanStop::new(None));
                    }
                    if let Some(clean) = clean_stop.as_mut() {
                        clean.ticks += 1;
                        // A seat page may have settled the loop's last wait since the last poll.
                        runner.poll(&mut runtime, &out, n, generation);
                        // rs2b0t `finishStop` once no loop is in flight. A tick has passed since
                        // the run's last output, so the host has taken that batch.
                        let settled = clean.reason.is_some()
                            && !runner.in_flight()
                            && (clean.drained || parked_waits == 0);
                        if settled || clean.ticks > CLEAN_STOP_TICK_LIMIT {
                            let reason = clean.reason.take().unwrap_or_default();
                            stop_on_script_request(
                                &mut runtime,
                                &out,
                                n,
                                generation,
                                reason,
                                &teardown,
                                &proof,
                            );
                            break;
                        }
                    }
                }
                // Pause intent and execution entry share a lock: either Pause terminates this active
                // eval or the queued tick never enters V8.
                if !begin_interruptible_execution(&teardown, n, generation, Instant::now()) {
                    let _ = out.send(ThreadMsg::Completed {
                        tick: n,
                        generation,
                        successful: false,
                        report_errors: false,
                    });
                    continue;
                }
                #[cfg(feature = "test-hooks")]
                if seat_page.is_some() {
                    if let Ok(mut state) = teardown.lock() {
                        state.executed_seat_pages += 1;
                    }
                }
                last_tick = n;
                let start = Instant::now();
                let walk_outcome_seq_at_tick = current_observed_walk_outcome_seq();
                // Every shape records the tick first, so machine callbacks,
                // listeners and waits all see this tick's number.
                if !wait_only {
                    record_tick(&mut runtime, n);
                }
                // Broker deliveries held since the last tick run in this bounded execution, one call
                // each, before gameplay reads peers.
                if !wait_only && clean_stop.is_none() {
                    for event in channel_events.drain(..) {
                        let _ =
                            call_interruptible(&mut runtime, &teardown, |runtime| match &event {
                                ChannelEvent::Message {
                                    channel_id,
                                    data,
                                    sender,
                                } => runtime.call_global::<()>(
                                    "__rs2b0t_channel_deliver",
                                    (channel_id, data, sender),
                                ),
                                ChannelEvent::Refused {
                                    channel_id,
                                    message,
                                } => {
                                    let _ = out.send(ThreadMsg::Log(format!(
                                        "[rs2b0t] BroadcastChannel refused: {message}"
                                    )));
                                    runtime.call_global::<()>(
                                        "__rs2b0t_channel_refused",
                                        (channel_id, message),
                                    )
                                }
                            });
                    }
                }
                if !wait_only && clean_stop.is_none() && !execution_halted(&heap_latch, &teardown) {
                    // Frozen producers emit `tick` with `{ tick }`
                    // (`producers.ts:58`).
                    let events = serde_json::json!([{ "type": "tick", "payload": { "tick": n } }]);
                    let _ = call_interruptible(&mut runtime, &teardown, |runtime| {
                        // One argument: the event batch.
                        runtime.call_global::<()>("__rs2b0t_dispatch_native_events", (events,))
                    });
                }
                // A seat page dispatch runs no script phase: it neither
                // samples the interrupt flag nor moves the tick's event signal.
                if seat_page.is_none() {
                    let script_interrupt = if execution_halted(&heap_latch, &teardown) {
                        false
                    } else {
                        call_interruptible(&mut runtime, &teardown, |runtime| {
                            runtime.call_global::<bool>("__rs2b0t_interrupt_pending", ())
                        })
                        .unwrap_or(false)
                    };
                    crate::scene::event_signal::set(script_interrupt);
                }
                // Normal ticks step every machine; snapshot-only dispatch rechecks opted-in rows
                // without advancing waits; a seat page steps only changed rows.
                let mut stepped = crate::machine::SteppedRows::default();
                if !execution_halted(&heap_latch, &teardown) {
                    let _ = call_interruptible(&mut runtime, &teardown, |runtime| {
                        if seat_page.is_some() {
                            stepped = crate::materialize::machine_v8::seat_step(runtime, &|| {
                                execution_halted(&heap_latch, &teardown)
                            });
                        } else if wait_only {
                            crate::materialize::machine_v8::snapshot_step(
                                runtime,
                                n,
                                evidence_sequence,
                                &|| execution_halted(&heap_latch, &teardown),
                            );
                        } else {
                            crate::materialize::machine_v8::step(runtime, &|| {
                                execution_halted(&heap_latch, &teardown)
                            });
                        }
                        Ok::<(), JsError>(())
                    });
                }
                // The heap limit ends the tick and the run. The tick reports
                // nothing, not even its completion.
                if heap_latch.exhausted() {
                    stop_on_heap_exhaustion(&mut runtime, &out, n, &teardown, &proof);
                    break;
                }
                // A machine callback may absorb an interrupt; finish and cancel under the execution
                // lock before returning, so it cannot leak into Resume or onStop.
                if machines_halted(&teardown) {
                    let interrupt = finish_interruptible_execution(&mut runtime, &teardown);
                    report_interrupted_execution(&runtime, interrupt, &out, n, generation);
                    let _ = out.send(ThreadMsg::Completed {
                        tick: n,
                        generation,
                        successful: false,
                        report_errors: true,
                    });
                    continue;
                }
                if !wait_only && events_consumed {
                    let observed = event_producer.take_eligible();
                    if let Some(diag) = observed.diagnostic {
                        let _ = out.send(ThreadMsg::Log(diag));
                    }
                    // A machine callback may have absorbed join's terminate.
                    if clean_stop.is_none() && !execution_halted(&heap_latch, &teardown) {
                        deliver_native_events(
                            &mut runtime,
                            &observed.events,
                            &out,
                            n,
                            generation,
                            &teardown,
                        );
                    }
                }
                // Guardian hold skips `loop()` and parked-cond resolution (time waits too); `onPaint`
                // still runs so status rows keep updating.
                if host_hold {
                    // Paint-only held tick: one paint pass using the global `__rs_bot`; run no more
                    // user JS if execution was claimed.
                    let halted = execution_halted(&heap_latch, &teardown);
                    // A stopping run paints nothing (rs2b0t `paintBot`, `ScriptRunner.ts:142-152`).
                    let script_paint =
                        clean_stop.is_none() && (!compat || compat_may_paint(&runner));
                    if script_paint && !halted {
                        let _ = call_interruptible(&mut runtime, &teardown, |runtime| {
                            runtime.call_global::<()>("__rs2b0t_call_on_paint", ())
                        });
                        run_microtasks(&mut runtime, &out, n, generation, &teardown);
                    }
                    if events_consumed && runner.started() && clean_stop.is_none() && !halted {
                        let _ = call_interruptible(&mut runtime, &teardown, |runtime| {
                            runtime.call_global::<()>("__rs2b0t_flush_native_events", ())
                        });
                    }
                    if !halted {
                        run_microtasks(&mut runtime, &out, n, generation, &teardown);
                    }
                    // The heap limit ends the tick and the run.
                    if heap_latch.exhausted() {
                        stop_on_heap_exhaustion(&mut runtime, &out, n, &teardown, &proof);
                        break;
                    }
                    // The owner seat drops held gameplay, but execution stays owned through paint so
                    // a late terminate cannot leak into Resume.
                    let output = take_tick_output(
                        &mut runtime,
                        &out,
                        n,
                        generation,
                        execution.is_some(),
                        &teardown,
                    );
                    output.log_rejected(&out, n, generation);
                    if execution.is_some() {
                        parked_waits = parked_waits
                            .saturating_add(output.enqueued)
                            .saturating_sub(output.settled);
                    }
                    let (lineages, mut dropped) = if execution.is_some() {
                        let lineages = match crate::materialize::lineage_v8::take_interact_lineages(
                            &mut runtime,
                        ) {
                            Ok(lineages) => lineages,
                            Err(error) => {
                                let _ = out.send(ThreadMsg::TickError {
                                    tick: n,
                                    generation,
                                    message: format!("interact lineage: {error}"),
                                });
                                Vec::new()
                            }
                        };
                        (
                            lineages,
                            take_seat_interact_overflow(&mut runtime, &out, n, generation),
                        )
                    } else {
                        crate::materialize::lineage_v8::clear_interact_lineages(&mut runtime);
                        crate::machine::drop_ops();
                        (Vec::new(), 0)
                    };
                    let stop = finish_tick(
                        &mut runtime,
                        FinishTick {
                            out: &out,
                            n,
                            generation,
                            run_paint: false,
                            script_paint,
                            suppress_user_callbacks: execution_halted(&heap_latch, &teardown)
                                || clean_stop.is_some(),
                            quiet: clean_stop.is_some(),
                            teardown: &teardown,
                            paint_generation: &paint_generation,
                        },
                        &mut last_forwarded_paint,
                        &mut last_ignored_randoms,
                    );
                    // A tick capped in `finish_tick` polls no held work.
                    if heap_latch.exhausted() {
                        stop_on_heap_exhaustion(&mut runtime, &out, n, &teardown, &proof);
                        break;
                    }
                    // Work that fulfils under hold is still scheduler progress; the owner seat drops
                    // gameplay but keeps lifecycle/releases.
                    let mut seat_rows = None;
                    let mut legacy_lifecycle = None;
                    if execution.is_some() {
                        let mut rows =
                            match crate::machine::merge_ops_with_lineage(output.rows, lineages) {
                                Ok(rows) => rows,
                                Err(error) => {
                                    crate::machine::drop_ops();
                                    let _ = out.send(ThreadMsg::TickError {
                                        tick: n,
                                        generation,
                                        message: format!("interact lineage: {error}"),
                                    });
                                    Vec::new()
                                }
                            };
                        if runner.poll(&mut runtime, &out, n, generation) && compat {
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
                            input_identity,
                            &mut mouse_gestures,
                        );
                        crate::scene::inspect_wait::filter_public_inspect_wire(
                            &mut rows,
                            |(req, _)| req,
                        );
                        dropped = dropped.saturating_add(append_seat_wait_facts(
                            &mut rows,
                            output.enqueued,
                            output.settled,
                        ));
                        seat_rows = Some(rows);
                    } else {
                        let mut lifecycle: Vec<script::interact::InteractReq> = Vec::new();
                        if runner.poll(&mut runtime, &out, n, generation) && compat {
                            lifecycle.push(script::interact::InteractReq::LoopSettled);
                        }
                        if let Some(policy) = crate::materialize::run_policy_v8::take_pending() {
                            lifecycle.push(policy);
                        }
                        legacy_lifecycle = Some(lifecycle);
                    }
                    // Polling held work was the tick's last script phase; a heap limit there forwards
                    // nothing and ends the run.
                    if heap_latch.exhausted() {
                        stop_on_heap_exhaustion(&mut runtime, &out, n, &teardown, &proof);
                        break;
                    }
                    let interrupt = finish_interruptible_execution(&mut runtime, &teardown);
                    report_interrupted_execution(&runtime, interrupt, &out, n, generation);
                    if let Some(rows) = seat_rows {
                        match encode_seat_batch(&mut ipc, &rows, &mut dropped) {
                            Ok(Some((bytes, machine_events))) => {
                                let _ = out.send(ThreadMsg::SeatBatch {
                                    bytes,
                                    generation,
                                    observed_walk_outcome_seq: walk_outcome_seq_at_tick,
                                    machine_events,
                                });
                            }
                            Ok(None) => {}
                            Err(error) => {
                                let _ = out.send(ThreadMsg::TickError {
                                    tick: n,
                                    generation,
                                    message: format!("seat interact: {error}"),
                                });
                            }
                        }
                        log_seat_interact_drops(&out, dropped);
                    }
                    if let Some(lifecycle) = legacy_lifecycle {
                        if !lifecycle.is_empty() {
                            let _ = out.send(ThreadMsg::Interact {
                                bytes: ipc.encode_interact_batch(&lifecycle),
                                generation,
                                observed_walk_outcome_seq: walk_outcome_seq_at_tick,
                            });
                        }
                    }
                    if let Some(reason) = stop {
                        note_clean_stop(&mut clean_stop, &mut runner, reason);
                    }
                    let _ = out.send(ThreadMsg::Completed {
                        tick: n,
                        generation,
                        // A guardian-held frame painted but did not run the
                        // script loop, so it cannot clear an active error.
                        successful: false,
                        report_errors: true,
                    });
                    continue;
                }
                // Rust owns the tick phases and single-flight: every shape settles due Execution waits,
                // v2 keeps its JS-flagged single-flight, and other shapes use the Rust `Runner`.
                let mut loop_settled = false;
                let mut iteration_completed = false;
                let mut result: Result<(), JsError> = if execution_halted(&heap_latch, &teardown) {
                    // A callback or operator action claimed this execution:
                    // no later user phase may start through that boundary.
                    Ok(())
                } else if seat_page.is_some() {
                    // No pump, listener, loop or runner: the page's rows only.
                    Ok(())
                } else if wait_only {
                    call_interruptible(&mut runtime, &teardown, |runtime| {
                        runtime.call_global::<()>("__rs2b0t_pump", (n,))
                    })
                } else if let Some(clean) = clean_stop.as_mut() {
                    run_clean_stop_phases(
                        &mut runtime,
                        &mut runner,
                        TickPhases {
                            n,
                            generation,
                            compat,
                            events_consumed,
                            out: &out,
                            teardown: &teardown,
                        },
                        clean,
                        &mut loop_settled,
                        &mut iteration_completed,
                    )
                } else {
                    run_tick_phases(
                        &mut runtime,
                        &mut runner,
                        TickPhases {
                            n,
                            generation,
                            compat,
                            events_consumed,
                            out: &out,
                            teardown: &teardown,
                        },
                        &mut loop_settled,
                        &mut iteration_completed,
                    )
                };
                // Keep execution ownership through remaining V8 phases; Pause/watchdog and this
                // thread's cancel serialize on the teardown mutex.
                if !execution_halted(&heap_latch, &teardown) {
                    let drained = call_interruptible(&mut runtime, &teardown, Runtime::checkpoint);
                    if result.is_ok() {
                        result = drained;
                    }
                }
                // A machine callback whose promise the pump settled resumes its row in this tick.
                if !execution_halted(&heap_latch, &teardown) {
                    let _ = call_interruptible(&mut runtime, &teardown, |runtime| {
                        if seat_page.is_some() {
                            crate::materialize::machine_v8::resume_callbacks_seat(
                                runtime,
                                &stepped,
                                &|| execution_halted(&heap_latch, &teardown),
                            );
                        } else {
                            crate::materialize::machine_v8::resume_callbacks(runtime, &|| {
                                execution_halted(&heap_latch, &teardown)
                            });
                        }
                        Ok::<(), JsError>(())
                    });
                }
                // A row that ended here settles its machine wait in this tick.
                if !execution_halted(&heap_latch, &teardown) {
                    let settled = call_interruptible(&mut runtime, &teardown, |runtime| {
                        match seat_page {
                            Some(release_floor) => {
                                crate::materialize::machine_v8::settle_waits_seat(
                                    runtime,
                                    release_floor,
                                    &|| execution_halted(&heap_latch, &teardown),
                                )?
                            }
                            None => crate::materialize::machine_v8::settle_waits(runtime, &|| {
                                execution_halted(&heap_latch, &teardown)
                            })?,
                        }
                        runtime.checkpoint()
                    });
                    if let Err(e) = settled {
                        tick_error(&runtime, &out, n, generation, format!("machines: {e}"));
                    }
                }
                if seat_page.is_none() && !execution_halted(&heap_latch, &teardown) {
                    // A loop that finished in the drain frees the
                    // single-flight for the next tick.
                    let settled = runner.poll(&mut runtime, &out, n, generation);
                    iteration_completed |= settled;
                    loop_settled |= settled && compat;
                }
                // The heap limit ends the tick and the run.
                if heap_latch.exhausted() {
                    stop_on_heap_exhaustion(&mut runtime, &out, n, &teardown, &proof);
                    break;
                }
                let elapsed = start.elapsed();
                #[cfg(feature = "memory-profile")]
                counters.tick(elapsed);
                let result_error = result.err().map(|error| error.to_string());
                // Forward the tick's shim interact queue after all its JS has run, cleared in the
                // same call so each request reaches the host once. The queue is read through the
                // value bridge and encoded as a FlatBuffer batch; each row is accepted or rejected
                // locally, and machine-emitted ops join at their emit position.
                let taken = take_tick_output(&mut runtime, &out, n, generation, true, &teardown);
                parked_waits = parked_waits
                    .saturating_add(taken.enqueued)
                    .saturating_sub(taken.settled);
                taken.log_rejected(&out, n, generation);
                let lineages = if execution.is_some() {
                    match crate::materialize::lineage_v8::take_interact_lineages(&mut runtime) {
                        Ok(lineages) => lineages,
                        Err(error) => {
                            let _ = out.send(ThreadMsg::TickError {
                                tick: n,
                                generation,
                                message: format!("interact lineage: {error}"),
                            });
                            Vec::new()
                        }
                    }
                } else {
                    crate::materialize::lineage_v8::clear_interact_lineages(&mut runtime);
                    Vec::new()
                };
                let mut dropped = if execution.is_some() {
                    take_seat_interact_overflow(&mut runtime, &out, n, generation)
                } else {
                    0
                };
                // Encode here and send after `finish_tick`; a heap limit there forwards nothing queued.
                let batch = if execution.is_some() {
                    let mut rows =
                        match crate::machine::merge_ops_with_lineage(taken.rows, lineages) {
                            Ok(rows) => rows,
                            Err(error) => {
                                crate::machine::drop_ops();
                                let _ = out.send(ThreadMsg::TickError {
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
                        input_identity,
                        &mut mouse_gestures,
                    );
                    crate::scene::inspect_wait::filter_public_inspect_wire(
                        &mut rows,
                        |(req, _)| req,
                    );
                    if loop_settled {
                        rows.push((
                            script::interact::InteractReq::LoopSettled,
                            crate::machine::CapturedLineage::default(),
                        ));
                    }
                    dropped = dropped.saturating_add(append_seat_wait_facts(
                        &mut rows,
                        taken.enqueued,
                        taken.settled,
                    ));
                    encode_seat_batch(&mut ipc, &rows, &mut dropped).map(|encoded| {
                        encoded.map(|(bytes, machine_events)| ThreadMsg::SeatBatch {
                            bytes,
                            generation,
                            observed_walk_outcome_seq: walk_outcome_seq_at_tick,
                            machine_events,
                        })
                    })
                } else {
                    let mut reqs = crate::machine::merge_ops(taken.rows);
                    if let Some(policy) = crate::materialize::run_policy_v8::take_pending() {
                        reqs.push(policy);
                    }
                    stamp_mouse_gesture_identities(&mut reqs, input_identity, &mut mouse_gestures);
                    crate::scene::inspect_wait::filter_public_inspect_wire(&mut reqs, |req| req);
                    if loop_settled {
                        reqs.push(script::interact::InteractReq::LoopSettled);
                    }
                    append_wait_facts(&mut reqs, taken.enqueued, taken.settled);
                    Ok((!reqs.is_empty()).then(|| ThreadMsg::Interact {
                        bytes: ipc.encode_interact_batch(&reqs),
                        generation,
                        observed_walk_outcome_seq: walk_outcome_seq_at_tick,
                    }))
                };
                // The tick's one onPaint pass and the rest of `finish_tick`; onPaint is sync and
                // never waits for `loop()`, and native shapes paint every tick. A stopping run
                // paints nothing (rs2b0t `paintBot`, `ScriptRunner.ts:142-152`).
                let script_paint = clean_stop.is_none() && (!compat || compat_may_paint(&runner));
                // A claimed/paused tick starts no new onPaint work.
                let halted = execution_halted(&heap_latch, &teardown);
                let stop = finish_tick(
                    &mut runtime,
                    FinishTick {
                        out: &out,
                        n,
                        generation,
                        run_paint: !wait_only && script_paint && !halted,
                        script_paint,
                        suppress_user_callbacks: halted || wait_only || clean_stop.is_some(),
                        quiet: clean_stop.is_some(),
                        teardown: &teardown,
                        paint_generation: &paint_generation,
                    },
                    &mut last_forwarded_paint,
                    &mut last_ignored_randoms,
                );
                if heap_latch.exhausted() {
                    stop_on_heap_exhaustion(&mut runtime, &out, n, &teardown, &proof);
                    break;
                }
                let interrupt = finish_interruptible_execution(&mut runtime, &teardown);
                let was_cut = interrupt.is_some_and(|interrupt| interrupt.consumed);
                match batch {
                    Ok(Some(batch)) => {
                        let _ = out.send(batch);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let _ = out.send(ThreadMsg::TickError {
                            tick: n,
                            generation,
                            message: format!("seat interact: {error}"),
                        });
                    }
                }
                log_seat_interact_drops(&out, dropped);
                // A stopping run ends what it aborted without an error (`ScriptRunner.ts:359-362`).
                if !was_cut && clean_stop.is_none() {
                    if let Some(message) = result_error {
                        let _ = out.send(ThreadMsg::TickError {
                            tick: n,
                            generation,
                            message,
                        });
                    }
                }
                report_interrupted_execution(&runtime, interrupt, &out, n, generation);
                // The script's own stop retires the run at a later tick boundary, after its
                // `finally` blocks ran and the host took what they queued.
                if let Some(reason) = stop {
                    note_clean_stop(&mut clean_stop, &mut runner, reason);
                }
                let mut latest = n;
                if elapsed > EXECUTION_WATCHDOG_HORIZON {
                    let _ = out.send(ThreadMsg::Log(format!("slow tick {n}: {elapsed:?}")));
                    // Skip stale queued ticks but complete the tick that produced diagnostics; a
                    // separate acknowledgement clears the newest skipped host tick.
                    let mut window = pending
                        .iter()
                        .take_while(|cmd| extends_stale_window(cmd, generation, &mut latest))
                        .count();
                    if window == pending.len() {
                        while let Some(cmd) = cmds.try_recv() {
                            let open = extends_stale_window(&cmd, generation, &mut latest);
                            pending.push_back(cmd);
                            if !open {
                                break;
                            }
                            window += 1;
                        }
                    }
                    if latest != n {
                        let mut at = 0;
                        pending.retain(|cmd| {
                            at += 1;
                            at > window
                                || !matches!(cmd, IsolateCmd::Tick { generation: g, mode, .. } if *g == generation && !matches!(mode, TickMode::SeatPage { .. }))
                        });
                        let _ =
                            out.send(ThreadMsg::Log(format!("skipped stale ticks -> {latest}")));
                    }
                }
                let _ = out.send(ThreadMsg::Completed {
                    tick: n,
                    generation,
                    successful: iteration_completed && interrupt.is_none(),
                    report_errors: true,
                });
                if latest != n {
                    let _ = out.send(ThreadMsg::InFlightDone {
                        generation,
                        tick: latest,
                    });
                }
            }
            IsolateCmd::RearmDiscardedWalk(token) => {
                crate::scene::walk_wait::rearm_discarded(token);
            }
            IsolateCmd::AlignExecution(owner_execution) => {
                execution = Some(owner_execution);
                crate::machine::set_execution(execution);
            }
            IsolateCmd::ResetSession {
                keep_work,
                generation: reset_generation,
                execution: new_execution,
                undelivered_walks,
            } => {
                execution = new_execution;
                if let Some(lease) = compat_journal.as_ref() {
                    lease.set_generation(reset_generation);
                    lease.revoke();
                }
                crate::compat::quest_journal::on_reset();
                // The scene caches belong to the ended connection: the host
                // posts a keyframe for the next one.
                crate::scene::observed::on_reset();
                crate::materialize::entity_pages::reset(&mut runtime);
                if let Err(e) = crate::materialize::chatbox_v8::reset_session(&mut runtime) {
                    let _ = out.send(ThreadMsg::Log(format!("chatbox reset: {e}")));
                }
                crate::materialize::reach_query::on_reset();
                if !keep_work {
                    crate::compat::cake_stall::on_reset();
                    crate::scene::walk_wait::on_reset();
                    crate::scene::inspect_wait::on_reset();
                    crate::compat::death_recovery::on_reset();
                    crate::machine::on_reset();
                    script::hunt::fight::on_reset();
                    script::hunt::lair::on_reset();
                    script::hunt::leave::on_reset();
                    script::hunt::key::on_reset();
                    script::hunt::cell::on_reset();
                    script::hunt::bank::on_reset();
                    crate::compat::clue::on_reset();
                    crate::compat::duel::on_reset();
                }
                crate::machine::set_execution(execution);
                crate::scene::event_signal::clear();
                // Held channel deliveries stay: the channel membership
                // belongs to the script run, not to the connection.
                event_producer.reset();
                if events_consumed {
                    // The compat runner's queue is the only holder of unflushed events; a reconnect
                    // must neither replay them nor leave the trim window full.
                    let _ = crate::materialize::lineage_v8::eval::<()>(
                        &mut runtime,
                        "globalThis.__rs2b0t_pending_native_event_batch = null",
                    );
                }
                if keep_work {
                    // Frozen AutoRelogin pauses the whole script on disconnect and resumes it after
                    // relog: parked awaits, rows and clocks stay stopped until the new first tick.
                    session_held = true;
                    crate::machine::on_session_hold(true);
                    sync_work_freeze(&mut work_frozen, true);
                    for token in undelivered_walks {
                        crate::scene::walk_wait::rearm_discarded(token);
                    }
                }
                // Connection-scoped rows queued during the reset drain go,
                // machine ops with them.
                let _ = crate::materialize::lineage_v8::eval::<()>(
                    &mut runtime,
                    "globalThis.__rs2b0t_host.interact = []",
                );
                crate::machine::drop_ops();
                // RunManager.override lasts for the script run; re-publish its latest replacement in
                // the new generation, covering a callback whose old batch lost the reset race.
                crate::materialize::run_policy_v8::requeue_current();
                clear_unconsumed_paint_click(&mut runtime);
                crate::materialize::paint_chrome::reset();
                crate::materialize::paint_jive::reset();
                // The host zeroed its parked-wait count at reset; the current generation's reset
                // counts them again once, and later settles follow as facts.
                if parked_waits > 0
                    && reset_generation
                        == work_generation.load(std::sync::atomic::Ordering::Acquire)
                {
                    if execution.is_some() {
                        let wait_rows = parked_waits.min(MAX_SEAT_GAMEPLAY_ROWS as u32) as usize;
                        let mut rows = Vec::with_capacity(wait_rows);
                        for _ in 0..wait_rows {
                            rows.push((
                                script::interact::InteractReq::WaitEnqueued,
                                crate::machine::CapturedLineage::default(),
                            ));
                        }
                        let mut dropped = (parked_waits as usize).saturating_sub(wait_rows);
                        match encode_seat_batch(&mut ipc, &rows, &mut dropped) {
                            Ok(Some((bytes, machine_events))) => {
                                let _ = out.send(ThreadMsg::SeatBatch {
                                    bytes,
                                    generation: reset_generation,
                                    observed_walk_outcome_seq: current_observed_walk_outcome_seq(),
                                    machine_events,
                                });
                            }
                            Ok(None) => {}
                            Err(error) => {
                                let _ = out.send(ThreadMsg::Log(format!("seat interact: {error}")));
                            }
                        }
                        log_seat_interact_drops(&out, dropped);
                    } else {
                        let facts = vec![
                            script::interact::InteractReq::WaitEnqueued;
                            parked_waits as usize
                        ];
                        let _ = out.send(ThreadMsg::Interact {
                            bytes: ipc.encode_interact_batch(&facts),
                            generation: reset_generation,
                            observed_walk_outcome_seq: current_observed_walk_outcome_seq(),
                        });
                    }
                }
                // Every tick of the dropped connection has finished.
                let _ = out.send(ThreadMsg::SessionReset {
                    generation: reset_generation,
                });
            }
            IsolateCmd::ClientFrame => {
                if frame_interest.load(std::sync::atomic::Ordering::Acquire) > 0 {
                    let generation = work_generation.load(std::sync::atomic::Ordering::Acquire);
                    fire_frame_listeners(
                        &mut runtime,
                        &teardown,
                        &out,
                        &frame_interest,
                        generation,
                    );
                }
                let _ = frame_ack_tx.send(());
            }
            IsolateCmd::RuntimeContext(context) => {
                let bind = super::super::lifecycle_v8::bind_runtime_context(
                    &mut runtime,
                    std::sync::Arc::clone(&context),
                )
                .and_then(|()| {
                    super::super::activity_v8::bind_runtime_context(&mut runtime, context)
                });
                if let Err(error) = bind {
                    let _ = out.send(ThreadMsg::Log(format!(
                        "runtime context bind failed: {error}"
                    )));
                }
            }
            IsolateCmd::Pause => {
                let just_paused = !paused;
                paused = true;
                let _ = event_producer.set_paused(true);
                sync_work_freeze(&mut work_frozen, true);
                clear_unconsumed_paint_click(&mut runtime);
                if compat && just_paused {
                    let generation = work_generation.load(std::sync::atomic::Ordering::Acquire);
                    fire_compat_lifecycle_hook(
                        &mut runtime,
                        &teardown,
                        &out,
                        generation,
                        "onPause",
                        "__rs2b0t_compat_on_pause",
                    );
                }
            }
            IsolateCmd::ManualWalkTakeover(seq) => {
                crate::machine::on_manual_walk_takeover(seq);
            }
            IsolateCmd::Resume => {
                let was_paused = paused;
                paused = false;
                let _ = event_producer.set_paused(false);
                sync_work_freeze(&mut work_frozen, session_held);
                if compat && was_paused {
                    let generation = work_generation.load(std::sync::atomic::Ordering::Acquire);
                    fire_compat_lifecycle_hook(
                        &mut runtime,
                        &teardown,
                        &out,
                        generation,
                        "onResume",
                        "__rs2b0t_compat_on_resume",
                    );
                }
            }
            IsolateCmd::PaintClick { id, generation } => {
                if paused
                    || generation != work_generation.load(std::sync::atomic::Ordering::Acquire)
                {
                    continue;
                }
                if !set_host_field(&mut runtime, "paintClick", HostValue::Str(&id)) {
                    let _ = out.send(ThreadMsg::Log("paintClick: no host handle".into()));
                }
            }
            IsolateCmd::PaintSelect {
                key,
                name,
                generation,
            } => {
                if paused
                    || generation != work_generation.load(std::sync::atomic::Ordering::Acquire)
                {
                    continue;
                }
                crate::materialize::paint_chrome::store_select(&key, &name);
            }
            IsolateCmd::RecoveryAnchor { generation } => {
                // Pause and generation still reject; `host_hold` freezes loop/pump but must not skip
                // the async recoveryAnchor sample, or SamplingAnchor would stick.
                if paused
                    || generation != work_generation.load(std::sync::atomic::Ordering::Acquire)
                {
                    let _ = out.send(ThreadMsg::InFlightDone {
                        generation,
                        tick: RECOVERY_ANCHOR_TICK,
                    });
                    continue;
                }
                if !begin_interruptible_execution(
                    &teardown,
                    RECOVERY_ANCHOR_TICK,
                    generation,
                    Instant::now(),
                ) {
                    let _ = out.send(ThreadMsg::InFlightDone {
                        generation,
                        tick: RECOVERY_ANCHOR_TICK,
                    });
                    continue;
                }
                let start = Instant::now();
                let observed_walk_outcome_seq = current_observed_walk_outcome_seq();
                let req = match call_interruptible(&mut runtime, &teardown, |runtime| {
                    Ok::<_, JsError>(eval_recovery_anchor(runtime))
                })
                .unwrap_or(None)
                {
                    Some((x, z, level)) => {
                        script::interact::InteractReq::RecoveryAnchor { x, z, level }
                    }
                    None => script::interact::InteractReq::RecoveryAnchorNone,
                };
                // The heap limit ends the run: the sample is not answered.
                if heap_latch.exhausted() {
                    stop_on_heap_exhaustion(&mut runtime, &out, last_tick, &teardown, &proof);
                    break;
                }
                let interrupt = finish_interruptible_execution(&mut runtime, &teardown);
                let pause_interrupted = interrupt.is_some_and(|interrupt| {
                    interrupt.consumed && interrupt.owner == ExecutionInterrupt::Pause
                });
                report_interrupted_execution(
                    &runtime,
                    interrupt,
                    &out,
                    RECOVERY_ANCHOR_TICK,
                    generation,
                );
                if start.elapsed() > EXECUTION_WATCHDOG_HORIZON && !pause_interrupted {
                    let _ = out.send(ThreadMsg::Log(format!(
                        "slow recoveryAnchor: {:?}",
                        start.elapsed()
                    )));
                }
                if !pause_interrupted
                    && generation == work_generation.load(std::sync::atomic::Ordering::Acquire)
                {
                    // Deliver the watchdog sample through the generation-fenced lifecycle path even
                    // while gameplay is held; a seat batch here would be discarded.
                    let _ = out.send(ThreadMsg::Interact {
                        bytes: ipc.encode_interact_batch(&[req]),
                        generation,
                        observed_walk_outcome_seq,
                    });
                }
                let _ = out.send(ThreadMsg::InFlightDone {
                    generation,
                    tick: RECOVERY_ANCHOR_TICK,
                });
            }
            IsolateCmd::Probe(expr, reply) => {
                let value: Result<serde_json::Value, String> =
                    crate::materialize::lineage_v8::eval(&mut runtime, &expr)
                        .map_err(|e| e.to_string());
                let _ = reply.send(value);
            }
            #[cfg(feature = "test-hooks")]
            IsolateCmd::TestNoop => {}
            #[cfg(feature = "test-hooks")]
            IsolateCmd::TestCollectHeap(reply) => {
                let isolate = runtime.isolate();
                isolate.low_memory_notification();
                let used_heap_size = isolate.get_heap_statistics().used_heap_size();
                let _ = reply.send(used_heap_size);
            }
            #[cfg(feature = "test-hooks")]
            IsolateCmd::TestBlock { release, entered } => {
                {
                    let (lock, cv) = &*entered;
                    *lock.lock().expect("test thread gate mutex is not poisoned") = true;
                    cv.notify_all();
                }
                let (lock, cv) = &*release;
                let mut open = lock.lock().expect("test thread gate mutex is not poisoned");
                while !*open {
                    open = cv
                        .wait(open)
                        .expect("test thread gate mutex is not poisoned");
                }
            }
            IsolateCmd::Stop { invoke_hook } => {
                crate::scene::event_signal::clear();
                teardown_once(&mut runtime, &out, invoke_hook, &teardown, &proof);
                break;
            }
        }
    }
    super::super::lifecycle_v8::clear_all(&mut runtime);
    super::super::activity_v8::clear_all(&mut runtime);
    crate::runtime::bindings::event_callbacks::clear_all();
}
