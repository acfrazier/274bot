//! Shared native Select input construction and isolated CPU replay.
//!
//! The integration target uses this code without the lib-test counting allocator.
#[cfg(all(target_os = "linux", feature = "test-support"))]
use super::*;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use crate::admission::{self, Admission};
#[cfg(all(target_os = "linux", feature = "test-support"))]
use api::named_banks::{BankPreferences, NamedBank, NamedBankFacts};
#[cfg(all(target_os = "linux", feature = "test-support"))]
use api::quest_progress::EvidenceStamp;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use api::snapshot::WorldTile;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use api::work::{StepContext, StepOutcome};
#[cfg(all(target_os = "linux", feature = "test-support"))]
use nav_planner::router::FindOptions;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use nav_planner::world::NavWorld;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use nav_planner::WorldState;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use script::native::WalkAllow;
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(super) struct HeldDriver;
#[cfg(all(target_os = "linux", feature = "test-support"))]
impl Driver for HeldDriver {
    fn set_menu(&mut self, _: i32, _: i32, _: i32, _: i32, _: i32) {
        panic!("held bank walk sent a menu action");
    }
    fn do_action(&mut self, _: i32) -> bool {
        panic!("held bank walk dispatched an action");
    }
    fn dispatch_native_menu(
        &mut self,
        _: &GameSnapshot,
        _: api::interact::NativeMenuTarget<'_>,
    ) -> Result<(), api::interact::SendReason> {
        panic!("held bank walk dispatched a native menu action");
    }
    fn try_move(&mut self, _: api::interact::TryMoveRequest) -> bool {
        panic!("held bank walk sent movement");
    }
    fn local_route(&self) -> Option<(i32, i32)> {
        panic!("held follow must not run");
    }
    fn build_base(&self) -> (i32, i32) {
        panic!("held follow must not run");
    }
    fn loc_typecode(&self, _: i32, _: i32) -> Option<i32> {
        panic!("held follow must not run");
    }
    fn send_packet(&mut self, _: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        panic!("held bank walk wrote a packet");
    }
    fn login(&mut self, _: &str, _: &str, _: bool) -> bool {
        panic!("held bank walk attempted login");
    }
}
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(super) fn native_pick_action(
    banks: Vec<NamedBank>,
    from: WorldTile,
    explicit: Option<&str>,
    allow_air_fallback: bool,
) -> (script::SlotScript, script::native::HostAction) {
    native_pick_action_with_selected_data(
        banks,
        from,
        explicit,
        allow_air_fallback,
        script::native::minimal_selected_data_for_test(),
    )
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(super) fn native_pick_action_with_selected_data(
    banks: Vec<NamedBank>,
    from: WorldTile,
    explicit: Option<&str>,
    allow_air_fallback: bool,
    selected: Arc<api::game_data::SelectedGameData>,
) -> (script::SlotScript, script::native::HostAction) {
    use script::native::{ActionHandle, NativeTick, Script, ScriptFailure, ScriptFlow};
    use script::native_bank::{Select, SelectArgs};

    struct Selecting {
        args: Option<SelectArgs>,
        handle: Option<ActionHandle<Select>>,
    }
    impl Script for Selecting {
        fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            if let Some(args) = self.args.take() {
                self.handle = Some(
                    tick.actions
                        .begin::<Select>(args, &mut tick.cx)
                        .expect("begin Select action"),
                );
            }
            assert!(tick
                .actions
                .poll(
                    self.handle.as_ref().expect("Select action handle"),
                    &mut tick.cx,
                )
                .is_pending());
            Ok(ScriptFlow::Continue)
        }
    }
    let mut slot = script::SlotScript::new();
    slot.bind_incarnation(1);
    slot.start_test_script(
        Box::new(Selecting {
            args: Some(SelectArgs {
                facts: Arc::new(NamedBankFacts::from_banks(banks)),
                from,
                preferences: BankPreferences::default(),
                options: script::native::WalkOptions::default(),
                explicit: explicit.map(Arc::from),
                allow_air_fallback,
                return_to: None,
            }),
            handle: None,
        }),
        Some(selected),
    )
    .expect("start_test_script for Select replay");
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    slot.on_game_tick(&mut script::ScriptCtx {
        driver: &mut HeldDriver,
        tick: 1,
        here: Some((from.x, from.z, from.level)),
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: Some(&snapshot),
        obj_names: None,
        compiled: script::CompiledTick::default(),
    });
    let action = slot
        .take_native_action()
        .expect("real native Select request");
    assert!(action.live());
    (slot, action)
}
#[cfg(all(target_os = "linux", feature = "test-support"))]
/// The identity of one replayed bank-pick job.
pub(super) struct ReplayJob {
    request_id: u64,
    generation: u64,
    walking: bool,
}
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(super) fn request(
    world: &Arc<NavWorld>,
    job: ReplayJob,
    from: WorldTile,
    state: WorldState,
    native: Option<NativeBankPickInput>,
) -> Arc<BankPickRequest> {
    let ReplayJob {
        request_id,
        generation,
        walking,
    } = job;
    let facts = native
        .as_ref()
        .map(|native| Arc::clone(&native.request.facts))
        .unwrap_or_else(|| Arc::clone(world.named_bank_facts().expect("world named_bank_facts")));
    let from = native.as_ref().map_or(from, |native| native.request.from);
    let preferences = native
        .as_ref()
        .map_or_else(BankPreferences::default, |native| {
            native.request.preferences
        });
    let opts = FindOptions::default();
    let BankCandidates {
        order,
        target_count,
    } = super::bank_candidates(
        super::BankSearch {
            world,
            facts: &facts,
            state: &state,
            preferences,
            selected: None,
        },
        from,
        None,
        native.as_ref().map(|native| &native.request),
    );
    let lease = nav_planner::producer::lease(world).expect("nav_planner producer lease");
    let allow_mage_wilderness = native
        .as_ref()
        .is_some_and(|input| input.request.allow_mage_wilderness);
    let native = native.map(|native| NativePickContext {
        authority: native.authority,
        evidence: native.evidence,
        allow_air_fallback: native.request.allow_air_fallback,
        return_to: native.request.return_to,
        prereq_allow: script::native::PrereqAllow {
            dialogue: false,
            quest_start: false,
        },
        admission: Admission::from_decision(
            crate::walk_permissions::DangerLevel::Never.decide(
                Default::default(),
                Default::default(),
                nav_planner::zones::ZoneExempt::NONE,
            ),
            WalkAllow::default(),
            admission::RiskInput::default(),
            generation,
            false,
        ),
        world: Arc::clone(world),
    });
    let walk_generation = (walking && target_count != 0).then_some(generation);
    super::make_bank_pick_request(
        request_id,
        lease,
        facts,
        PickFrame {
            from,
            opts,
            state: Arc::new(state),
        },
        BankCandidates {
            order,
            target_count,
        },
        BankPickOrigin {
            walk_generation,
            native,
            allow_mage_wilderness,
        },
    )
}
#[cfg(all(target_os = "linux", feature = "test-support"))]
use api::identity::Deadline;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use api::work::{MonotonicClock, SharedCancellation, SliceBudget, SystemClock};
#[cfg(all(target_os = "linux", feature = "test-support"))]
use std::num::NonZeroU32;

#[cfg(all(target_os = "linux", feature = "test-support"))]
fn thread_runtime_ns() -> u64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .expect("Linux exports this thread's accumulated CPU runtime")
        .split_whitespace()
        .next()
        .expect("schedstat contains the CPU runtime")
        .parse()
        .expect("the CPU runtime is an unsigned nanosecond count")
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
struct FixedReplayClock(Instant);

#[cfg(all(target_os = "linux", feature = "test-support"))]
impl MonotonicClock for FixedReplayClock {
    fn now(&self) -> Instant {
        self.0
    }
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
struct MeasuredReplayClock {
    previous: std::cell::Cell<Option<Instant>>,
    largest_gap: std::cell::Cell<Duration>,
    reads: std::cell::Cell<u64>,
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
impl MonotonicClock for MeasuredReplayClock {
    fn now(&self) -> Instant {
        let now = Instant::now();
        if let Some(previous) = self.previous.replace(Some(now)) {
            self.largest_gap
                .set(self.largest_gap.get().max(now.duration_since(previous)));
        }
        self.reads.set(self.reads.get() + 1);
        now
    }
}

/// Replay the captured live Select input and write its per-job CPU evidence.
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub fn measures_captured_native_bank_pick_cpu() {
    let capture = read_bank_pick_capture();
    let state = decode_world_state(&capture["world_state"]);
    let [x, z, level]: [i32; 3] =
        serde_json::from_value(capture["from"].clone()).expect("decode from tile");
    let from = WorldTile { x, z, level };
    let explicit = capture["explicit_bank"]
        .as_str()
        .expect("explicit_bank string");
    let world = load_replay_world();
    let (slot, request) = captured_request(&world, from, explicit, state);
    let mode = std::env::var("BOT_BANK_PICK_CPU_MODE").unwrap_or_else(|_| "system".to_owned());
    assert!(matches!(
        mode.as_str(),
        "system" | "fixed" | "facade" | "checkpoint-gaps"
    ));
    if mode == "facade" {
        replay_facade(&request, &world, slot, &mode, [x, z, level], explicit);
    } else {
        replay_timed(&request, slot, &mode, [x, z, level], explicit);
    }
}

/// Decodes the captured live world state, which must carry no quest evidence.
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn decode_world_state(captured: &serde_json::Value) -> WorldState {
    assert!(captured["quest_evidence"].is_null());
    WorldState {
        inv: serde_json::from_value(captured["inv"].clone()).expect("decode inv"),
        worn: serde_json::from_value(captured["worn"].clone()).expect("decode worn"),
        inventory_ready: captured["inventory_ready"]
            .as_bool()
            .expect("inventory_ready bool"),
        equipment_ready: captured["equipment_ready"]
            .as_bool()
            .expect("equipment_ready bool"),
        allow_fetchable_worn: captured["allow_fetchable_worn"]
            .as_bool()
            .expect("allow_fetchable_worn bool"),
        stats: serde_json::from_value(captured["stats"].clone()).expect("decode stats"),
        combat_level: serde_json::from_value(captured["combat_level"].clone())
            .expect("decode combat_level"),
        varps: serde_json::from_value(captured["varps"].clone()).expect("decode varps"),
        quests: serde_json::from_value(captured["quests"].clone()).expect("decode quests"),
        map_members: captured["map_members"].as_bool().expect("map_members bool"),
        establishable: None,
        quest_evidence: None,
        loc_state: None,
        admit_unknown_quest_gates: false,
        bypass_quest: None,
    }
}

/// Reads the captured bank-pick input named by `BOT_BANK_PICK_CPU_INPUT`.
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn read_bank_pick_capture() -> serde_json::Value {
    let input_path = std::env::var_os("BOT_BANK_PICK_CPU_INPUT")
        .expect("set BOT_BANK_PICK_CPU_INPUT to the captured live selection input");
    let capture: serde_json::Value = serde_json::from_slice(
        &std::fs::read(input_path).expect("read BOT_BANK_PICK_CPU_INPUT capture"),
    )
    .expect("parse BOT_BANK_PICK_CPU_INPUT JSON");
    assert_eq!(capture["schema"], 1);
    assert_eq!(capture["preferences"], "default");
    assert_eq!(capture["walk_options"], "default");
    capture
}

/// Loads the immutable navpack named by `BOT_BANK_PICK_CPU_NAVPACK`, bound to R289 game data.
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn load_replay_world() -> Arc<NavWorld> {
    let pack = std::env::var_os("BOT_BANK_PICK_CPU_NAVPACK")
        .expect("set BOT_BANK_PICK_CPU_NAVPACK to the same immutable live navpack");
    let loaded = NavWorld::load_pack(std::path::Path::new(&pack)).expect("load navpack");
    loaded
        .bind_named_bank_facts(
            &api::game_data::for_revision(api::selected::ClientRevision::R289)
                .expect("R289 game data"),
        )
        .expect("bind named bank facts");
    Arc::new(loaded)
}

/// The captured Select as one production bank-pick request with its native input.
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn captured_request(
    world: &Arc<NavWorld>,
    from: WorldTile,
    explicit: &str,
    state: WorldState,
) -> (script::SlotScript, Arc<BankPickRequest>) {
    let (slot, action) = native_pick_action(
        world
            .named_bank_facts()
            .expect("named bank facts bound")
            .banks()
            .to_vec(),
        from,
        Some(explicit),
        false,
    );
    let authority = action.authority();
    let script::native::HostEffect::BankPick(native_request) = action.effect else {
        panic!("the CPU replay must use the actual native Select action");
    };
    let evidence = EvidenceStamp {
        run: authority.run(),
        tick: 1,
        sequence: 1,
    };
    let request = request(
        world,
        ReplayJob {
            request_id: authority.request_id().get(),
            generation: 1,
            walking: false,
        },
        from,
        state,
        Some(NativeBankPickInput {
            request: native_request,
            authority,
            evidence,
        }),
    );
    assert!(request.native.is_some());
    assert!(request.walk_generation.is_none());
    (slot, request)
}

/// Writes the CPU evidence to `BOT_BANK_PICK_CPU_OUT` and logs it via host_log.
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn write_evidence(output: &serde_json::Value) {
    let out = std::env::var_os("BOT_BANK_PICK_CPU_OUT")
        .expect("set BOT_BANK_PICK_CPU_OUT to the CPU evidence path");
    std::fs::write(
        out,
        serde_json::to_vec_pretty(output).expect("serialize CPU output JSON"),
    )
    .expect("write BOT_BANK_PICK_CPU_OUT");
    api::host_log!(
        stderr;
        api::hostlog::Category::Lifecycle,
        api::hostlog::Level::Info,
        "bank_pick_captured_cpu {output}"
    );
}

/// The synchronous facade replay: one `legacy_calculate` on the current thread.
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn replay_facade(
    request: &BankPickRequest,
    world: &NavWorld,
    slot: script::SlotScript,
    mode: &str,
    from: [i32; 3],
    explicit: &str,
) {
    let [x, z, level] = from;
    let wall_started = Instant::now();
    let cpu_started = thread_runtime_ns();
    let result = request.legacy_calculate(world, false);
    let output = serde_json::json!({
        "schema": 1,
        "mode": mode,
        "capture": "current synchronous facade from the captured live native Select input",
        "cpu_source": "/proc/thread-self/schedstat runtime_ns",
        "cpu_scope": "current-thread synchronous facade calculation",
        "excludes": "pack loading, game-data binding, input decoding and native action construction",
        "from": [x, z, level],
        "explicit_bank": explicit,
        "cpu_ns": thread_runtime_ns()
            .checked_sub(cpu_started)
            .expect("thread CPU runtime monotonic"),
        "wall_ns": wall_started.elapsed().as_nanos(),
        "result_kind": format!("{:?}", result.kind),
        "has_route": result.route.is_some(),
        "selected": format!(
            "{:?}",
            request.selected(&PickResult::plain(
                result.index,
                result.access_tile,
                result.kind,
            ))
        ),
    });
    write_evidence(&output);
    assert_eq!(result.kind, PickKind::Reachable);
    assert_eq!(
        request.facts.as_ref().expect("request bank facts").banks()
            [result.index.expect("reachable bank index")]
        .name,
        explicit
    );
    drop(slot);
}

/// The product worker replay under the clock named by `mode`, with its slice
/// timings and CPU evidence.
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn replay_timed(
    request: &Arc<BankPickRequest>,
    slot: script::SlotScript,
    mode: &str,
    from: [i32; 3],
    explicit: &str,
) {
    let [x, z, level] = from;
    let fixed_clock = FixedReplayClock(Instant::now());
    let measured_clock = MeasuredReplayClock {
        previous: std::cell::Cell::new(None),
        largest_gap: std::cell::Cell::new(Duration::ZERO),
        reads: std::cell::Cell::new(0),
    };
    let clock: &dyn MonotonicClock = match mode {
        "fixed" => &fixed_clock,
        "checkpoint-gaps" => &measured_clock,
        _ => &SystemClock,
    };
    let wall_started = Instant::now();
    let cpu_started = thread_runtime_ns();
    let (input, preflights) = request
        .work_input(1, false, "test")
        .expect("build bank pick work_input");
    let charge_bytes = input.charge.total_bytes().expect("charge total_bytes");
    let mut worker = AdmittedBankPickJob::for_job(
        "test",
        BankPickJob {
            generation: 1,
            request: Arc::clone(request),
            deadline: None,
        },
        input,
        preflights,
    );
    let run = run_slices(&mut worker, clock);
    let cpu_ns = thread_runtime_ns()
        .checked_sub(cpu_started)
        .expect("thread CPU runtime monotonic");
    let wall_ns = wall_started.elapsed().as_nanos();
    let selected = request.selected(&run.result);
    let output = serde_json::json!({
        "schema": 1,
        "mode": mode,
        "clock_reads": measured_clock.reads.get(),
        "largest_checkpoint_gap_ns": measured_clock.largest_gap.get().as_nanos(),
        "capture": "one production BankPickWorkerJob from the captured live native Select input",
        "cpu_source": "/proc/thread-self/schedstat runtime_ns",
        "cpu_scope": "current-thread preflight, worker construction and cooperative steps",
        "excludes": "pack loading, game-data binding, input decoding and native action construction",
        "deadline": "isolated CPU replay has no live deadline; the product live window remains 5000 ms",
        "from": [x, z, level],
        "explicit_bank": explicit,
        "cpu_ns": cpu_ns,
        "wall_ns": wall_ns,
        "charge_bytes": charge_bytes,
        "slices": run.slices,
        "largest_slice_ns": run.largest_slice.as_nanos(),
        "selected": format!("{selected:?}"),
        "result_kind": format!("{:?}", run.result.kind),
        "result_bytes": run
            .result
            .owner_result_bytes()
            .expect("owner_result_bytes"),
    });
    write_evidence(&output);
    assert_eq!(run.result.kind, PickKind::Reachable);
    let index = run.result.index.expect("the actual search returns a bank");
    assert_eq!(
        request.facts.as_ref().expect("request bank facts").banks()[index].name,
        explicit
    );
    assert!(charge_bytes <= BANK_PICK_JOB_BYTES);
    drop(slot);
}

/// The product worker's result and its slice bookkeeping.
#[cfg(all(target_os = "linux", feature = "test-support"))]
struct SliceRun {
    result: PickResult,
    slices: u64,
    largest_slice: Duration,
}

/// Steps `worker` to completion in bounded slices, timing each one.
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn run_slices(worker: &mut AdmittedBankPickJob, clock: &dyn MonotonicClock) -> SliceRun {
    let cancellation = SharedCancellation::new();
    let mut slices = 0;
    let mut largest_slice = Duration::ZERO;
    let result = loop {
        assert!(
            slices < 100_000,
            "the replay exceeded its finite slice bound"
        );
        let budget = SliceBudget::new(
            NonZeroU32::new(64).expect("non-zero slice budget"),
            Deadline::after(clock.now(), Duration::from_millis(10)),
        );
        let mut context = StepContext::new(clock, budget, &cancellation);
        let slice_started = Instant::now();
        let outcome = worker.step(&mut context);
        largest_slice = largest_slice.max(slice_started.elapsed());
        slices += 1;
        match outcome {
            StepOutcome::Yielded => {}
            StepOutcome::Completed(result) => break result,
            StepOutcome::Failed(never) => match never {},
        }
    };
    SliceRun {
        result,
        slices,
        largest_slice,
    }
}
