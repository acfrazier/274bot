#![cfg(feature = "test-hooks")]

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
use api::native_input::NativeInputAuthority;

use script::{
    native::recovery_hints::{HintTile, RecoveryHintsCell},
    native::snapshot_source::{
        BankSelectionInput, NativeFactsInput, ReachViewInput, SnapshotInput,
    },
    surface::{
        test_support::{SnapshotAcceptance, StubSurfaceFactory, StubSurfaceOperation},
        LentOutcome, PostedSnapshotFacts, RouteInspectIdentities, SurfaceCard, SurfaceFamily,
        SurfaceKind, SurfaceReady, SurfaceStart, SurfaceWake,
    },
    CompiledTick, RunState, ScriptCtx, SlotScript, StartOutcome, StartPoll,
};
use std::{any::Any, sync::Arc, time::Instant};

#[derive(Debug)]
struct TestCard;

impl SurfaceCard for TestCard {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::Js
    }

    fn family(&self) -> Option<SurfaceFamily> {
        None
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn start() -> SurfaceStart {
    SurfaceStart {
        card: Arc::new(TestCard),
        settings_bag: None,
        game_data: None,
        named_banks: Arc::new(api::named_banks::NamedBankFacts::default()),
        loadouts: Arc::from([]),
        wilderness_rules: script::surface::no_wilderness(),
    }
}

fn start_slot(slot: &mut SlotScript, factory: &Arc<StubSurfaceFactory>) {
    let surface_factory: Arc<dyn script::surface::SurfaceFactory> = factory.clone();
    slot.bind_surface_factory(surface_factory);
    slot.start_surface(start()).expect("stub surface start");
    let run = factory.last_run().expect("factory spawned a run");
    run.set_readiness(SurfaceReady::Ready);
    assert_eq!(slot.poll_start(), StartPoll::Settled(StartOutcome::Ready));
    assert_eq!(slot.state(), RunState::Running);
    assert!(slot.surface_active());
}

fn empty_snapshot(tick: u64) -> SnapshotInput<'static> {
    SnapshotInput {
        tick,
        here: None,
        ingame: true,
        inv: &[],
        inv_size: 0,
        stats: &[],
        booths: &[],
        nearest_booth: None,
        banks: &[],
        bank: &[],
        bank_side: &[],
        bank_open: false,
        bank_loaded: false,
        bank_generation: 0,
        count_dialog_open: false,
        withdraw_x_result_seq: 0,
        withdraw_x_result: false,
        bank_op_result_seq: 0,
        bank_op_result: false,
        hold: false,
        ours: false,
        npcs: &[],
        locs: &[],
        players: &[],
        ground: &[],
        equipment: &[],
        chat_open: false,
        chat_continue: false,
        chat_text: None,
        chat_options: &[],
        side_tab: -1,
        varps: &[],
        combat_styles: &[],
        run_energy: 0,
        run_enabled: false,
        retaliate_enabled: false,
        my_name: None,
        in_combat: false,
        animating: false,
        main_modal_id: -1,
        chat_modal_id: -1,
        make_products: &[],
        side_tab_ifaces: &[],
        spell_buttons: &[],
        chat_lines: &[],
        bank_note_on: -1,
        bank_note_off: -1,
        scene_state: 2,
        weight: 0,
        combat_level: 0,
        camera_yaw: 0,
        camera_pitch: 0,
        teleports_enabled: false,
        self_slot: 0,
        trade_offer_open: false,
        trade_confirm_open: false,
        trade_partner: None,
        trade_mine: &[],
        trade_theirs: &[],
        trade_side: &[],
        trade_accept_id: -1,
        trade_decline_id: -1,
        shop_open: false,
        shop_stock: &[],
        reach: ReachViewInput::UNAVAILABLE,
        attacked_by_player: false,
        self_target_kind: 0,
        self_target_index: -1,
        widgets: &[],
        user_move_intent_seq: 0,
        walk_outcome_cancel_reason: Default::default(),
    }
}

fn populated_facts() -> PostedSnapshotFacts {
    PostedSnapshotFacts {
        withdraw_x_result_seq: 11,
        bank_op_result_seq: 12,
        walk_outcome_seq: 13,
        bank_selection: BankSelectionInput {
            request_id: 14,
            generation: 15,
            bank_index: 2,
            kind: 3,
        },
        route_inspect: RouteInspectIdentities {
            latest: (21, 22, 23),
            prev: (31, 32, 33),
            replaced_id: 41,
            replaced_prev_id: 42,
            refused: [51, 52, 53],
        },
    }
}

#[test]
fn watchdog_restart_hints_are_isolated_between_slots_sharing_a_factory() {
    let factory = Arc::new(StubSurfaceFactory::new());
    let mut slot_a = SlotScript::new();
    let mut slot_b = SlotScript::new();
    start_slot(&mut slot_a, &factory);
    start_slot(&mut slot_b, &factory);

    let run_a = factory.run(0).expect("slot A run");
    let run_b = factory.run(1).expect("slot B run");
    let hints_a = run_a.recovery_hints();
    let hints_b = run_b.recovery_hints();
    assert!(!Arc::ptr_eq(&hints_a, &hints_b));
    assert!(!hints_a.pending());
    assert!(!hints_b.pending());

    slot_a
        .restart_from_identity(Instant::now())
        .expect("watchdog restart of slot A");
    assert!(hints_a.pending());
    assert!(!hints_b.pending());
    assert!(run_a.stop_called());
    assert!(!slot_a.surface_active());
    assert_eq!(slot_a.state(), RunState::Stopping);
    assert!(slot_b.surface_active());
    let _ = slot_a.poll_start();
    let restarted_a = factory.run(2).expect("slot A restarted run");
    assert_eq!(factory.spawn_attempts(), 3);
    restarted_a.set_readiness(SurfaceReady::Ready);
    assert_eq!(slot_a.poll_start(), StartPoll::NotOwed);
    assert_eq!(slot_a.state(), RunState::Running);
    assert!(!hints_b.pending());
}

#[test]
fn same_slot_watchdog_restart_preserves_hint_cell_and_anchor() {
    let factory = Arc::new(StubSurfaceFactory::new());
    let mut slot = SlotScript::new();
    start_slot(&mut slot, &factory);
    let original = factory.run(0).expect("original run");
    let hints: Arc<RecoveryHintsCell> = original.recovery_hints();
    let anchor = HintTile {
        x: 3200,
        z: 3201,
        level: 2,
    };
    hints.set_anchor(Some(anchor));

    slot.restart_from_identity(Instant::now())
        .expect("watchdog restart");
    assert!(hints.pending());
    assert!(original.stop_called());

    // Stub stop receipts are synchronous. Lifecycle polling resolves the queued restart.
    let _ = slot.poll_start();
    let replacement = factory.run(1).expect("restart spawned a replacement run");
    assert_eq!(factory.spawn_attempts(), 2);
    let replacement_hints = replacement.recovery_hints();
    assert!(Arc::ptr_eq(&hints, &replacement_hints));
    assert_eq!(replacement_hints.anchor(), Some(anchor));
    assert!(replacement_hints.pending());
    replacement.set_readiness(SurfaceReady::Ready);
    assert_eq!(slot.poll_start(), StartPoll::NotOwed);
    assert_eq!(slot.state(), RunState::Running);
    assert!(slot.surface_active());
}

#[test]
fn refused_typed_snapshot_keeps_the_active_run_and_clears_facts() {
    let factory = Arc::new(StubSurfaceFactory::new());
    let mut slot = SlotScript::new();
    start_slot(&mut slot, &factory);
    let run = factory.last_run().expect("active run");
    run.set_posted_facts(Some(populated_facts()));
    run.set_snapshot_acceptance(SnapshotAcceptance {
        delta: false,
        wake: true,
    });
    assert!(slot.posted_snapshot_facts().is_some());

    let accepted = slot.post_snapshot_delta(&empty_snapshot(1), NativeFactsInput::default(), false);
    assert!(!accepted);
    assert!(slot.surface_active());
    assert_eq!(slot.state(), RunState::Running);
    assert_eq!(factory.spawn_attempts(), 1);
    assert!(!run.stop_called());
    assert_eq!(slot.posted_snapshot_facts(), None);
}

#[test]
fn populated_posted_fact_reads_and_host_comparisons_allocate_nothing() {
    let factory = Arc::new(StubSurfaceFactory::new());
    let mut slot = SlotScript::new();
    start_slot(&mut slot, &factory);
    let run = factory.last_run().expect("active run");
    let expected = populated_facts();
    run.set_posted_facts(Some(expected));

    let compare_host_facts = |facts: Option<PostedSnapshotFacts>| {
        facts.is_some_and(|last| {
            let route = last.route_inspect;
            last.bank_selection
                == (BankSelectionInput {
                    request_id: 14,
                    generation: 15,
                    bank_index: 2,
                    kind: 3,
                })
                && last.withdraw_x_result_seq == 11
                && last.bank_op_result_seq == 12
                && last.walk_outcome_seq == 13
                && (route.latest.0, route.latest.1, route.latest.2) == (21, 22, 23)
                && (route.prev.0, route.prev.1, route.prev.2) == (31, 32, 33)
                && route.replaced_id == 41
                && route.replaced_prev_id == 42
                && route.refused == [51, 52, 53]
        })
    };

    let mut comparisons = (false, false, false);
    let info = allocation_counter::measure(|| {
        let first = slot.posted_snapshot_facts();
        let second = slot.posted_snapshot_facts();
        let third = slot.posted_snapshot_facts();
        comparisons = (
            compare_host_facts(first),
            compare_host_facts(second),
            compare_host_facts(third),
        );
    });
    assert_eq!(info.count_total, 0, "fact reads and comparisons allocate");
    assert_eq!(
        info.bytes_total, 0,
        "fact reads and comparisons allocate bytes"
    );
    assert_eq!(comparisons, (true, true, true));
    assert_eq!(run.posted_facts_reads(), 3);
}

#[test]
fn session_boundaries_clear_posted_facts_without_replacing_the_run() {
    use script::surface::test_support::StubSurfaceOperation;

    for reconnect in [false, true] {
        let factory = Arc::new(StubSurfaceFactory::new());
        let mut slot = SlotScript::new();
        start_slot(&mut slot, &factory);
        let run = factory.last_run().expect("active run");
        run.set_posted_facts(Some(populated_facts()));
        slot.store_last_world_id(Some(123));
        assert!(slot.posted_snapshot_facts().is_some());

        if reconnect {
            let _ = slot.reconnect_session_work();
        } else {
            slot.reset_session_work();
        }

        assert_eq!(slot.posted_snapshot_facts(), None);
        assert_eq!(slot.last_world_id(), None);
        assert!(slot.surface_active());
        assert_eq!(factory.spawn_attempts(), 1);
        assert!(!run.stop_called());
        let calls = run
            .operations()
            .into_iter()
            .filter(|operation| {
                if reconnect {
                    matches!(operation, StubSurfaceOperation::ReconnectSessionWork(_))
                } else {
                    matches!(operation, StubSurfaceOperation::ResetSessionWork(_))
                }
            })
            .count();
        assert_eq!(calls, 1, "one run receives one session boundary");
    }
}

struct NoPacketDriver;

impl api::interact::Driver for NoPacketDriver {
    fn set_menu(&mut self, _: i32, _: i32, _: i32, _: i32, _: i32) {}

    fn do_action(&mut self, _: i32) -> bool {
        false
    }

    fn dispatch_native_menu(
        &mut self,
        _: &api::snapshot::GameSnapshot,
        _: api::interact::NativeMenuTarget<'_>,
    ) -> Result<(), api::interact::SendReason> {
        Err(api::interact::SendReason::MenuUnavailable)
    }

    fn try_move(
        &mut self,
        _: i32,
        _: i32,
        _: i32,
        _: i32,
        _: bool,
        _: i32,
        _: i32,
        _: i32,
        _: i32,
        _: i32,
        _: i32,
    ) -> bool {
        false
    }

    fn local_route(&self) -> Option<(i32, i32)> {
        None
    }

    fn build_base(&self) -> (i32, i32) {
        (0, 0)
    }

    fn loc_typecode(&self, _: i32, _: i32) -> Option<i32> {
        None
    }

    fn send_packet(&mut self, _: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        Err(api::prot::PacketError::InvalidShape("no packet channel"))
    }

    fn login(&mut self, _: &str, _: &str, _: bool) -> bool {
        false
    }
}

#[test]
fn lent_slot_dispatches_original_borrow_and_honors_pause_gate() {
    let factory = Arc::new(StubSurfaceFactory::new());
    let mut slot = SlotScript::new();
    start_slot(&mut slot, &factory);
    let run = factory.last_run().expect("active run");
    run.set_lent_delivery(true);
    let input = empty_snapshot(87);
    let identity = (&input as *const SnapshotInput<'_>) as usize as u64;
    let authority_identity = slot.native_input().lock().identity();
    let mut driver = NoPacketDriver;
    let mut ctx = ScriptCtx {
        driver: &mut driver,
        tick: 87,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: None,
        obj_names: None,
        compiled: CompiledTick::default(),
    };
    assert_eq!(
        slot.on_game_tick_lent(&mut ctx, false, &input, NativeFactsInput::default()),
        LentOutcome::Accepted
    );
    assert!(run
        .operations()
        .contains(&StubSurfaceOperation::DispatchLent {
            wake: SurfaceWake::Tick { held: false },
            held: false,
            tick: 87,
            input_identity: identity,
            authority_identity,
            has_progress: false,
        }));
    run.take_operations();
    slot.pause();
    assert_eq!(
        slot.on_game_tick_lent(&mut ctx, false, &input, NativeFactsInput::default()),
        LentOutcome::Refused
    );
    assert!(
        !run.operations()
            .iter()
            .any(|call| matches!(call, StubSurfaceOperation::DispatchLent { .. })),
        "paused slot cannot enter the synchronous run"
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
fn slot_native_input_authority_survives_run_context_replacement() {
    let mut slot = SlotScript::new();
    drop(slot.native_input());
    let authority = NativeInputAuthority::new();
    slot.bind_native_input(Arc::clone(&authority));
    assert!(Arc::ptr_eq(&authority, &slot.native_input()));

    let factory = Arc::new(StubSurfaceFactory::new());
    start_slot(&mut slot, &factory);
    assert!(Arc::ptr_eq(&authority, &slot.native_input()));
}

/// The measured `SlotScript` layout of each checked target, with the 64 B
/// struct headroom (`engineering.md` §3). Linux: the 1624 B parent layout
/// precedes the Luau factory entry and the test-only Luau wait counters; the
/// 64 B allowance covers those additions. macOS aarch64: 1688 B with
/// test-hooks (1672 B without), measured 2026-12-05 at `c496e75a3`.
/// `slot.rs` checks the same targets without test-hooks.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
const SLOT_LAYOUT_CEILING: usize = 1624 + 64;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const SLOT_LAYOUT_CEILING: usize = 1688 + 64;

#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[test]
fn slot_size_stays_within_the_measured_target_layout() {
    let actual = std::mem::size_of::<SlotScript>();
    println!(
        "Prerequisite-aware SlotScript layout: {actual} bytes (ceiling {SLOT_LAYOUT_CEILING})"
    );
    assert!(
        actual <= SLOT_LAYOUT_CEILING,
        "the surface slot grew past its measured size plus 64 B: {actual} > {SLOT_LAYOUT_CEILING}"
    );
}

/// A run that ended itself reports why. One its runtime failed ends Failed
/// with the failure's code; one whose script asked to stop ends Stopped.
#[test]
fn a_run_its_runtime_failed_ends_failed_and_a_requested_stop_ends_stopped() {
    use script::surface::ScriptStopReceipt;
    use script::ScriptTerminalState;

    let end = |receipt: ScriptStopReceipt| {
        let factory = Arc::new(StubSurfaceFactory::new());
        let mut slot = SlotScript::new();
        start_slot(&mut slot, &factory);
        let run = factory.last_run().expect("factory spawned a run");
        run.set_terminal(true, Some(receipt));
        slot.drain_logs();
        assert!(run.stop_called(), "the ended run is retired");
        let receipt = slot.lifecycle_receipt().expect("the run left a receipt");
        (
            receipt.state,
            receipt.tick,
            receipt.reason,
            slot.last_error().map(str::to_owned),
        )
    };

    assert_eq!(
        end(ScriptStopReceipt {
            tick: 9,
            reason: "the script used more than 64 MiB of JavaScript heap".into(),
            failure: Some("js-memory"),
        }),
        (
            ScriptTerminalState::Failed,
            9,
            "js-memory: the script used more than 64 MiB of JavaScript heap".into(),
            Some("js-memory: the script used more than 64 MiB of JavaScript heap".into()),
        )
    );
    assert_eq!(
        end(ScriptStopReceipt {
            tick: 4,
            reason: "out of logs".into(),
            failure: None,
        }),
        (
            ScriptTerminalState::Stopped,
            4,
            "out of logs".into(),
            Some("script requested stop on tick 4: out of logs".into()),
        )
    );
}
