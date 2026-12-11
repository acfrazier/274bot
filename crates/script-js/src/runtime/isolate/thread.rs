use super::teardown::*;
use super::*;
use script::native::seat_rows::{MAX_SEAT_GAMEPLAY_ROWS, MAX_SEAT_RESERVED_ROWS};

#[path = "thread/loop_host.rs"]
mod loop_host;
#[path = "thread/loop_input.rs"]
mod loop_input;
#[path = "thread/loop_run.rs"]
mod loop_run;
#[path = "thread/loop_tick.rs"]
mod loop_tick;
#[path = "thread/loop_tick_end.rs"]
mod loop_tick_end;
#[path = "thread/loop_tick_script.rs"]
mod loop_tick_script;
#[path = "thread/paint_forward.rs"]
mod paint_forward;
#[path = "thread/seat_encode.rs"]
mod seat_encode;
#[path = "thread/stop_run.rs"]
mod stop_run;
#[path = "thread/tick_end.rs"]
mod tick_end;
#[path = "thread/tick_loop.rs"]
mod tick_loop;
#[path = "thread/tick_runner.rs"]
mod tick_runner;

use loop_tick::*;
use paint_forward::*;
use seat_encode::*;
use stop_run::*;
use tick_end::*;
use tick_loop::*;
use tick_runner::*;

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
    let _loc_projection_reset = LocProjectionInterestReset(host.loc_projection_interest.clone());
    crate::compat::hunt_host::install();
    #[cfg(feature = "memory-profile")]
    let _heap_lifetime = crate::runtime::memory_profile::HeapLifetime(host.counters.clone());
    #[cfg(feature = "memory-profile")]
    let _current_counters =
        crate::runtime::memory_profile::CurrentCountersScope::enter(host.counters.clone());
    let _runtime_lifetime: RuntimeLifetime;
    let mut runtime = match Runtime::new(Some(MAX_HEAP)) {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = host
                .setup
                .send(SetupMessage::Ready(Err(format!("js engine init: {e}"))));
            return;
        }
    };
    _runtime_lifetime = RuntimeLifetime::enter();
    announce_interrupt(&mut runtime, &host);
    let _machines = MachinesStop;
    let execution = load.execution;
    let compat = matches!(
        load.checked.shape(),
        LoadShape::CompatDefineBot | LoadShape::CompatClass
    );
    publish_machine_state(&host, execution);
    #[cfg(feature = "memory-profile")]
    host.counters
        .heap_live
        .store(1, std::sync::atomic::Ordering::Relaxed);
    let demand = WireDemand {
        frame_interest: std::sync::Arc::clone(&host.frame_interest),
        loc_projection_interest: std::sync::Arc::clone(&host.loc_projection_interest),
    };
    match wire_isolate(&mut runtime, load, demand) {
        Ok(()) => {}
        Err(WireFailure::Carrier(e)) => {
            let _ = host.setup.send(SetupMessage::Ready(Err(e)));
            return;
        }
        Err(WireFailure::Wire(e)) => {
            let _ = host.setup.send(SetupMessage::Ready(Err(e)));
            clear_wire_failure(&mut runtime);
            return;
        }
    }
    let events_consumed = announce_ready(&mut runtime, &host);
    tick_loop(
        runtime,
        TickLoopHost {
            cmds: host.cmds,
            out: host.out,
            work_generation: host.work_generation,
            compat_journal: host.compat_journal,
            paint_generation: host.paint_generation,
            teardown: host.teardown,
            frame_interest: host.frame_interest,
            frame_ack_tx: host.frame_ack_tx,
            proof: host.proof,
            events_consumed,
            compat,
            #[cfg(feature = "memory-profile")]
            counters: host.counters,
        },
        execution,
    );
}

/// Why a fresh isolate's wiring failed: the carrier installs before the wiring, and a failed wire
/// also has its bridge state cleared.
enum WireFailure {
    Carrier(String),
    Wire(String),
}

/// Publishes the isolate's thread-safe handle, so a startup eval can be interrupted from setup, and
/// terminates it at once when setup failed or the isolate is already stopping.
fn announce_interrupt(runtime: &mut Runtime, host: &IsolateHost) {
    let terminate = runtime.isolate().thread_safe_handle();
    let setup_handle = terminate.clone();
    let _ = host.terminate_cell.set(setup_handle.clone());
    let setup_failed = host.setup.send(SetupMessage::Interrupt(terminate)).is_err();
    let st = host
        .teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned");
    if setup_failed || st.state.is_stopping() {
        setup_handle.terminate_execution();
    }
}

/// The demand cells a wired script raises for its host.
struct WireDemand {
    frame_interest: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    loc_projection_interest: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Installs the lineage carrier, then wires the script's runtime from its load.
fn wire_isolate(
    runtime: &mut Runtime,
    load: IsolateLoad,
    demand: WireDemand,
) -> Result<(), WireFailure> {
    install_carrier(runtime, load.execution.is_some()).map_err(WireFailure::Carrier)?;
    let IsolateLoad {
        js: source,
        card_name,
        checked,
        siblings,
        game_data,
        named_banks,
        wilderness_rules,
        execution: _,
        local_state,
    } = load;
    let wired = crate::materialize::lineage_v8::enter_root(runtime, |runtime| {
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
                frame_interest: demand.frame_interest,
                loc_projection_interest: demand.loc_projection_interest,
                card_name: card_name.as_ref(),
            },
        )
    });
    wired.map_err(WireFailure::Wire)
}

/// Installs the lineage carrier and its interact capture, which run before the wiring.
fn install_carrier(runtime: &mut Runtime, interact_gate_enabled: bool) -> Result<(), String> {
    crate::materialize::lineage_v8::install(runtime, interact_gate_enabled)?;
    crate::materialize::lineage_v8::enter_root(
        runtime,
        crate::materialize::lineage_v8::install_interact_capture,
    )
}

/// Clears the bridge state a failed wire may have left behind.
fn clear_wire_failure(runtime: &mut Runtime) {
    crate::runtime::bindings::event_callbacks::clear_all();
    super::super::lifecycle_v8::clear_all(runtime);
    super::super::activity_v8::clear_all(runtime);
}

/// Publishes the walking publication and the run's execution to the machine layer.
fn publish_machine_state(host: &IsolateHost, execution: Option<api::identity::ExecutionId>) {
    crate::machine::set_walking_publication(std::sync::Arc::clone(&host.walking_ownership));
    crate::machine::set_execution(execution);
}

/// Runs the startup evals of a wired runtime. Returns whether the native-event consumer ships with
/// this runner.
fn run_startup_evals(runtime: &mut Runtime) -> bool {
    let events_consumed = crate::materialize::lineage_v8::eval::<bool>(
        runtime,
        "typeof globalThis.__rs2b0t_flush_native_events === 'function'",
    )
    .unwrap_or(false);
    let _ = crate::materialize::lineage_v8::eval::<serde_json::Value>(runtime, INSTALL_HOST_HOOKS);
    events_consumed
}

/// Runs the startup evals and reports the wiring ready to setup. Returns whether the native-event
/// consumer ships with this runner.
fn announce_ready(runtime: &mut Runtime, host: &IsolateHost) -> bool {
    let events_consumed = run_startup_evals(runtime);
    host.frame_ready
        .store(true, std::sync::atomic::Ordering::Release);
    let _ = host.setup.send(SetupMessage::Ready(Ok(())));
    events_consumed
}

/// Why [`wire_card`] failed.
pub(in crate::runtime) struct CardWireFailure {
    /// What the wiring reported, as an isolate thread reports it to setup.
    pub(in crate::runtime) message: String,
    /// The failure is the engine's heap limit, which latches every runtime on the engine.
    pub(in crate::runtime) heap_exhausted: bool,
}

/// Wire `load` into a runtime the caller opened, as the isolate thread wires its own (the
/// carrier, the host surface, the card's modules, the startup evals). The wiring configures this
/// thread's bot state, which every runtime wired on the thread then shares.
pub(in crate::runtime) fn wire_card(
    runtime: &mut Runtime,
    load: IsolateLoad,
) -> Result<(), CardWireFailure> {
    crate::compat::hunt_host::install();
    let demand = WireDemand {
        frame_interest: std::sync::Arc::default(),
        loc_projection_interest: super::spawn::projection_interest(&load),
    };
    wire_isolate(runtime, load, demand).map_err(
        |(WireFailure::Carrier(message) | WireFailure::Wire(message))| CardWireFailure {
            message,
            heap_exhausted: runtime.heap_latch().exhausted(),
        },
    )?;
    run_startup_evals(runtime);
    Ok(())
}
