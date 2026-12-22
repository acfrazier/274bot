use super::*;
use script::bank::request::{BankSeatArgs, BankSeatOperation};
use script::ctx::test_support::NullDriver;
use script::native::request::NativeKind;
use script::native::seat_rows::{DecodedSeatBatch, QueuedSeatBatch, SeatStartArgs, SeatStartInput};
use script::surface::test_support::{StubSurfaceCard, StubSurfaceFactory, StubSurfaceOperation};
use script::surface::{SurfaceReady, SurfaceStart};

#[test]
fn posted_bank_start_reaches_dispatch_between_ticks_without_a_second_game_tick() {
    let factory = Arc::new(StubSurfaceFactory::new());
    let mut slot = SlotScript::new();
    slot.bind_incarnation(1);
    slot.bind_surface_factory(factory.clone());
    let data = serde_json::from_value(serde_json::json!({
        "schema_version": 5, "revision": 289, "items": [], "consumption": [], "pickpocket": []
    }))
    .expect("selected revision");
    slot.start_surface(SurfaceStart {
        card: Arc::new(StubSurfaceCard),
        settings_bag: None,
        game_data: Some(Arc::new(data)),
        named_banks: Arc::default(),
        loadouts: Arc::default(),
        wilderness_rules: script::surface::no_wilderness(),
    })
    .expect("start");
    let surface = factory.last_run().expect("surface");
    surface.set_readiness(SurfaceReady::Ready);
    assert_eq!(
        slot.poll_start(),
        script::StartPoll::Settled(script::StartOutcome::Ready)
    );
    let mut frame = ObserveFrame {
        name: "alice",
        up: true,
        tick_edge: true,
        wait_families_dirty: false,
        tick: 10,
        here: Some((3185, 3436, 0)),
        inv: None,
        state: None,
        bank_memory: None,
        npc_boxes: None,
        obj_names: None,
        scripts: &Default::default(),
        nav: &Arc::new(NavCell::default()),
        world: &None,
        hold: false,
        guardian_hold: false,
        ours: false,
        guardian_active_event: None,
        canlight: None,
        slot_input: None,
        cache: None,
        obj_names_arc: None,
        service_arm: None,
        teams: None,
        statuses: None,
        cure_poison: Default::default(),
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        file: None,
    };
    let mut snap = GameSnapshot::new();
    snap.seed_ingame(2);
    snap.seed_bank_observation(5382, 7, Some(Vec::new()), Vec::new());
    let mut snapshot = SnapshotArgument::from(&mut snap);
    let mut driver = NullDriver::default();
    observe_script_slot(
        &frame,
        &mut driver,
        &mut snapshot,
        &mut slot,
        &mut ObservePassState::default(),
    );
    let run = slot.seat_for_test().expect("running seat").run();
    surface.queue_seat_batches([QueuedSeatBatch {
        generation: 0,
        observed_walk_outcome_seq: 0,
        batch: DecodedSeatBatch {
            consumed_terminal_seq: 0,
            starts: vec![SeatStartInput {
                id: api::identity::RequestId::isolate(1).expect("id"),
                parent: None,
                run: run.run,
                session: run.session,
                kind: NativeKind::BankPlan,
                args: SeatStartArgs::Bank(BankSeatArgs::new(BankSeatOperation::Close)),
            }],
            decisions: Vec::new(),
            cancels: Vec::new(),
            mirror_revokes: Vec::new(),
            reqs: Vec::new(),
        },
        machine_events: Vec::new(),
        held_waits: Default::default(),
        held_fold: false,
    }]);
    frame.tick_edge = false;
    let mut pass = ObservePassState::default();
    observe_script_slot(&frame, &mut driver, &mut snapshot, &mut slot, &mut pass);
    assert!(pass.has_native_actions);
    assert!(matches!(
        slot.take_native_action().expect("first click").effect,
        script::native::HostEffect::Interaction(script::interact::InteractReq::Close)
    ));
    assert_eq!(
        surface
            .operations()
            .iter()
            .filter(|op| matches!(op, StubSurfaceOperation::OnGameTickAt { .. }))
            .count(),
        1
    );
}
