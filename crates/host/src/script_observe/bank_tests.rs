use super::*;
use api::snapshot::{
    ActorView, HitmarkView, HitmarksView, ItemActionFamily, ItemContainer, ItemView,
    LocalPlayerView, NpcView, PlayerView, ShopView, StatView, TransmissionReadiness,
    WorldStateView, WorldTile,
};
use script::bank::request::{BankSeatArgs, BankSeatOperation};
use script::ctx::test_support::NullDriver;
use script::interact::InteractReq;
use script::native::request::NativeKind;
use script::native::seat_rows::{DecodedSeatBatch, QueuedSeatBatch, SeatStartArgs, SeatStartInput};
use script::native::HostEffect;
use script::native_shop::{ShopBuyByIdArgs, ShopSeatArgs};
use script::surface::test_support::{StubSurfaceCard, StubSurfaceFactory, StubSurfaceOperation};
use script::surface::SurfaceWake;
use script::surface::{SurfaceReady, SurfaceStart};

#[test]
fn posted_bank_start_reaches_dispatch_between_ticks_without_a_second_game_tick() {
    assert!(matches!(
        admission(
            false,
            true,
            NativeKind::BankPlan,
            SeatStartArgs::Bank(BankSeatArgs::new(BankSeatOperation::Close)),
        ),
        HostEffect::Interaction(InteractReq::Close)
    ));
}

#[test]
fn lent_bank_closes_on_its_admission_tick() {
    assert!(matches!(
        admission(
            true,
            false,
            NativeKind::BankPlan,
            SeatStartArgs::Bank(BankSeatArgs::new(BankSeatOperation::Close)),
        ),
        HostEffect::Interaction(InteractReq::Close)
    ));
}

#[test]
fn posted_and_lent_shop_buy_on_their_admission_tick() {
    for lent in [false, true] {
        let args = SeatStartArgs::Shop(ShopSeatArgs::ById(ShopBuyByIdArgs {
            item_id: 2347.0,
            quantity: 1.0,
        }));
        assert!(matches!(
            admission(lent, false, NativeKind::Shop, args),
            HostEffect::Interaction(InteractReq::ShopButton {
                id: 2347,
                chunk: 1,
                ..
            })
        ));
    }
}

#[test]
fn posted_cast_targets_the_npc_on_its_admission_tick() {
    let args = SeatStartArgs::CastNpc(script::combat::CastNpcRequest {
        index: 7,
        component_id: 1152,
    });
    assert!(matches!(
        admission(false, false, NativeKind::CastNpc, args),
        HostEffect::Interaction(InteractReq::UseWidgetOn {
            index: Some(7),
            target_id: Some(1),
            component_id: 1152,
            ..
        })
    ));
}

#[test]
fn lent_acquire_selects_item_mode_for_withdrawal_on_its_admission_tick() {
    let args = SeatStartArgs::Acquire(script::acquire::seat::AcquireSeatArgs {
        item: "hammer".into(),
        qty: 1,
        method: script::acquire::AcquireMethod::Bank,
        walk: Default::default(),
        dry_run: false,
    });
    assert!(matches!(
        admission(true, false, NativeKind::Acquire, args),
        HostEffect::Interaction(InteractReq::SetNoteMode { on: false })
    ));
}

fn admission(lent: bool, between_ticks: bool, kind: NativeKind, args: SeatStartArgs) -> HostEffect {
    let factory = Arc::new(StubSurfaceFactory::new());
    let mut slot = SlotScript::new();
    slot.bind_incarnation(1);
    slot.bind_surface_factory(factory.clone());
    let data = serde_json::from_value(serde_json::json!({
        "schema_version": 5, "revision": 289, "consumption": [], "pickpocket": [],
        "items": [{
            "id": 2347, "name": "Hammer", "alias": "hammer", "cost": 1,
            "stackable": false, "members": false, "certificate_link": -1,
            "certificate_template": -1, "wear_position": -1, "wear_position_2": -1,
            "wear_position_3": -1, "worn_model": false, "tradeable": true,
            "stack_variant": false
        }],
        "spells": [{
            "name": "Wind Strike", "source_row": "wind_strike", "ssb": 0,
            "component_id": 1152, "autocast_selectable": true, "level": 1,
            "continue_by_autocast": true, "impact_spotanim": -1, "runes": []
        }]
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
    surface.set_lent_delivery(lent);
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
    let mut snap = ready_snapshot(kind);
    let mut snapshot = SnapshotArgument::from(&mut snap);
    let mut driver = NullDriver::default();
    if between_ticks {
        observe_script_slot(
            &frame,
            &mut driver,
            &mut snapshot,
            &mut slot,
            &mut ObservePassState::default(),
        );
        frame.tick_edge = false;
    }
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
                kind,
                args,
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
    let mut pass = ObservePassState::default();
    observe_script_slot(&frame, &mut driver, &mut snapshot, &mut slot, &mut pass);
    assert!(pass.has_native_actions, "{kind:?} lent={lent}");
    let first = slot.take_native_action().expect("first click");
    assert!(slot.take_native_action().is_none());
    frame.tick_edge = false;
    frame.wait_families_dirty = true;
    observe_script_slot(
        &frame,
        &mut driver,
        &mut snapshot,
        &mut slot,
        &mut ObservePassState::default(),
    );
    assert!(slot.take_native_action().is_none());
    let mut wakes = Vec::new();
    for op in surface.operations() {
        match op {
            StubSurfaceOperation::OnGameTickAt { tick, .. } => wakes.push((tick, false)),
            StubSurfaceOperation::OnSnapshotChangeAt { tick, .. } => wakes.push((tick, true)),
            StubSurfaceOperation::DispatchLent { tick, wake, .. } => match wake {
                SurfaceWake::Tick { .. } => wakes.push((tick, false)),
                SurfaceWake::Evidence => wakes.push((tick, true)),
                SurfaceWake::SeatPage { .. } => panic!("re-entered lent surface"),
            },
            _ => {}
        }
    }
    assert_eq!(wakes, [(10, false), (10, true)]);
    first.effect
}

fn ready_snapshot(kind: NativeKind) -> GameSnapshot {
    let mut snap = GameSnapshot::new();
    snap.seed_ingame(2);
    snap.seed_tick(10);
    snap.seed_inventory(Vec::new(), 28);
    snap.seed_equipment(Vec::new());
    snap.seed_transmission_ready(TransmissionReadiness {
        inventory: true,
        bank_side: kind != NativeKind::Shop,
    });
    let hammer = ItemView {
        def: api::obj_names::ItemDefView {
            id: 2347,
            name: Some("Hammer".into()),
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container: ItemContainer::ShopStock,
        action_family: ItemActionFamily::Component,
        slot: 0,
        count: 5,
        actions: vec![Some("Value".into()), Some("Buy 1".into())],
        component_id: 3900,
    };
    match kind {
        NativeKind::Shop => snap.seed_shop(ShopView {
            open: true,
            server_closes: 0,
            stock: vec![hammer],
            player: Vec::new(),
            player_available: true,
        }),
        NativeKind::CastNpc => seed_cast(&mut snap),
        _ => {
            let row = ItemView {
                component_id: 5382,
                container: ItemContainer::Bank,
                actions: vec![Some("Withdraw 1".into())],
                ..hammer
            };
            snap.seed_bank_observation(5382, 7, Some(vec![row]), Vec::new());
            snap.seed_inventory_packet_generations(Some(7), Some(7));
        }
    }
    snap
}

fn seed_cast(snap: &mut GameSnapshot) {
    let tile = WorldTile::new(3185, 3436, 0);
    snap.seed_tile(tile);
    snap.seed_world(WorldStateView {
        map_base_x: 3136,
        map_base_z: 3392,
        level: 0,
        members: false,
        multi_combat: false,
        player_count: 1,
        npc_count: 1,
        cycle: 300,
    });
    snap.seed_stats(vec![StatView {
        index: 6,
        name: "Magic".into(),
        base: 10,
        effective: 10,
        xp: 1154,
        used: true,
    }]);
    snap.seed_hitmarks(HitmarksView {
        marks: [HitmarkView {
            kind: 0,
            value: 0,
            cycle: 0,
        }; 4],
        loop_cycle: 300,
    });
    snap.seed_local_player(LocalPlayerView {
        player: PlayerView {
            index: 0,
            network: tile,
            actor: ActorView {
                name: Some("alice".into()),
                actions: Vec::new(),
                tile,
                distance: 0,
                animation: -1,
                animation_frame: 0,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: 0,
                health: 10,
                total_health: 10,
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat: false,
            },
            combat_level: 3,
            skill_level: 3,
            headicons: 0,
            weapon: None,
        },
        energy: 100,
        weight: 0,
        animation_update: None,
    });
    let target = WorldTile::new(3186, 3436, 0);
    snap.seed_npcs(vec![NpcView {
        index: 7,
        r#type: Some(1),
        name: Some("Man".into()),
        actions: vec![Some("Attack".into())],
        tile: target,
        network: target,
        x: target.x,
        z: target.z,
        distance: 1,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 7,
        total_health: 7,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 0,
        size: 1,
        yaw: 0,
    }]);
}
