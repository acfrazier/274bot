use super::*;

/// One queued command seen by a slow tick's stale-skip; per-tick posts keep the window open, and
/// any operator command ends it as a fresh dispatch.
pub(super) fn extends_stale_window(cmd: &IsolateCmd, generation: u64, latest: &mut u64) -> bool {
    match cmd {
        IsolateCmd::Run(RunCmd::Tick {
            tick,
            generation: g,
            mode,
            ..
        }) => {
            // A queued seat page keeps the window open and raises nothing; the skip never drops it.
            if *g == generation && !matches!(mode, TickMode::SeatPage { .. }) {
                *latest = (*latest).max(*tick);
            }
            true
        }
        IsolateCmd::Input(InputCmd::Snapshot(_))
        | IsolateCmd::Input(InputCmd::Settings(_))
        | IsolateCmd::Input(InputCmd::Loadouts(_)) => true,
        _ => false,
    }
}

/// Apply `frozen` to the script's work when it differs from the freeze in
/// force (`applied`): operator Pause and a reconnect's hold share it.
pub(super) fn sync_work_freeze(applied: &mut bool, frozen: bool) {
    if *applied == frozen {
        return;
    }
    *applied = frozen;
    if frozen {
        freeze_domains();
    } else {
        thaw_domains();
    }
    // Frozen `ScriptContext.resume` shifts parked waits by the paused span
    // (`ScriptContext.ts:101-117`).
    crate::runtime::wait_clock::set_paused(frozen, Instant::now());
}

/// Pauses the domains whose work a freeze holds back.
fn freeze_domains() {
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
    script::clue::on_pause();
}

/// Resumes the domains a freeze held back.
fn thaw_domains() {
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
    script::clue::on_resume();
}

/// One broker delivery held for the script's next tick.
pub(super) enum ChannelEvent {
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
pub(super) const CHANNEL_EVENTS_MAX: usize = 64;

/// The tick loop: commands serialize on this thread, ticks run with a time budget, slow ticks are
/// logged with stale queued ticks skipped, and errors never kill the isolate. `events_consumed` is
/// false for native shapes, which build no event batch. After a slow tick the stale-skip drains
/// commands in order up to the window end and drops that generation's ticks; the window runs past
/// snapshots, since the host posts one before every tick.
pub(super) struct TickLoopHost {
    pub(super) cmds: CmdQueue,
    pub(super) out: Sender<ThreadMsg>,
    pub(super) work_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) compat_journal:
        Option<std::sync::Arc<crate::compat::quest_journal::CompatJournalLease>>,
    pub(super) paint_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) teardown: std::sync::Arc<Mutex<Teardown>>,
    pub(super) frame_interest: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub(super) frame_ack_tx: std::sync::mpsc::SyncSender<()>,
    pub(super) proof: std::sync::Arc<TeardownProofInner>,
    pub(super) events_consumed: bool,
    pub(super) compat: bool,
    #[cfg(feature = "memory-profile")]
    pub(super) counters: std::sync::Arc<crate::runtime::memory_profile::Counters>,
}

/// What the command loop does after one command.
pub(super) enum Flow {
    Continue,
    Break,
}

/// The state one isolate thread carries from command to command.
pub(super) struct LoopState {
    pub(super) out: Sender<ThreadMsg>,
    pub(super) teardown: std::sync::Arc<Mutex<Teardown>>,
    pub(super) proof: std::sync::Arc<TeardownProofInner>,
    pub(super) work_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) paint_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) frame_interest: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub(super) frame_ack_tx: std::sync::mpsc::SyncSender<()>,
    pub(super) compat_journal:
        Option<std::sync::Arc<crate::compat::quest_journal::CompatJournalLease>>,
    pub(super) cmds: CmdQueue,
    pub(super) events_consumed: bool,
    pub(super) compat: bool,
    pub(super) execution: Option<api::identity::ExecutionId>,
    pub(super) paused: bool,
    pub(super) session_held: bool,
    pub(super) work_frozen: bool,
    pub(super) parked_waits: u32,
    pub(super) pending: VecDeque<IsolateCmd>,
    pub(super) host_hold: bool,
    pub(super) event_producer: crate::scene::events::NativeEventProducer,
    pub(super) ipc: crate::wire::IsolateBuf,
    pub(super) last_forwarded_paint: Option<std::sync::Arc<script::paint::ScriptPaint>>,
    pub(super) last_ignored_randoms: Vec<String>,
    pub(super) mouse_gestures: MouseGestureIdentities,
    pub(super) channel_events: VecDeque<ChannelEvent>,
    pub(super) runner: Runner,
    pub(super) clean_stop: Option<CleanStop>,
    pub(super) last_tick: u64,
    pub(super) heap_latch: crate::runtime::v8_runtime::HeapLatch,
    #[cfg(feature = "memory-profile")]
    pub(super) counters: std::sync::Arc<crate::runtime::memory_profile::Counters>,
    #[cfg(feature = "memory-profile")]
    pub(super) last_heap_sample: Option<Instant>,
    // Last field so `runner` (which holds `HeldPromise`) drops before `v8::Isolate`.
    pub(super) runtime: Runtime,
}

impl LoopState {
    /// Samples the isolate's heap at most once a second, for the memory profile.
    #[cfg(feature = "memory-profile")]
    fn sample_heap(&mut self) {
        if self
            .last_heap_sample
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        use std::sync::atomic::Ordering::Relaxed;
        let heap = self.runtime.isolate().get_heap_statistics();
        self.counters
            .heap_used
            .store(heap.used_heap_size() as u64, Relaxed);
        self.counters
            .heap_total
            .store(heap.total_heap_size() as u64, Relaxed);
        self.counters.heap_updated_ms.store(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            Relaxed,
        );
        self.counters.heap_samples.fetch_add(1, Relaxed);
        self.last_heap_sample = Some(Instant::now());
    }
}

pub(super) fn tick_loop(
    runtime: Runtime,
    host: TickLoopHost,
    execution: Option<api::identity::ExecutionId>,
) {
    if let Some(lease) = host.compat_journal.as_ref() {
        crate::compat::quest_journal::bind_compat_runtime(lease.clone());
    }
    let heap_latch = runtime.heap_latch();
    let mut st = LoopState {
        runtime,
        out: host.out,
        teardown: host.teardown,
        proof: host.proof.clone(),
        work_generation: host.work_generation,
        paint_generation: host.paint_generation,
        frame_interest: host.frame_interest,
        frame_ack_tx: host.frame_ack_tx,
        compat_journal: host.compat_journal,
        cmds: host.cmds,
        events_consumed: host.events_consumed,
        compat: host.compat,
        execution,
        paused: false,
        // A reconnect holds the script's work until the relogged session's first tick; it and Pause
        // each freeze that work, and `work_frozen` is the freeze last applied.
        session_held: false,
        work_frozen: false,
        // Execution waits parked, as this thread's tick batches counted them; a session boundary
        // restates the host's zeroed count.
        parked_waits: 0,
        pending: VecDeque::new(),
        // Host-owned hold gate, set from the posted snapshot, never from a JS-writable value.
        host_hold: false,
        event_producer: crate::scene::events::NativeEventProducer::new(),
        // One reusable encode buffer for interact batches; paint frames cross typed, not encoded.
        ipc: crate::wire::IsolateBuf::new(),
        last_forwarded_paint: None,
        // The ignore list last forwarded; the host starts from the same empty
        // list, so a bot without one never sends it.
        last_ignored_randoms: Vec::new(),
        mouse_gestures: MouseGestureIdentities::default(),
        // Broker deliveries held for the next tick, oldest first.
        channel_events: VecDeque::new(),
        runner: Runner::new(host.compat),
        // The script's own stop, until the run retires.
        clean_stop: None,
        // The last tick that entered V8, for a stop no tick reports itself.
        last_tick: 0,
        heap_latch,
        #[cfg(feature = "memory-profile")]
        counters: host.counters,
        #[cfg(feature = "memory-profile")]
        last_heap_sample: None,
    };
    // Declared after the state so they drop first: machine rows (and any V8 handles they hold)
    // never outlive the isolate.
    let _finish = TickLoopFinish(host.proof);
    let _machines = MachinesStop;
    loop {
        // Whatever command reached the heap limit has returned. No other
        // command runs on this runtime.
        if st.heap_latch.exhausted() {
            stop_on_heap_exhaustion(
                &mut st.runtime,
                &st.out,
                st.last_tick,
                &st.teardown,
                &st.proof,
            );
            break;
        }
        #[cfg(feature = "memory-profile")]
        st.sample_heap();
        let Some(cmd) = st.pending.pop_front().or_else(|| st.cmds.recv()) else {
            break;
        };
        let flow = match cmd {
            IsolateCmd::Run(cmd) => st.run_cmd(cmd),
            IsolateCmd::Input(cmd) => st.input_cmd(cmd),
            IsolateCmd::Host(cmd) => st.host_cmd(cmd),
        };
        if let Flow::Break = flow {
            break;
        }
    }
    super::super::super::lifecycle_v8::clear_all(&mut st.runtime);
    super::super::super::activity_v8::clear_all(&mut st.runtime);
    crate::runtime::bindings::event_callbacks::clear_all();
}
