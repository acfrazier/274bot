use super::harness::{native_pick_action, native_pick_action_with_selected_data, HeldDriver};
use super::*;
use api::named_banks::NamedBank;
use client::dash3d::CollisionFlag;
use nav_planner::collision::{pack_walk, WorldCollision};
use nav_planner::transport::TransportGraph;
use std::sync::atomic::{AtomicU64, Ordering};

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}
fn world(wall: bool) -> Arc<NavWorld> {
    world_with_graph(wall, TransportGraph::default())
}

fn world_with_graph(wall: bool, graph: TransportGraph) -> Arc<NavWorld> {
    let mut flags = vec![0; 4 * 16 * 16];
    if wall {
        for z in 0..16 {
            flags[z * 16 + 6] =
                CollisionFlag::SQ_BLOCKED as u32 | CollisionFlag::WALK_BLOCK_FLAGS as u32;
        }
    }
    let (walk, blocked) = pack_walk(&flags);
    Arc::new(NavWorld::from_parts(
        WorldCollision {
            origin: tile(0, 0),
            width: 16,
            height: 16,
            walk,
            blocked,
            flags: None,
        },
        graph,
        vec![],
    ))
}

fn wilderness_stripe_world() -> Arc<NavWorld> {
    use nav_planner::transport::{WildernessRules, WildernessZone};
    world_with_graph(
        false,
        TransportGraph {
            wilderness: WildernessRules {
                zones: vec![WildernessZone {
                    x1: 6,
                    z1: 0,
                    x2: 7,
                    z2: 15,
                    level1: 0,
                    level2: 0,
                    origin_z: 0,
                }],
                divisor: 8,
                offset: 1,
            },
            ..TransportGraph::default()
        },
    )
}

fn navs(banks: Vec<NamedBank>) -> Arc<crate::SharedMutex<HashMap<String, super::super::NavBot>>> {
    let mut bot = super::super::NavBot::default();
    bot.bank_pick.facts = Some(Arc::new(NamedBankFacts::from_banks(banks)));
    Arc::new(crate::SharedMutex::new(HashMap::from([(
        "test".to_string(),
        bot,
    )])))
}
fn bank(name: &'static str, x: i32, z: i32) -> NamedBank {
    NamedBank::new(name, tile(x, z))
}

#[cfg(feature = "js")]
#[test]
fn bank_pick_v2_uses_account_conditions_over_legacy_options() {
    use NativePickKind::{AirFallback, NearShortcut, Reachable};
    if !api::test_support::game_data_available() {
        return;
    }
    let catalog = api::named_banks::bank_catalog().expect("named bank catalog");
    let mage = NamedBank {
        definition: catalog.iter().find(|b| b.name == "Mage Arena"),
        ..bank("Mage Arena", 3091, 3958)
    };
    let zanaris = NamedBank {
        definition: catalog.iter().find(|b| b.name == "Zanaris"),
        ..bank("Zanaris", 3092, 3958)
    };
    let canifis = NamedBank {
        definition: catalog.iter().find(|b| b.name == "Canifis"),
        routable: false,
        ..bank("Canifis", 3520, 3510)
    };
    let required_quests = ["Lost City", canifis.definition.unwrap().quest.unwrap()];
    let public_banks = [mage, zanaris, bank("Public", 3093, 3958)];
    let near = [
        (
            public_banks.to_vec(),
            true,
            0x00F800,
            "Mage Arena",
            NearShortcut,
        ),
        (
            public_banks.to_vec(),
            false,
            0x00F800,
            "Zanaris",
            NearShortcut,
        ),
        (
            public_banks.to_vec(),
            false,
            0xF8F800,
            "Public",
            AirFallback,
        ),
        (public_banks.to_vec(), false, 0, "Public", AirFallback),
        (vec![canifis], false, 0, "Canifis", AirFallback),
    ]
    .into_iter()
    .map(|(banks, wilderness, colour, expected, kind)| BankPickCase {
        banks,
        wilderness,
        lost_city_colour: colour,
        expected,
        kind: Some(kind),
        from: tile(3091, 3958),
        permission: None,
        compat: false,
    });
    let cross_wilderness = [
        NamedBank {
            tile: tile(14, 8),
            ..mage
        },
        NamedBank {
            definition: catalog.iter().find(|b| b.name == "Shantay Pass"),
            ..bank("Shantay Pass", 12, 0)
        },
    ];
    let far = [
        (None, "Mage Arena", Some(Reachable)),
        (Some(false), "Shantay Pass", None),
        (Some(true), "Shantay Pass", Some(Reachable)),
    ]
    .into_iter()
    .map(|(permission, expected, kind)| BankPickCase {
        banks: cross_wilderness.to_vec(),
        wilderness: true,
        lost_city_colour: 0x00F800,
        expected,
        kind,
        from: tile(0, 0),
        permission,
        compat: false,
    });
    check_bank_pick_cases(&required_quests, near.chain(far));
}

#[cfg(feature = "js")]
#[test]
fn compat_banking_open_walks_through_wilderness_when_js_v2_does_not() {
    if !api::test_support::game_data_available() {
        return;
    }
    // Put a catalog bank with stand access on the far side of the wilderness
    // stripe. The only way to reach its stand is to cross the stripe.
    let bank = NamedBank {
        definition: api::named_banks::bank_catalog()
            .unwrap()
            .iter()
            .find(|bank| bank.name == "Shantay Pass"),
        ..bank("Shantay Pass", 12, 0)
    };
    assert!(bank.definition.is_some());
    check_bank_pick_cases(
        &[],
        [false, true].map(|compat| BankPickCase {
            banks: vec![bank],
            wilderness: false,
            lost_city_colour: 0,
            expected: bank.name,
            kind: compat.then_some(NativePickKind::Reachable),
            from: tile(0, 0),
            permission: None,
            compat,
        }),
    );
}

#[cfg(feature = "js")]
struct BankPickCase {
    banks: Vec<NamedBank>,
    wilderness: bool,
    lost_city_colour: i32,
    expected: &'static str,
    kind: Option<NativePickKind>,
    from: WorldTile,
    permission: Option<bool>,
    compat: bool,
}

#[cfg(feature = "js")]
fn check_bank_pick_cases(required_quests: &[&str], cases: impl IntoIterator<Item = BankPickCase>) {
    for BankPickCase {
        banks,
        wilderness,
        lost_city_colour,
        expected,
        kind,
        from,
        permission,
        compat,
    } in cases
    {
        let (source, shape) = if compat {
            (
                r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
  async loop() {
    if (globalThis.bankStarted) return;
    globalThis.bankStarted = true;
    globalThis.result = await Banking.open({ preferNearby: false });
  }
}
"#
                .to_owned(),
                script_js::LoadShape::CompatClass,
            )
        } else {
            (
                script_js::native_fixture(
                    r#"
let started = false;
export async function tick(api) {
  if (started) return;
  started = true;
  globalThis.result = await api.bankNearestReachable({
    ...globalThis.bankPickInput,
    use_mage_bank: true, use_zanaris_bank: false
  });
}
"#,
                ),
                script_js::LoadShape::NativeTick,
            )
        };
        let mut slot = script::SlotScript::new();
        slot.bind_incarnation(1);
        slot.bind_surface_factory(Arc::new(script_js::surface::JsSurfaceFactory));
        let prepared = crate::script_runtime::prepared_test_start_card(&source, shape, vec![])
            .expect("bank fixture prepares");
        let mut settings = script::native::SettingsBag::new();
        settings.insert("useMageBank".into(), serde_json::Value::Bool(!wilderness));
        settings.insert("useZanarisBank".into(), serde_json::Value::Bool(false));
        let start = crate::script_runtime::js_surface_start(
            prepared,
            Some(Arc::new(settings)),
            Some(api::game_data::for_revision(client::io::ClientRevision::R289).unwrap()),
            Arc::new(NamedBankFacts::from_banks(banks.clone())),
            Arc::from(Vec::<api::loadout::Loadout>::new()),
        );
        slot.start_surface_with_settings(start).unwrap();
        let ready_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match slot.poll_start() {
                script::slot::StartPoll::Settled(script::slot::StartOutcome::Ready) => break,
                script::slot::StartPoll::Pending => {
                    assert!(Instant::now() < ready_deadline, "Load start stalled");
                    std::thread::yield_now();
                }
                other => panic!("Load start failed: {other:?}"),
            }
        }
        slot.on_is_up(true);
        let slot_key = api::identity::SlotKey::from_incarnation(1).unwrap();
        slot.align_seat_session(Some(api::identity::SessionKey::first(slot_key)));
        slot.probe(&format!(
            "globalThis.bankPickInput = {}",
            serde_json::json!({
                "from": {"x": from.x, "z": from.z, "level": from.level},
                "allow_wilderness": permission,
            })
        ))
        .unwrap();
        let navs = navs(banks);
        let world = Some(wilderness_stripe_world());
        let mut state = WorldState::empty();
        state
            .quests
            .extend(required_quests.iter().copied().map(String::from));
        let state = Arc::new(state);
        let mut snapshot = GameSnapshot::new();
        if compat {
            crate::tests::nav_snapshot_at(
                &mut crate::tests::nav_client(),
                &mut snapshot,
                from.x,
                from.z,
            );
        }
        snapshot.seed_ingame(2);
        snapshot.seed_tick(1);
        snapshot.seed_tile(from);
        snapshot.seed_quest_statuses(
            required_quests
                .iter()
                .map(|name| api::snapshot::QuestStatusView {
                    component_id: -1,
                    name: (*name).into(),
                    colour: if *name == "Lost City" {
                        lost_city_colour
                    } else {
                        0x00F800
                    },
                })
                .collect(),
            true,
        );
        slot.refresh_bank_preferences(Some(&snapshot), wilderness);
        let post = |slot: &mut script::SlotScript, tick, game_tick: bool| {
            let bank_selection = slot.bank_selection_input();
            super::super::with_script_snapshot_input_shorts(
                tick,
                Some((from.x, from.z, from.level)),
                true,
                None,
                Some(&snapshot),
                None,
                world.as_deref(),
                None,
                false,
                false,
                false,
                0,
                false,
                0,
                false,
                None,
                Default::default(),
                None,
                &[],
                Default::default(),
                bank_selection,
                None,
                None,
                0,
                None,
                |input, native| {
                    assert!(slot.post_snapshot_delta(input, native, false));
                },
            );
            let (_, legacy, _) = slot.drain_host_interacts(None);
            assert!(legacy.is_empty(), "bank pick uses the typed native seat");
            let mut cx = script::ScriptCtx {
                driver: &mut HeldDriver,
                tick,
                here: Some((from.x, from.z, from.level)),
                walk: None,
                walk_with: None,
                inv: None,
                snapshot: Some(&snapshot),
                obj_names: None,
                compiled: script::CompiledTick::default(),
            };
            if game_tick {
                slot.on_game_tick(&mut cx);
            } else {
                slot.on_snapshot_change(&mut cx);
            }
            slot.probe("true").unwrap();
        };
        post(&mut slot, 1, true);
        let action = (0..8)
            .find_map(|_| {
                post(&mut slot, 1, false);
                slot.take_native_action()
            })
            .unwrap_or_else(|| {
                panic!(
                    "the script must start the native bank picker (compat={compat}, state={:?}, JS={:?})",
                    slot.state(),
                    slot.probe("[!!globalThis.bankStarted, globalThis.result ?? null]"),
                )
            });
        let authority = action.authority();
        let script::native::HostEffect::BankPick(request) = action.effect else {
            panic!("the script must emit a BankPick action");
        };
        assert_eq!(request.allow_air_fallback, !compat);
        let evidence = EvidenceStamp {
            run: authority.run(),
            tick: 1,
            sequence: 1,
        };
        queue_native_bank_pick_scoped(
            &navs,
            "test",
            api::identity::Scope::Slot(api::identity::SlotKey::from_incarnation(1).unwrap()),
            &world,
            Some(&state),
            &GameSnapshot::new(),
            NativeBankPickInput {
                request,
                authority,
                evidence,
            },
            None,
        );
        let deadline = Instant::now() + BANK_SELECTION_WINDOW;
        let (authority, receipt) = loop {
            poll_bank_pick(&navs, "test", Instant::now());
            if let Some(receipt) = navs
                .lock()
                .unwrap()
                .get_mut("test")
                .unwrap()
                .bank_pick
                .take_native_receipt()
            {
                break receipt;
            }
            assert!(Instant::now() < deadline, "native select service stalled");
            std::thread::yield_now();
        };
        // The air fallback can name a bank even when the route was refused.
        // Check the receipt, not just the JS-visible bank name.
        if let Some(kind) = kind {
            let BankPickOutcome::Selected(selected) = &receipt.outcome else {
                panic!(
                    "expected {kind:?} at {from:?} with permission={permission:?}, compat={compat}: {:?}",
                    receipt.outcome
                );
            };
            assert_eq!(selected.kind, kind);
            if compat {
                assert_eq!(selected.bank_index, 0);
                assert_eq!(selected.access_tile, tile(12, 0));
            }
            if expected == "Canifis" {
                assert_eq!(selected.bank_index, 0);
                assert!(selected.access.is_none());
            }
        } else {
            assert!(
                matches!(&receipt.outcome, BankPickOutcome::NoCandidate { detail }
                if detail.as_ref() == "bank selection failed: NoPath")
            );
        }
        slot.complete_native_bank_pick(&authority, receipt);
        if compat {
            // The pick used the first tick's action budget. The next tick
            // can dispatch the walk owned by Banking.open.
            post(&mut slot, 2, true);
            let action = (0..8)
                .find_map(|_| {
                    post(&mut slot, 2, false);
                    slot.take_native_action()
                })
                .expect("Banking.open walks to the selected bank");
            let authority = action.authority();
            let script::native::HostEffect::Walk(request) = action.effect else {
                panic!("Banking.open must emit a Walk action");
            };
            assert_eq!(request.target, tile(12, 0));
            {
                let mut all = navs.lock().unwrap();
                let bot = all.get_mut("test").unwrap();
                bot.work_scope = slot.work_scope();
                bot.compat_v1 = true;
                bot.walk_globals = Some(Arc::new(std::sync::Mutex::new(
                    crate::walk_permissions::WalkGlobals::fail_closed(),
                )));
            }
            let arm = super::super::ScriptWalkArm {
                here: Some((from.x, from.z, from.level)),
                world,
                navs: Arc::clone(&navs),
                name: "test".into(),
                state: Some(state),
                bank: Default::default(),
            };
            assert!(arm.queue_native_route(&snapshot, request, authority, None, None));
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                super::super::pump_route_work(&navs, "test");
                let all = navs.lock().unwrap();
                let bot = &all["test"];
                if !bot.route_work_pending() {
                    assert!(
                        bot.route_destination().is_some_and(|dest| dest.x > 7),
                        "the compatibility walk must be admitted across wilderness: {:?}",
                        bot.walk_outcome_detail
                    );
                    break;
                }
                assert!(Instant::now() < deadline, "native walk planner stalled");
                drop(all);
                std::thread::yield_now();
            }
            slot.stop();
            continue;
        }
        for _ in 0..8 {
            post(&mut slot, 1, false);
        }
        assert_eq!(
            slot.probe("globalThis.result.ok && globalThis.result.value.name")
                .unwrap(),
            expected
        );
        let publication = slot
            .probe("globalThis.__rs2b0t_host.snapshot.bank_selection")
            .unwrap();
        assert_eq!(publication["bank"]["name"], expected);
        if expected == "Canifis" {
            assert_eq!(publication["kind"], "fallback");
        }
        assert!(
            navs.lock().unwrap()["test"].route.is_none(),
            "selection must not move"
        );
        slot.stop();
    }
}

/// Dispatch borrows each frame's gating facts. A queued bank selection keeps
/// frame A's facts when the next frame lends different facts and repeats the walk.
#[test]
fn queued_bank_pick_keeps_the_state_of_the_frame_that_queued_it() {
    let navs = navs(vec![bank("bank", 12, 12)]);
    navs.lock()
        .unwrap()
        .get_mut("test")
        .unwrap()
        .bank_preferences = BankPreferences::for_account(None, true);
    let world = Some(wilderness_stripe_world());
    let mut frame_a = WorldState::empty();
    frame_a.quests.insert("Frame A".into());
    let mut frame_b = WorldState::empty();
    frame_b.quests.insert("Frame B".into());
    let frame_a = Arc::new(frame_a);
    let frame_b = Arc::new(frame_b);
    let mut driver = HeldDriver;
    let snapshot = GameSnapshot::new();
    for state in [&frame_a, &frame_b] {
        super::super::dispatch_script_interact_cached_scoped(
            &mut driver,
            &super::super::InteractContext {
                snapshot: &snapshot,
                obj_names: None,
                here: Some((0, 0, 0)),
                navs: &navs,
                world: &world,
                state: Some(state),
                bank: None,
                name: "test",
                compatibility_scope: Some(api::identity::Scope::Slot(
                    api::identity::SlotKey::from_incarnation(1).unwrap(),
                )),
                cache: &None,
                obj_names_arc: &None,
            },
            None,
            vec![script::interact::InteractReq::WalkNearestBank],
        );
    }
    let all = navs.lock().unwrap();
    let active = all["test"]
        .bank_pick
        .current
        .as_ref()
        .expect("a far routable bank queues selection work");
    assert!(Arc::ptr_eq(&active.job.request.state, &frame_a));
    assert_eq!(active.job.request.state.quests, frame_a.quests);
    let world = world.as_ref().unwrap();
    let route = find_with(
        &world.collision,
        &world.graph,
        tile(0, 0),
        tile(12, 12),
        active.job.request.opts,
        &frame_a,
    );
    assert!(
        route.is_err(),
        "a non-Mage bank must not route through wilderness"
    );
}

#[test]
fn raw_bank_walk_ranks_only_the_mage_candidate_with_wilderness_permission() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mage = NamedBank {
        definition: api::named_banks::bank_catalog()
            .unwrap()
            .iter()
            .find(|bank| bank.name == "Mage Arena"),
        ..bank("Mage Arena", 12, 4)
    };
    let world = Some(wilderness_stripe_world());
    let from = tile(0, 0);
    let scope = api::identity::Scope::Slot(api::identity::SlotKey::from_incarnation(1).unwrap());
    for (permission, bank_index) in [(false, 0), (true, 2)] {
        let navs = navs(vec![
            bank("Safe bank", 5, 15),
            bank("Public bank", 9, 0),
            mage,
        ]);
        navs.lock()
            .unwrap()
            .get_mut("test")
            .unwrap()
            .bank_preferences = BankPreferences::for_account(None, permission);
        assert!(queue_bank_walk_scoped(
            &navs,
            "test",
            scope,
            &world,
            None,
            &GameSnapshot::new(),
            from,
            None
        ));
        let deadline = Instant::now() + BANK_SELECTION_WINDOW;
        loop {
            poll_bank_pick(&navs, "test", Instant::now());
            if let Some(owner) = navs.lock().unwrap()["test"].bank_pick.owner_result.as_ref() {
                assert_eq!(owner.value().kind, PickKind::Reachable);
                assert_eq!(
                    owner.value().index,
                    Some(bank_index),
                    "permission={permission}"
                );
                assert!(
                    owner.value().plan.is_some(),
                    "the winning route must be retained"
                );
                break;
            }
            assert!(Instant::now() < deadline, "bank walk did not settle");
            std::thread::yield_now();
        }
    }
}

#[test]
fn typed_select_air_fallback_is_opt_in_when_no_route_target_exists() {
    if !api::test_support::game_data_available() {
        return;
    }
    let canifis = NamedBank {
        routable: false,
        ..bank("Canifis", 8, 8)
    };
    static APPROACHED: api::named_banks::BankDefinition = api::named_banks::BankDefinition {
        name: "Approached",
        tile: WorldTile {
            x: 100,
            z: 100,
            level: 0,
        },
        approach: Some(WorldTile {
            x: 10,
            z: 8,
            level: 3,
        }),
        skill: None,
        quest: None,
        setting: None,
        object: None,
        open_first: None,
        npc: None,
        choose: None,
    };
    let approached = NamedBank {
        definition: Some(&APPROACHED),
        routable: false,
        ..bank("Approached", 100, 100)
    };
    let tied = NamedBank {
        routable: false,
        ..bank("Tied", 6, 8)
    };
    let world = Some(world(false));
    for (banks, expected_air) in [
        (vec![canifis], canifis.air_tile()),
        (vec![approached, tied], approached.air_tile()),
    ] {
        for allow_air_fallback in [false, true] {
            let (mut slot, action) =
                native_pick_action(banks.clone(), tile(8, 8), None, allow_air_fallback);
            let authority = action.authority();
            let script::native::HostEffect::BankPick(request) = action.effect else {
                panic!("Select must emit its typed bank request");
            };
            let candidates = bank_candidates(
                world.as_deref().unwrap(),
                &request.facts,
                request.from,
                &WorldState::empty(),
                request.preferences,
                None,
                Some(&request),
            );
            assert_eq!(candidates.target_count, 0);
            assert_eq!(
                candidates.order.len(),
                if allow_air_fallback { banks.len() } else { 0 }
            );
            assert!(
                candidates
                    .order
                    .iter()
                    .enumerate()
                    .all(|(index, candidate)| index == candidate.index),
                "air order uses approach, ignores plane and preserves equal-distance roster order"
            );
            let navs = navs(banks.clone());
            let evidence = EvidenceStamp {
                run: authority.run(),
                tick: 1,
                sequence: 1,
            };
            let state = Arc::new(WorldState::empty());
            queue_native_bank_pick_scoped(
                &navs,
                "test",
                api::identity::Scope::Slot(api::identity::SlotKey::from_incarnation(1).unwrap()),
                &world,
                Some(&state),
                &GameSnapshot::new(),
                NativeBankPickInput {
                    request,
                    authority,
                    evidence,
                },
                None,
            );
            let (_, receipt) = navs
                .lock()
                .unwrap()
                .get_mut("test")
                .unwrap()
                .bank_pick
                .take_native_receipt()
                .expect("zero-target selection settles inline");
            if allow_air_fallback {
                let BankPickOutcome::Selected(selected) = &receipt.outcome else {
                    panic!("explicit air fallback must select a bank");
                };
                assert_eq!(selected.bank_index, 0);
                assert_eq!(selected.kind, NativePickKind::AirFallback);
                assert_eq!(selected.access_tile, expected_air);
                assert!(selected.access.is_none());
            } else {
                assert!(
                    matches!(&receipt.outcome, BankPickOutcome::NoCandidate { detail }
                if detail.as_ref() == "bank selection found no candidate")
                );
            }
            slot.stop();
        }
    }
}

#[test]
fn typed_select_routes_before_using_a_closer_air_fallback_with_compatibility_bounds() {
    if !api::test_support::game_data_available() {
        return;
    }
    let canifis = NamedBank {
        routable: false,
        ..bank("Canifis", 8, 8)
    };
    let public = bank("Public", 14, 8);
    let banks = vec![canifis, public];
    let (walk, blocked) = pack_walk(&vec![0; 4 * 16 * 16]);
    let world = Arc::new(NavWorld::from_parts(
        WorldCollision {
            origin: tile(0, 0),
            width: 16,
            height: 16,
            walk,
            blocked,
            flags: None,
        },
        TransportGraph::default(),
        vec![nav_planner::pack::BankStand {
            name: "Bank booth".into(),
            tile: public.tile,
            access: nav_planner::pack::BankAccess::Booth { op: 2 },
        }],
    ));
    let (mut slot, action) = native_pick_action(banks.clone(), tile(8, 8), None, true);
    let authority = action.authority();
    let script::native::HostEffect::BankPick(request) = action.effect else {
        panic!("Select must emit its typed bank request");
    };
    let evidence = EvidenceStamp {
        run: authority.run(),
        tick: 1,
        sequence: 1,
    };
    let policy = super::harness::request(
        &world,
        authority.request_id().get(),
        1,
        request.from,
        WorldState::empty(),
        false,
        Some(NativeBankPickInput {
            request: request.clone(),
            authority: authority.clone(),
            evidence,
        }),
    );
    assert_eq!(
        policy.first(),
        Some(0),
        "legacy air order keeps the closer bank"
    );
    assert!(policy.target_count > 0);
    assert_eq!(policy.target_budget(), 500_001);
    assert!(matches!(
        policy.search_shape(false),
        Some((
            BankPickSearchKind::First,
            SearchRequestShape::First {
                max_settles: 500_001,
                ..
            }
        ))
    ));
    assert_eq!(BANK_SELECTION_WINDOW, Duration::from_secs(5));
    assert!(near_bank(tile(8, 8), tile(12, 12)));
    assert!(!near_bank(tile(8, 8), tile(13, 8)));
    assert!(!near_bank(
        tile(8, 8),
        WorldTile {
            x: 8,
            z: 8,
            level: 1
        }
    ));
    let navs = navs(banks);
    let state = Arc::new(WorldState::empty());
    queue_native_bank_pick_scoped(
        &navs,
        "test",
        api::identity::Scope::Slot(api::identity::SlotKey::from_incarnation(1).unwrap()),
        &Some(world),
        Some(&state),
        &GameSnapshot::new(),
        NativeBankPickInput {
            request,
            authority,
            evidence,
        },
        None,
    );
    let deadline = Instant::now() + BANK_SELECTION_WINDOW;
    let (_, receipt) = loop {
        poll_bank_pick(&navs, "test", Instant::now());
        if let Some(receipt) = navs
            .lock()
            .unwrap()
            .get_mut("test")
            .unwrap()
            .bank_pick
            .take_native_receipt()
        {
            break receipt;
        }
        assert!(Instant::now() < deadline, "bounded route selection stalled");
        std::thread::yield_now();
    };
    let BankPickOutcome::Selected(selected) = &receipt.outcome else {
        panic!("reachable bank must precede compatibility fallback");
    };
    assert_eq!(selected.bank_index, 1);
    assert_eq!(selected.kind, NativePickKind::Reachable);
    assert!(selected.access.is_some());
    assert!(
        navs.lock().unwrap()["test"].route.is_none(),
        "select does not walk"
    );
    slot.stop();
}

#[test]
fn typed_select_rejects_a_bank_whose_return_requires_unworn_boots() {
    use nav_planner::transport::{TransportEdge, TransportKind};

    let mut flags = vec![0; 4 * 16 * 16];
    for z in 0..16 {
        flags[z * 16 + 6] =
            CollisionFlag::SQ_BLOCKED as u32 | CollisionFlag::WALK_BLOCK_FLAGS as u32;
    }
    let (walk, blocked) = pack_walk(&flags);
    let outbound = TransportEdge {
        kind: TransportKind::AgilityShortcut,
        at: tile(5, 8),
        to: tile(7, 8),
        takeoff: Some(tile(5, 8)),
        player_delta: None,
        loc_id: 42,
        option: 1,
        ticks: 1,
        dir: None,
        open_loc_id: None,
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        worn_all_req: vec![],
        forbidden_held: vec![],
        forbidden_worn: vec![],
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    };
    let inbound = TransportEdge {
        at: outbound.to,
        to: outbound.at,
        takeoff: Some(outbound.to),
        worn_all_req: vec![3105],
        ..outbound.clone()
    };
    let public = bank("Public", 14, 8);
    let world = Some(Arc::new(NavWorld::from_parts(
        WorldCollision {
            origin: tile(0, 0),
            width: 16,
            height: 16,
            walk,
            blocked,
            flags: None,
        },
        TransportGraph {
            at: HashMap::from([(outbound.at, vec![0]), (inbound.at, vec![1])]),
            edges: vec![outbound, inbound],
            ..TransportGraph::default()
        },
        vec![nav_planner::pack::BankStand {
            name: "Bank booth".into(),
            tile: public.tile,
            access: nav_planner::pack::BankAccess::Booth { op: 2 },
        }],
    )));
    for (held, worn, require_return, selected) in [
        (false, false, true, false),
        (true, false, true, false),
        (false, true, true, true),
        (false, false, false, true),
    ] {
        let banks = vec![public];
        let (mut slot, action) = native_pick_action(banks.clone(), tile(2, 8), None, false);
        let authority = action.authority();
        let script::native::HostEffect::BankPick(mut request) = action.effect else {
            panic!("Select must emit its typed bank request");
        };
        request.return_to = require_return.then_some(tile(2, 8));
        let mut state = WorldState::empty();
        state.inventory_ready = true;
        state.equipment_ready = true;
        if held {
            state.inv.insert(3105, 1);
        }
        if worn {
            state.worn.insert(3105);
        }
        let state = Arc::new(state);
        let evidence = EvidenceStamp {
            run: authority.run(),
            tick: 1,
            sequence: 1,
        };
        let navs = navs(banks);
        queue_native_bank_pick_scoped(
            &navs,
            "test",
            api::identity::Scope::Slot(api::identity::SlotKey::from_incarnation(1).unwrap()),
            &world,
            Some(&state),
            &GameSnapshot::new(),
            NativeBankPickInput {
                request,
                authority,
                evidence,
            },
            None,
        );
        let deadline = Instant::now() + BANK_SELECTION_WINDOW;
        let (_, receipt) = loop {
            poll_bank_pick(&navs, "test", Instant::now());
            if let Some(receipt) = navs
                .lock()
                .unwrap()
                .get_mut("test")
                .unwrap()
                .bank_pick
                .take_native_receipt()
            {
                break receipt;
            }
            assert!(
                Instant::now() < deadline,
                "bounded round-trip selection stalled"
            );
            std::thread::yield_now();
        };
        if selected {
            assert!(matches!(
                &receipt.outcome,
                BankPickOutcome::Selected(pick) if pick.kind == NativePickKind::Reachable
            ));
        } else {
            assert!(matches!(
                &receipt.outcome,
                BankPickOutcome::NoCandidate { detail } if detail.contains("return")
            ));
        }
        assert!(navs.lock().unwrap()["test"].route.is_none());
        slot.stop();
    }
}

#[test]
fn native_bank_selection_captures_quest_rows_before_search_and_keeps_the_view_immutable() {
    if !api::test_support::game_data_available() {
        return;
    }
    let banks = vec![bank("bank", 12, 12)];
    let selected = api::game_data::for_revision(api::selected::ClientRevision::R289)
        .expect("real native selected data");
    let (mut slot, action) = native_pick_action_with_selected_data(
        banks.clone(),
        tile(0, 0),
        None,
        false,
        Arc::clone(&selected),
    );
    let worker_data = Arc::clone(&selected);
    let input = script::preparation::PreparationInput::new(1, 0, 8 * 1024 * 1024, 2 * 1024 * 1024)
        .expect("quest preparation budget");
    script::preparation::submit(
        script::preparation::PreparationKind::Profile,
        Scope::Process,
        input,
        move |worker| {
            worker_data.prepare_quests(worker)?;
            worker_data.prepare_prereq_steps(worker)
        },
    )
    .expect("submit quest preparation")
    .join()
    .expect("quest preparation worker")
    .expect("prepare selected quests");
    let quests = selected.try_quests().expect("prepared quests");
    let quest = quests.iter().next().expect("selected quest row");
    let gate = api::selected::QuestGate::Complete(quest.id.clone());
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_quest_statuses(
        vec![api::snapshot::QuestStatusView {
            component_id: 1,
            name: quest.display.to_string(),
            colour: nav_planner::world_state::QUEST_COMPLETE_COLOUR,
        }],
        true,
    );
    let authority = action.authority();
    let script::native::HostEffect::BankPick(request) = action.effect else {
        panic!("real native Select must emit BankPick");
    };
    let evidence = EvidenceStamp {
        run: authority.run(),
        tick: 1,
        sequence: 1,
    };
    let (walk, blocked) = pack_walk(&vec![0; 4 * 16 * 16]);
    let world = Arc::new(NavWorld::from_parts(
        WorldCollision {
            origin: tile(0, 0),
            width: 16,
            height: 16,
            walk,
            blocked,
            flags: None,
        },
        TransportGraph::default(),
        vec![nav_planner::pack::BankStand {
            name: "Bank booth".into(),
            tile: tile(12, 12),
            access: nav_planner::pack::BankAccess::Booth { op: 2 },
        }],
    ));
    let navs = navs(banks);
    navs.lock().unwrap().get_mut("test").unwrap().quest_context =
        super::super::script_nav::route_quest_context(&slot, 1);
    let state = Arc::new(WorldState::empty());
    queue_native_bank_pick_scoped(
        &navs,
        "test",
        api::identity::Scope::Slot(api::identity::SlotKey::from_incarnation(1).unwrap()),
        &Some(world),
        Some(&state),
        &snapshot,
        NativeBankPickInput {
            request,
            authority,
            evidence,
        },
        None,
    );
    let captured = navs.lock().unwrap()["test"]
        .bank_pick
        .current
        .as_ref()
        .expect("bank search owns the admitted request")
        .job
        .request
        .state
        .quest_evidence
        .clone()
        .expect("bank search receives the composed quest evidence");
    assert!(
        state.quest_evidence.is_none(),
        "cached base stays immutable"
    );
    assert_eq!(captured.test(&gate), api::selected::Truth::True);
    assert!(
        state.establishable.is_none(),
        "the cached base has no journal projection"
    );
    {
        let all = navs.lock().unwrap();
        let captured_state = &all["test"]
            .bank_pick
            .current
            .as_ref()
            .unwrap()
            .job
            .request
            .state;
        let windows = captured_state
            .establishable
            .as_ref()
            .expect("prepared journal windows");
        assert!(!windows.is_empty());
        let catalog = selected.try_prereq_steps().unwrap();
        assert!(
            windows.iter().all(|window| catalog
                .for_journal(&api::selected::QuestGate::Window(window.clone()))
                .is_some()),
            "bank diagnosis must not establish a world-interaction-only gate"
        );
    }
    snapshot.seed_quest_statuses(Vec::new(), false);
    assert_eq!(
        captured.test(&gate),
        api::selected::Truth::True,
        "later frames cannot change an admitted service search"
    );
    slot.stop();
}

#[test]
fn native_bank_access_resolves_teller_and_object_metadata() {
    if !api::test_support::game_data_available() {
        return;
    }
    let flags = vec![0; 4 * 16 * 16];
    let (walk, blocked) = pack_walk(&flags);
    let teller = nav_planner::pack::BankStand {
        name: "Gundai".to_owned(),
        tile: tile(8, 8),
        access: nav_planner::pack::BankAccess::Npc {
            name: "Gundai".to_owned(),
            op: 4,
            choose: None,
        },
    };
    let world = NavWorld::from_parts(
        WorldCollision {
            origin: tile(0, 0),
            width: 16,
            height: 16,
            walk,
            blocked,
            flags: None,
        },
        TransportGraph::default(),
        vec![
            nav_planner::pack::BankStand {
                name: "Bank booth".to_owned(),
                tile: tile(7, 8),
                access: nav_planner::pack::BankAccess::Booth { op: 2 },
            },
            teller,
        ],
    );
    let catalog = api::named_banks::bank_catalog().expect("named bank catalog");
    let definition = catalog
        .iter()
        .find(|definition| definition.name == "Mage Arena")
        .unwrap();
    let mage_bank = api::named_banks::NamedBank {
        name: definition.name,
        tile: tile(8, 8),
        definition: Some(definition),
        routable: true,
    };
    let (access_tiles, access) = native_bank_access(&world, mage_bank).unwrap();
    let access_tile = access_tiles[0];
    assert_ne!(access_tile, access.stand_tile);
    assert_eq!(access_tile.level, access.stand_tile.level);
    assert_eq!(access.kind, NativeAccessKind::Teller);
    assert_eq!(access.name.as_deref(), Some("Gundai"));
    assert_eq!(access.stand_op, 4);
    assert_eq!(
        access.choose.as_deref(),
        Some("I'd like to access my bank account")
    );

    let shantay = catalog
        .iter()
        .find(|definition| definition.name == "Shantay Pass")
        .unwrap();
    let shantay_bank = api::named_banks::NamedBank {
        name: shantay.name,
        tile: shantay.tile,
        definition: Some(shantay),
        routable: true,
    };
    let (access_tiles, access) = native_bank_access(&world, shantay_bank).unwrap();
    let chest_tile = api::snapshot::WorldTile {
        x: shantay.tile.x + 1,
        z: shantay.tile.z,
        level: shantay.tile.level,
    };
    assert!(access_tiles.contains(&access.stand_tile));
    assert_ne!(access.stand_tile, chest_tile);
    assert_eq!(access.stand_tile.level, chest_tile.level);
    assert_eq!(
        access
            .stand_tile
            .x
            .abs_diff(chest_tile.x)
            .max(access.stand_tile.z.abs_diff(chest_tile.z)),
        1
    );
    assert_eq!(access.kind, NativeAccessKind::Booth);
    assert_eq!(access.name.as_deref(), Some("Shantay chest"));
    assert_eq!(access.stand_op, 0);
}

#[test]
fn native_bank_access_uses_packed_gundai_stand_choice() {
    if std::env::var_os("NAV_PACK").is_none() {
        eprintln!("SKIP: NAV_PACK is not set");
        return;
    }
    let Some(path) = api::test_support::local_asset_path(
        "NAV_PACK",
        "",
        "branch nav pack with the packed Gundai stand",
    ) else {
        return;
    };
    let world = NavWorld::load_pack(&path).expect("branch nav pack");
    let gundai_tile = tile(2534, 4714);
    let packed_gundai = world
        .banks()
        .iter()
        .find(|stand| stand.tile == gundai_tile)
        .expect("branch nav pack contains the packed Gundai stand");
    match &packed_gundai.access {
        nav_planner::pack::BankAccess::Npc { name, op, choose } => {
            assert_eq!(name.as_str(), "Gundai");
            assert_eq!(*op, 1);
            assert_eq!(
                choose.as_deref(),
                Some("Cool, I'd like to access my bank account please.")
            );
        }
        access => panic!("packed Gundai stand is not NPC access: {access:?}"),
    }

    let catalog = api::named_banks::bank_catalog().expect("named bank catalog");
    let definition = catalog
        .iter()
        .find(|definition| definition.name == "Mage Arena")
        .expect("Mage Arena bank definition");
    let mage_bank = api::named_banks::NamedBank {
        name: definition.name,
        tile: definition.tile,
        definition: Some(definition),
        routable: true,
    };
    let (access_tiles, access) =
        native_bank_access(&world, mage_bank).expect("native access to packed Gundai stand");
    assert!(!access_tiles.is_empty());
    assert_eq!(access.stand_tile, gundai_tile);
    assert_eq!(access.kind, NativeAccessKind::Teller);
    assert_eq!(access.name.as_deref(), Some("Gundai"));
    assert_eq!(access.stand_op, 1);
    assert_eq!(
        access.choose.as_deref(),
        Some("Cool, I'd like to access my bank account please.")
    );
}

#[test]
fn native_bank_access_declared_teller_does_not_require_packed_geometry() {
    if !api::test_support::game_data_available() {
        return;
    }
    let catalog = api::named_banks::bank_catalog().expect("named bank catalog");
    let definition = catalog
        .iter()
        .find(|definition| definition.name == "Mage Arena")
        .unwrap();
    for stands in [
        Vec::new(),
        vec![
            nav_planner::pack::BankStand {
                name: "Bank booth".to_owned(),
                tile: definition.tile,
                access: nav_planner::pack::BankAccess::Booth { op: 2 },
            },
            nav_planner::pack::BankStand {
                name: "Other teller".to_owned(),
                tile: definition.tile,
                access: nav_planner::pack::BankAccess::Npc {
                    name: "Other teller".to_owned(),
                    op: 1,
                    choose: None,
                },
            },
        ],
    ] {
        let flags = vec![0; 4 * 16 * 16];
        let (walk, blocked) = pack_walk(&flags);
        let world = NavWorld::from_parts(
            WorldCollision {
                origin: tile(definition.tile.x - 8, definition.tile.z - 8),
                width: 16,
                height: 16,
                walk,
                blocked,
                flags: None,
            },
            TransportGraph::default(),
            stands,
        );
        let mage_bank = api::named_banks::NamedBank {
            name: definition.name,
            tile: definition.tile,
            definition: Some(definition),
            routable: true,
        };
        let (access_tiles, access) = native_bank_access(&world, mage_bank).unwrap();
        assert_eq!(access_tiles, vec![definition.tile]);
        assert_eq!(access.stand_tile, definition.tile);
        assert_eq!(access.kind, NativeAccessKind::Teller);
        assert_eq!(access.name.as_deref(), Some("Gundai"));
        assert_eq!(access.stand_op, 0);
        assert_eq!(
            access.choose.as_deref(),
            Some("I'd like to access my bank account")
        );
        assert!(native_bank_access(&world, bank("Unmapped", 8, 8)).is_none());
    }
}

#[test]
fn bank_label_slots_are_one_based_first_match_over_holes() {
    let actions: Vec<Option<String>> = vec![
        None,
        Some("Withdraw-5".into()),
        Some("withdraw 5".into()),
        Some("Deposit_All".into()),
    ];
    assert_eq!(ops::action_op_in(&actions, "Withdraw 5"), Some(2));
    assert_eq!(ops::action_op_in(&actions, "withdraw_5"), Some(2));
    assert_eq!(ops::action_op_in(&actions, "WITHDRAW-5"), Some(2));
    assert_eq!(ops::action_op_in(&actions, "Deposit All"), Some(4));
    assert_eq!(ops::action_op_in(&actions, "Withdraw-1"), None);
    assert_eq!(ops::action_op_in(&[], "Withdraw-5"), None);
}

/// Characterization (T2.2): the All slot is the first label whose
/// normalized form merely contains `all` — even inside another word —
/// with no last-label fallback.
#[test]
fn bank_all_slot_is_first_containing_all_without_fallback() {
    let actions: Vec<Option<String>> = vec![
        Some("Deposit-1".into()),
        None,
        Some("Deposit-All".into()),
        Some("Deposit-X".into()),
    ];
    assert_eq!(ops::all_op_in(&actions), Some(3));
    assert_eq!(ops::all_op_in(&[Some("Small".into())]), Some(1));
    assert_eq!(
        ops::all_op_in(&[Some("Deposit-1".into()), Some("Deposit-X".into())]),
        None
    );
    assert_eq!(ops::all_op_in(&[]), None);
}

/// Characterization (T2.2): the fill order is an exact `Withdraw {count}`
/// label first (even when the count is the whole stack), then All only
/// when the fill consumes the current stock, then the X continuation.
#[test]
fn bank_fill_is_exact_then_whole_stock_all_then_x() {
    let actions: Vec<Option<String>> = vec![
        Some("Withdraw-1".into()),
        Some("Withdraw-5".into()),
        Some("Withdraw-10".into()),
        Some("Withdraw-All".into()),
        Some("Withdraw-X".into()),
    ];
    assert_eq!(ops::fill_click_in(&actions, 1, 50), Some((1, false)));
    assert_eq!(ops::fill_click_in(&actions, 5, 5), Some((2, false)));
    assert_eq!(ops::fill_click_in(&actions, 10, 50), Some((3, false)));
    assert_eq!(ops::fill_click_in(&actions, 50, 50), Some((4, false)));
    assert_eq!(ops::fill_click_in(&actions, 7, 50), Some((5, true)));
    assert_eq!(ops::fill_click_in(&actions, 7, 7), Some((4, false)));
    assert_eq!(ops::fill_click_in(&actions, 0, 50), Some((5, true)));
    // No exact, not the whole stack, no X: no fill click at all.
    let fixed: Vec<Option<String>> = vec![Some("Withdraw-1".into()), Some("Withdraw-All".into())];
    assert_eq!(ops::fill_click_in(&fixed, 7, 50), None);
    // The whole stack without an All label still routes through X.
    let no_all: Vec<Option<String>> = vec![Some("Withdraw-1".into()), Some("Withdraw-X".into())];
    assert_eq!(ops::fill_click_in(&no_all, 7, 7), Some((2, true)));
}

/// Characterization (T2.2): only the resolved Withdraw-X label is the
/// open-only dialog op; every other slot settles on the observed delta.
#[test]
fn bank_open_only_withdraw_x_reads_the_resolved_label() {
    let actions: Vec<Option<String>> = vec![
        Some("Withdraw-1".into()),
        Some("Withdraw-X".into()),
        Some("withdraw x".into()),
    ];
    assert!(!open_only_withdraw_x(&actions, 1));
    assert!(open_only_withdraw_x(&actions, 2));
    assert!(open_only_withdraw_x(&actions, 3));
    assert!(!open_only_withdraw_x(&actions, 0));
    assert!(!open_only_withdraw_x(&actions, 4));
    assert!(!open_only_withdraw_x(&actions, -1));
}

fn teller(
    index: usize,
    name: &str,
    x: i32,
    z: i32,
    level: i32,
    distance: i32,
) -> api::snapshot::NpcView {
    let tile = WorldTile { x, z, level };
    api::snapshot::NpcView {
        index,
        r#type: Some(1),
        name: Some(name.into()),
        actions: vec![Some("Bank".into())],
        tile,
        distance,
        animation: 0,
        animation_frame: 0,
        pose_animation: 0,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: -1,
        health: 0,
        total_health: 0,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 0,
        size: 1,
        network: tile,
        x,
        z,
        yaw: 0,
    }
}

/// Characterization: the host teller pick filters by name, gates by the
/// stand or player origin, then ranks network coordinates by stand, here,
/// and stable index.
#[test]
fn teller_pick_ranks_network_coords_by_stand_then_here_then_index() {
    let stand = WorldTile {
        x: 100,
        z: 100,
        level: 0,
    };
    let here = Some((90, 100, 0));
    let pick = |rows: &[api::snapshot::NpcView]| {
        teller_pick(rows, here, stand, "Banker").map(|npc| npc.index)
    };

    // Identical rendered poses and a favorable legacy distance cannot
    // outrank the closer NPC network path head.
    let mut rendered_winner = teller(10, "Banker", 100, 100, 0, 0);
    rendered_winner.network = tile(102, 100);
    let mut network_winner = teller(11, "Banker", 100, 100, 0, 1000);
    network_winner.network = tile(101, 100);
    assert_eq!(pick(&[rendered_winner, network_winner]), Some(11));

    // d_stand dominates the compatibility distance.
    assert_eq!(
        pick(&[
            teller(11, "Banker", 103, 100, 0, 1),
            teller(10, "Banker", 102, 100, 0, 7),
        ]),
        Some(10)
    );
    // A d_stand tie is decided by d_here, not compatibility distance.
    assert_eq!(
        pick(&[
            teller(10, "Banker", 102, 100, 0, 1),
            teller(11, "Banker", 98, 100, 0, 9),
        ]),
        Some(11)
    );
    // A (d_stand, d_here) tie is decided by stable index, not distance.
    // (102, 95) and (102, 105) are both Chebyshev 5 from the stand and
    // 12 from here.
    assert_eq!(
        pick(&[
            teller(10, "Banker", 102, 95, 0, 8),
            teller(11, "Banker", 102, 105, 0, 3),
        ]),
        Some(10)
    );
    assert_eq!(
        pick(&[
            teller(12, "Banker", 102, 95, 0, 3),
            teller(10, "Banker", 102, 105, 0, 3),
        ]),
        Some(10)
    );
    // Name filter: trimmed and case-folded; a wrong name at the stand
    // loses to the named teller farther away.
    assert_eq!(
        pick(&[
            teller(10, "Trader", 100, 100, 0, 0),
            teller(11, " banker ", 104, 100, 0, 5),
        ]),
        Some(11)
    );
    // Gate: beyond SAME_BANK of the stand and beyond 10 of here — and a
    // plane mismatch prices a teller out entirely. Within 10 of here
    // alone is enough.
    assert_eq!(pick(&[teller(10, "Banker", 120, 100, 0, 1)]), None);
    assert_eq!(pick(&[teller(10, "Banker", 100, 100, 1, 0)]), None);
    assert_eq!(pick(&[teller(10, "Banker", 85, 100, 0, 4)]), Some(10));
    // With no `here`, d_here is i32::MAX for every row and the stand
    // distance alone decides among the gated rows.
    assert_eq!(
        teller_pick(
            &[
                teller(10, "Banker", 104, 100, 0, 1),
                teller(11, "Banker", 101, 100, 0, 9),
            ],
            None,
            stand,
            "Banker",
        )
        .map(|npc| npc.index),
        Some(11)
    );
}

/// This module pairs fixed-base request construction with each tree's
/// production calculator for the real-content old/new result capture. It
/// does not add a private worker.
#[cfg(test)]
mod bank_pick_capture {
    use super::super::{
        BankPickJob, BankPickRequest, BankPickSpec, BankPickStepGate, BankPickWorkerJob,
        LegacyPickResult, PickKind, PickResult,
    };
    use super::*;
    use api::identity::{ProcessIncarnation, Settlement, SlotKey};
    use nav_planner::router::{SearchCursor, SearchPreflight, SearchRequest, SearchRequestShape};
    use std::fmt::Debug;
    use std::num::NonZeroU64;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::super::harness::request;
    fn request_for_banks(
        world: &Arc<NavWorld>,
        banks: Vec<NamedBank>,
        request_id: u64,
        generation: u64,
        walking: bool,
    ) -> Arc<BankPickRequest> {
        let facts = Arc::new(NamedBankFacts::from_banks(banks));
        let from = tile(0, 0);
        let state = WorldState::default();
        let BankCandidates {
            order,
            target_count,
        } = super::super::bank_candidates(
            world,
            &facts,
            from,
            &state,
            BankPreferences::default(),
            None,
            None,
        );
        super::super::make_bank_pick_request(
            request_id,
            nav_planner::producer::lease(world).unwrap(),
            facts,
            from,
            FindOptions::default(),
            Arc::new(state),
            order,
            target_count,
            (walking && target_count != 0).then_some(generation),
            None,
            false,
        )
    }

    fn legacy_result(
        request: &BankPickRequest,
        world: &NavWorld,
        walking: bool,
    ) -> LegacyPickResult {
        let first = request.first();
        let near = request.native.is_none()
            && first.is_some_and(|index| near_bank(request.from, request.route_target(index)));
        if first.is_none() || (near && !walking) {
            LegacyPickResult {
                index: first,
                access_tile: None,
                kind: if near {
                    PickKind::NearShortcut
                } else {
                    PickKind::NoCandidate
                },
                route: None,
            }
        } else {
            request.legacy_calculate(world, near)
        }
    }

    fn append_tile(out: &mut Vec<u8>, tile: WorldTile) {
        out.extend_from_slice(&tile.x.to_le_bytes());
        out.extend_from_slice(&tile.z.to_le_bytes());
        out.extend_from_slice(&tile.level.to_le_bytes());
    }

    fn append_blob(out: &mut Vec<u8>, value: &[u8]) {
        out.extend_from_slice(&(value.len() as u64).to_le_bytes());
        out.extend_from_slice(value);
    }

    fn outcome_bytes(
        label: &str,
        request: &BankPickRequest,
        generation: u64,
        index: Option<usize>,
        access_tile: Option<WorldTile>,
        kind: PickKind,
        route: Option<&dyn Debug>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        append_blob(&mut out, label.as_bytes());
        out.extend_from_slice(&generation.to_le_bytes());
        out.extend_from_slice(&request.request_id.to_le_bytes());
        out.extend_from_slice(&index.map_or(-1, |index| index as i32).to_le_bytes());
        out.push(kind as u8);
        match index {
            Some(index) => {
                out.push(1);
                let bank = request
                    .facts
                    .as_ref()
                    .expect("bank request retains its facts")
                    .banks()[index];
                append_blob(&mut out, bank.name.as_bytes());
                append_tile(&mut out, bank.tile);
                append_tile(&mut out, bank.air_tile());
                out.push(u8::from(bank.routable));
            }
            None => out.push(0),
        }
        match access_tile {
            Some(tile) => {
                out.push(1);
                append_tile(&mut out, tile);
            }
            None => out.push(0),
        }
        if let Some(route) = route {
            out.push(1);
            append_blob(&mut out, format!("{route:?}").as_bytes());
        } else {
            out.push(0);
        }
        if request.native.is_some() {
            let selected = request.selected(index, kind, access_tile);
            append_blob(&mut out, format!("{selected:?}").as_bytes());
        } else {
            append_blob(&mut out, &[]);
        }
        out
    }

    fn service() -> Arc<parking_lot::Mutex<WorkService>> {
        static NEXT_NONCE: AtomicU64 = AtomicU64::new(1);
        let nonce = NEXT_NONCE.fetch_add(1, Ordering::Relaxed);
        let incarnation = ProcessIncarnation::from_start_nonce(
            NonZeroU64::new(nonce).expect("test service nonce remains nonzero"),
        );
        Arc::new(parking_lot::Mutex::new(WorkService::with_clock_for_tests(
            incarnation,
            Arc::new(api::work::SystemClock),
        )))
    }

    fn wait_for_returned_capacity(
        service: &Arc<parking_lot::Mutex<WorkService>>,
        expected_jobs: usize,
    ) {
        // Terminal publication precedes the request thread's final charge return.
        loop {
            let observed = service.lock().publications().capacity().sequence();
            if service.lock().capacity().jobs() == expected_jobs {
                break;
            }
            WorkService::wait_for_capacity_change(service, observed);
        }
    }

    struct BankPickGateRelease(Option<mpsc::SyncSender<()>>);

    impl BankPickGateRelease {
        fn release(&mut self) {
            if let Some(sender) = self.0.take() {
                let _ = sender.send(());
            }
        }
    }

    impl Drop for BankPickGateRelease {
        fn drop(&mut self) {
            self.release();
        }
    }

    fn scope() -> Scope {
        Scope::Slot(SlotKey::from_incarnation(1).unwrap())
    }

    #[test]
    fn stored_ticket_reconstructs_exact_revision_and_rejects_wrong_revision() {
        let service = service();
        let scope = scope();
        let world = world(false);
        let request = request_for_banks(&world, vec![bank("bank", 8, 8)], 1, 1, true);
        let (input, preflights) = request
            .work_input(1, false, "test")
            .expect("test request has a bounded route search");
        let job = BankPickJob {
            generation: 1,
            request,
            deadline: None,
        };
        let work = BankPickWorkerJob::for_job("test", job, input, preflights);
        let ticket = {
            let mut service = service.lock();
            let identity = service.mint_identity(scope, None).unwrap();
            let conditions = ProcessConditions::new(service.incarnation());
            service
                .try_submit::<BankPickSpec, _>(identity, &input, work, &conditions)
                .unwrap_or_else(|refused| {
                    let (reason, _) = refused.into_parts();
                    panic!("ticket test submission refused: {reason:?}")
                })
        };
        WorkService::wait_terminal(&service, &ticket).unwrap();

        let stored = super::super::BankPickTicketRef::from_ticket(ticket);
        let reconstructed = stored.ticket();
        assert_eq!(reconstructed.identity(), ticket.identity());
        assert_eq!(reconstructed.revision(), ticket.revision());
        assert!(service.lock().borrow_terminal(&reconstructed).is_ok());

        let wrong_revision = WorkTicket::<BankPickSpec>::new(
            stored.identity,
            stored.revision.next().expect("test revision can advance"),
        );
        assert!(matches!(
            service.lock().borrow_terminal(&wrong_revision),
            Err(api::work::LedgerError::StaleIdentity)
        ));
    }

    fn cooperative_bytes(
        service: &Arc<parking_lot::Mutex<WorkService>>,
        scope: Scope,
        label: &str,
        request: Arc<BankPickRequest>,
        generation: u64,
        walking: bool,
    ) -> Vec<u8> {
        let first = request.first();
        let near = request.native.is_none()
            && first.is_some_and(|index| near_bank(request.from, request.route_target(index)));
        if first.is_none() || (near && !walking) {
            let kind = if near {
                PickKind::NearShortcut
            } else {
                PickKind::NoCandidate
            };
            let result = PickResult::plain(first, None, kind);
            let bytes = outcome_bytes(
                label,
                &request,
                generation,
                result.index,
                result.access_tile,
                result.kind,
                None,
            );
            let retained = result.owner_result_bytes().unwrap();
            eprintln!("bank_pick_result_bytes label={label} bytes={retained}");
            let reservation = nav_planner::producer::OwnerResultLedger::shared()
                .try_reserve_bytes(retained)
                .unwrap();
            drop(reservation.hold(result));
            return bytes;
        }

        let route_only = near;
        let (input, preflights) = request
            .work_input(generation, route_only, "test")
            .expect("capture request has a bounded route search");
        let job = BankPickJob {
            generation,
            request: Arc::clone(&request),
            deadline: None,
        };
        let work = BankPickWorkerJob::for_job("test", job, input, preflights);
        let ticket = {
            let mut service = service.lock();
            let identity = service.mint_identity(scope, None).unwrap();
            let conditions = ProcessConditions::new(service.incarnation());
            service
                .try_submit::<BankPickSpec, _>(identity, &input, work, &conditions)
                .unwrap_or_else(|refused| {
                    let (reason, _) = refused.into_parts();
                    panic!("real-content bank-pick capture refused: {reason:?}")
                })
        };
        WorkService::wait_terminal(service, &ticket)
            .expect("cooperative bank-pick capture returns");
        let result_bytes = {
            let service = service.lock();
            match service.borrow_terminal(&ticket).unwrap() {
                Some(Settlement::Completed(result)) => result
                    .owner_result_bytes()
                    .expect("captured result has a bounded owner charge"),
                _ => panic!("cooperative capture did not complete"),
            }
        };
        eprintln!("bank_pick_result_bytes label={label} bytes={result_bytes}");
        let reservation = nav_planner::producer::OwnerResultLedger::shared()
            .try_reserve_bytes(result_bytes)
            .expect("captured result fits exact owner custody");
        let result = match service.lock().consume(&ticket).unwrap() {
            Settlement::Completed(result) => result,
            _ => panic!("captured result changed before consume"),
        };
        let route_debug = result.route.as_ref().map(|route| route as &dyn Debug);
        if result.route.is_some() {
            assert!(
                result.nav_lease.is_some(),
                "route result retains its nav lease"
            );
        }
        let bytes = outcome_bytes(
            label,
            &request,
            generation,
            result.index,
            result.access_tile,
            result.kind,
            route_debug,
        );
        let owner = result.into_owner_result(ticket.identity(), ticket.revision(), reservation);
        if let Some(plan) = owner.value().plan.as_ref() {
            assert_eq!(plan.lease.identity(), ticket.identity());
            assert_eq!(plan.lease.revision(), ticket.revision());
            assert!(plan.lease.view(&request.lease).is_ok());
        }
        drop(owner);
        bytes
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The capture compares the same complete real request against both implementations."
    )]
    fn append_case(
        output: &mut Vec<u8>,
        service: &Arc<parking_lot::Mutex<WorkService>>,
        scope: Scope,
        label: &str,
        world: &Arc<NavWorld>,
        request_id: u64,
        generation: u64,
        from: WorldTile,
        state: WorldState,
        walking: bool,
        native: Option<NativeBankPickInput>,
    ) {
        let request = request(world, request_id, generation, from, state, walking, native);
        let legacy = legacy_result(&request, world, walking);
        let legacy_route = legacy.route.as_ref().map(|route| route as &dyn Debug);
        let old = outcome_bytes(
            label,
            &request,
            generation,
            legacy.index,
            legacy.access_tile,
            legacy.kind,
            legacy_route,
        );
        let new = cooperative_bytes(
            service,
            scope,
            label,
            Arc::clone(&request),
            generation,
            walking,
        );
        assert_eq!(old, new, "old/new bank-pick bytes differ for {label}");
        append_blob(output, &old);
    }

    #[test]
    #[ignore = "requires NAV_PACK for the immutable real 289 navpack and BOT_BANK_PICK_CAPTURE_OUT"]
    fn captures_real_content_bank_pick_outcomes() {
        let Some(pack) = api::test_support::local_asset_path(
            "NAV_PACK",
            "",
            "reviewed real 289 navpack for bank-pick capture",
        ) else {
            return;
        };
        let loaded = NavWorld::load_pack(&pack).unwrap();
        loaded
            .bind_named_bank_facts(
                &api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap(),
            )
            .unwrap();
        let world = Arc::new(loaded);
        let state = WorldState::default().with_map_members(true);
        let service = service();
        let scope = scope();
        let mut output = Vec::new();

        append_case(
            &mut output,
            &service,
            scope,
            "compat-select-far",
            &world,
            1,
            1,
            tile(3080, 3472),
            state.clone(),
            false,
            None,
        );
        append_case(
            &mut output,
            &service,
            scope,
            "compat-select-near",
            &world,
            2,
            2,
            tile(3093, 3490),
            state.clone(),
            false,
            None,
        );
        append_case(
            &mut output,
            &service,
            scope,
            "compat-walk-near",
            &world,
            3,
            3,
            tile(3093, 3490),
            state.clone(),
            true,
            None,
        );
        append_case(
            &mut output,
            &service,
            scope,
            "compat-walk-lumbridge",
            &world,
            4,
            4,
            tile(3222, 3218),
            state.clone(),
            true,
            None,
        );

        let banks = world.named_bank_facts().unwrap().banks().to_vec();
        let (slot, action) =
            native_pick_action(banks.clone(), tile(3080, 3472), Some("Edgeville"), false);
        let authority = action.authority();
        let script::native::HostEffect::BankPick(native_request) = action.effect else {
            panic!("native capture must use the real BankPick action");
        };
        let evidence = EvidenceStamp {
            run: authority.run(),
            tick: 1,
            sequence: 1,
        };
        append_case(
            &mut output,
            &service,
            scope,
            "native-explicit-edgeville",
            &world,
            authority.request_id().get(),
            5,
            native_request.from,
            state.clone(),
            false,
            Some(NativeBankPickInput {
                request: native_request,
                authority,
                evidence,
            }),
        );
        drop(slot);

        let (slot, action) = native_pick_action(banks, tile(3080, 3472), None, false);
        let authority = action.authority();
        let script::native::HostEffect::BankPick(native_request) = action.effect else {
            panic!("native auto capture must use the real BankPick action");
        };
        let evidence = EvidenceStamp {
            run: authority.run(),
            tick: 2,
            sequence: 1,
        };
        append_case(
            &mut output,
            &service,
            scope,
            "native-auto",
            &world,
            authority.request_id().get(),
            6,
            native_request.from,
            state,
            false,
            Some(NativeBankPickInput {
                request: native_request,
                authority,
                evidence,
            }),
        );
        drop(slot);

        let path = std::env::var_os("BOT_BANK_PICK_CAPTURE_OUT")
            .expect("set BOT_BANK_PICK_CAPTURE_OUT to the capture destination");
        std::fs::write(path, output).unwrap();
    }

    #[test]
    #[ignore = "requires canonical NAV_PACK_289, NAV_FLAGS_289, and BOT_BANK_PICK_RETURN_PROOF_OUT"]
    fn canonical_289_edgeville_bank_return_route_selects_within_window() {
        fn sha256_file(path: &std::path::Path) -> String {
            use sha2::Digest;
            use std::io::Read;

            let mut file = std::fs::File::open(path).unwrap();
            let mut hasher = sha2::Sha256::new();
            let mut buffer = [0; 64 * 1024];
            loop {
                let read = file.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
            }
            format!("{:x}", hasher.finalize())
        }

        let pack = api::test_support::local_asset_path(
            "NAV_PACK_289",
            "",
            "canonical 289 bank-return proof navpack",
        )
        .expect("NAV_PACK_289 must identify the canonical 289 navpack");
        let flags = api::test_support::local_asset_path(
            "NAV_FLAGS_289",
            "",
            "canonical 289 bank-return proof navflags",
        )
        .expect("NAV_FLAGS_289 must identify the canonical 289 navflags");
        let pack_sha256 = sha256_file(&pack);
        let flags_sha256 = sha256_file(&flags);
        assert_eq!(
            pack_sha256,
            "946709cf75b3086c348ac295b6147c33f8f1356456979a0518b7f7804ed8f12e"
        );
        assert_eq!(
            flags_sha256,
            "67e4094dff06def5cf8abc172ce751f4ca8679532ba04c1ba15ab6bf668c7a4a"
        );

        let loaded = NavWorld::load_pack(&pack).unwrap();
        let selected = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
        loaded.bind_named_bank_facts(&selected).unwrap();
        let world = Arc::new(loaded);
        let banks = world.named_bank_facts().unwrap().banks().to_vec();
        let start = tile(3080, 3472);
        let return_to = start;
        let (_slot, action) =
            native_pick_action_with_selected_data(banks, start, Some("Edgeville"), false, selected);
        let authority = action.authority();
        let script::native::HostEffect::BankPick(mut native_request) = action.effect else {
            panic!("the proof must use the production native Select request");
        };
        native_request.return_to = Some(return_to);
        let evidence = EvidenceStamp {
            run: authority.run(),
            tick: 1,
            sequence: 1,
        };
        let pick_request = request(
            &world,
            authority.request_id().get(),
            1,
            start,
            WorldState::default().with_map_members(true),
            false,
            Some(NativeBankPickInput {
                request: native_request,
                authority,
                evidence,
            }),
        );
        assert_eq!(pick_request.return_target(), Some(return_to));

        let queued_at = Instant::now();
        let deadline = queued_at + super::super::BANK_SELECTION_WINDOW;
        let (input, preflights) = pick_request
            .work_input(1, false, "canonical-return-proof")
            .expect("the real native bank request must be admissible");
        let job = BankPickJob {
            generation: 1,
            request: Arc::clone(&pick_request),
            deadline: Some(deadline),
        };
        let mut worker =
            BankPickWorkerJob::for_job("canonical-return-proof", job, input, preflights);
        let search_timings = Arc::new(parking_lot::Mutex::new(
            super::super::BankPickSearchTimings::default(),
        ));
        worker.inner.search_timings = Some(Arc::clone(&search_timings));

        let service = service();
        let scope = scope();
        let ticket = {
            let mut service = service.lock();
            let identity = service.mint_identity(scope, None).unwrap();
            let conditions = ProcessConditions::new(service.incarnation());
            service
                .try_submit::<BankPickSpec, _>(identity, &input, worker, &conditions)
                .unwrap_or_else(|refused| {
                    let (reason, _) = refused.into_parts();
                    panic!("canonical return-proof submission refused: {reason:?}")
                })
        };
        WorkService::wait_terminal(&service, &ticket)
            .expect("the scheduled native bank-pick worker must complete");
        let result = match service.lock().consume(&ticket).unwrap() {
            Settlement::Completed(result) => result,
            _ => panic!("the canonical native bank-pick worker did not complete"),
        };
        let selected = pick_request.selected(result.index, result.kind, result.access_tile);
        let total_elapsed = queued_at.elapsed();
        let bank = result.index.and_then(|index| {
            pick_request
                .facts
                .as_ref()
                .and_then(|facts| facts.banks().get(index).copied())
        });
        let (outbound, return_route) = {
            let timings = search_timings.lock();
            (timings.outbound, timings.return_route)
        };
        let report = serde_json::json!({
            "schema": 1,
            "case": "canonical real 289 native Edgeville bank pick with a return search",
            "nav_pack": pack.display().to_string(),
            "nav_pack_sha256": pack_sha256,
            "nav_flags": flags.display().to_string(),
            "nav_flags_sha256": flags_sha256,
            "start_tile": [start.x, start.z, start.level],
            "selected_bank": bank.map(|bank| bank.name),
            "bank_tile": bank.map(|bank| [bank.tile.x, bank.tile.z, bank.tile.level]),
            "bank_access_tile": result.access_tile.map(|tile| [tile.x, tile.z, tile.level]),
            "return_tile": [return_to.x, return_to.z, return_to.level],
            "required_items": [],
            "selected_outcome": format!("{selected:?}"),
            "result_kind": format!("{:?}", result.kind),
            "deadline_ms": super::super::BANK_SELECTION_WINDOW.as_millis(),
            "total_elapsed_ns": total_elapsed.as_nanos(),
            "deadline_ns": super::super::BANK_SELECTION_WINDOW.as_nanos(),
            "timer_start": "queued_at starts immediately before work_input and anchors BankPickJob.deadline.",
            "timer_includes": "work_input preflight, worker construction, WorkService queue submission and scheduling, worker slices, terminal wait, and selected-outcome projection.",
            "timer_stops": "after terminal consumption and selected-outcome projection, before evidence serialization.",
            "timer_excludes": "navpack loading, bank-fact binding, native Select construction, and request construction.",
            "phase_timer_scope": "Each phase runs from immediately before SearchCursor construction through CursorStep::Complete, including worker scheduling between slices.",
            "settled_source": "SearchCompletion::forward_settled()",
            "outbound": outbound.map(|timing| serde_json::json!({
                "elapsed_ns": timing.elapsed.as_nanos(),
                "settled_nodes": timing.settled,
            })),
            "return": return_route.map(|timing| serde_json::json!({
                "elapsed_ns": timing.elapsed.as_nanos(),
                "settled_nodes": timing.settled,
            })),
        });
        let output = std::env::var_os("BOT_BANK_PICK_RETURN_PROOF_OUT")
            .expect("set BOT_BANK_PICK_RETURN_PROOF_OUT to the evidence path");
        std::fs::write(&output, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        eprintln!("bank_pick_return_route_proof {report}");
        drop(_slot);

        let outbound = outbound.expect("the outbound First search must complete");
        let return_route = return_route.expect("the return Single search must complete");
        assert!(
            outbound.settled > 0,
            "the outbound search must settle real nodes"
        );
        assert!(
            return_route.settled > 0,
            "the return search must settle real nodes"
        );
        assert_eq!(result.kind, PickKind::Reachable);
        assert!(
            result.access_tile.is_some(),
            "a reachable result retains its real access tile"
        );
        assert_eq!(
            bank.expect("a successful result retains the selected bank")
                .name,
            "Edgeville"
        );
        assert_eq!(
            selected
                .expect("a successful return check selects a bank")
                .kind,
            script::native_bank::PickKind::Reachable
        );
        assert!(
            outbound.elapsed + return_route.elapsed <= total_elapsed,
            "the sequential search timings must fit inside the whole pick timing"
        );
        assert!(
            total_elapsed < super::super::BANK_SELECTION_WINDOW,
            "the measured native pick must fit inside the five-second deadline"
        );
    }

    #[test]
    #[ignore = "requires NAV_PACK for the immutable real 289 navpack"]
    fn qualifies_real_content_bank_pick_whole_job_memory() {
        use api::identity::Deadline;
        use api::work::{MonotonicClock, SharedCancellation, SliceBudget, SystemClock};
        use std::num::NonZeroU32;

        let Some(pack) = api::test_support::local_asset_path(
            "NAV_PACK",
            "",
            "reviewed real 289 navpack for bank-pick memory qualification",
        ) else {
            return;
        };
        let loaded = NavWorld::load_pack(&pack).unwrap();
        loaded
            .bind_named_bank_facts(
                &api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap(),
            )
            .unwrap();
        let world = Arc::new(loaded);
        let mut charge_bytes = 0;
        let mut result_bytes = 0;
        let mut slices = 0;
        let mut largest_slice = Duration::ZERO;
        let mut completed = false;
        let allocations = allocation_counter::measure(|| {
            let request = request(
                &world,
                1,
                1,
                tile(3080, 3472),
                WorldState::default().with_map_members(true),
                true,
                None,
            );
            let (input, preflights) = request.work_input(1, false, "test").unwrap();
            charge_bytes = input.charge.total_bytes().unwrap();
            let mut worker = BankPickWorkerJob::for_job(
                "test",
                BankPickJob {
                    generation: 1,
                    request,
                    deadline: None,
                },
                input,
                preflights,
            );
            let clock = SystemClock;
            let cancellation = SharedCancellation::new();
            for _ in 0..100_000 {
                let budget = SliceBudget::new(
                    NonZeroU32::new(64).unwrap(),
                    Deadline::after(clock.now(), Duration::from_millis(10)),
                );
                let mut context = StepContext::new(&clock, budget, &cancellation);
                let started = Instant::now();
                let outcome = worker.step(&mut context);
                largest_slice = largest_slice.max(started.elapsed());
                slices += 1;
                match outcome {
                    StepOutcome::Yielded => {}
                    StepOutcome::Completed(result) => {
                        assert!(result.route.is_some(), "real bank route must complete");
                        result_bytes = result.owner_result_bytes().unwrap();
                        completed = true;
                        break;
                    }
                    StepOutcome::Failed(never) => match never {},
                }
            }
            assert!(completed, "bank search exceeded the bounded slice count");
        });
        eprintln!(
            "bank_pick_whole_job peak_bytes={} charge_bytes={charge_bytes} \
             result_bytes={result_bytes} slices={slices} largest_slice_ns={}",
            allocations.bytes_max,
            largest_slice.as_nanos(),
        );
        assert!(charge_bytes <= BANK_PICK_JOB_BYTES);
        assert!(
            allocations.bytes_max <= charge_bytes as u64,
            "whole-job allocations exceed the admitted charge: {allocations:?}"
        );
        assert!(result_bytes <= 64 * 1024 * 1024);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a captured live Select input, its real navpack, and an output path"]
    fn measures_captured_native_bank_pick_cpu() {
        super::super::harness::measures_captured_native_bank_pick_cpu();
    }

    fn stage_pick(
        navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
        world: Arc<NavWorld>,
        request_id: u64,
        generation: u64,
        scope: Scope,
        gate: Option<BankPickStepGate>,
    ) {
        let facts = navs
            .lock()
            .unwrap()
            .get("test")
            .and_then(|bot| bot.bank_pick.facts.clone())
            .unwrap();
        let state = WorldState::default();
        let from = tile(0, 0);
        let BankCandidates {
            order,
            target_count,
        } = super::super::bank_candidates(
            &world,
            &facts,
            from,
            &state,
            BankPreferences::default(),
            None,
            None,
        );
        let request = super::super::make_bank_pick_request(
            request_id,
            nav_planner::producer::lease(&world).unwrap(),
            facts,
            from,
            FindOptions::default(),
            Arc::new(state),
            order,
            target_count,
            None,
            None,
            false,
        );
        let deadline = Some(Instant::now() + BANK_SELECTION_WINDOW);
        let job = BankPickJob {
            generation,
            request: Arc::clone(&request),
            deadline,
        };
        let (input, preflights) = request.work_input(generation, false, "test").unwrap();
        let worker = match gate {
            Some(gate) => BankPickWorkerJob::gated(
                "test",
                super::super::CooperativeBankPickJob::new(job, input, preflights),
                gate,
            ),
            None => BankPickWorkerJob::for_job("test", job, input, preflights),
        };
        let mut all = navs.lock().unwrap();
        let pick = &mut all.get_mut("test").unwrap().bank_pick;
        pick.generation = generation;
        pick.last_id = request_id;
        pick.current = Some(super::super::ActivePick {
            job: BankPickJob {
                generation,
                request,
                deadline,
            },
            scope,
            deadline,
            ticket: None,
            cancellation: None,
            pending_job: Some(Box::new(worker)),
            submitting: false,
            capacity_sequence: None,
            owner_result_full: false,
            last_submission_refusal: None,
        });
    }

    #[test]
    fn bank_preflight_charges_shape_future_and_materializes_targets_in_worker() {
        let world = world(false);
        let request = request_for_banks(
            &world,
            vec![bank("first", 8, 8), bank("second", 12, 12)],
            1,
            1,
            false,
        );
        let expected = request
            .order
            .iter()
            .filter_map(|candidate| {
                let bank = &request
                    .facts
                    .as_ref()
                    .expect("bank request retains its facts")
                    .banks()[candidate.index];
                bank.routable.then_some(bank.tile)
            })
            .collect::<Vec<_>>();
        let target_count = request.target_count;
        let mut preflight_result = None;
        let allocations = allocation_counter::measure(|| {
            preflight_result = request.work_input(1, false, "test");
        });
        assert_eq!(
            allocations.count_total, 0,
            "shape-only preflight allocates nothing"
        );
        let (input, preflights) =
            preflight_result.expect("bounded bank request preflights before admission");
        let primary = preflights
            .primary
            .as_ref()
            .expect("primary preflight exists");
        assert_eq!(primary.kind, super::super::BankPickSearchKind::Many);
        assert_eq!(
            primary.token.input_bytes(),
            target_count * std::mem::size_of::<WorldTile>()
        );
        let reservation = primary.token.reservation();
        assert_eq!(reservation.zone_filter_bytes, 0);
        assert_eq!(
            input.charge.input_bytes(),
            input.base_input_bytes + primary.token.input_bytes() + reservation.future_layout_bytes
        );
        assert!(reservation.peak_bytes >= reservation.result_bytes);
        assert_eq!(input.charge.scratch_bytes(), reservation.peak_bytes);
        assert_eq!(input.charge.result_bytes(), 0);
        assert_eq!(
            input.charge.total_bytes(),
            Some(
                input.base_input_bytes
                    + primary.token.input_bytes()
                    + reservation.future_layout_bytes
                    + reservation.peak_bytes
            )
        );
        assert!(input.charge.total_bytes().unwrap() <= BANK_PICK_JOB_BYTES);

        let job = BankPickJob {
            generation: 1,
            request: Arc::clone(&request),
            deadline: None,
        };
        let mut worker = super::super::CooperativeBankPickJob::new(job, input, preflights);
        assert!(worker.search_request.is_none());
        assert!(worker.target_buffer.is_none());

        worker
            .begin_search_materialization(super::super::BankPickSearchKind::Many)
            .unwrap();
        assert_eq!(
            worker.target_buffer.as_ref().unwrap().capacity(),
            target_count
        );
        assert!(worker.search_request.is_none());
        assert!(
            worker.retained().bytes() <= worker.input.charge.total_bytes().unwrap(),
            "the allocated target capacity remains inside its preflight charge"
        );
        while worker.build_order < worker.job.request.order.len() {
            worker
                .materialize_target_or_row(super::super::BankPickSearchKind::Many)
                .unwrap();
        }
        worker
            .finish_target_materialization(super::super::BankPickSearchKind::Many)
            .unwrap();
        match worker.search_request.take().unwrap() {
            SearchRequest::Many { targets, .. } => {
                assert_eq!(targets.as_ref(), expected.as_slice())
            }
            _ => panic!("bank candidate targets retain their ordered Many request"),
        }
    }

    #[test]
    fn bank_pick_result_limit_rejects_oversize_without_clipping() {
        let maximum = nav_planner::producer::OWNER_RESULT_MAX_BYTES;
        assert!(super::super::bank_pick_result_within_bound(maximum));
        assert!(!super::super::bank_pick_result_within_bound(maximum + 1));
    }

    #[test]
    fn oversized_owner_result_reservation_releases_completed_terminal_charge() {
        let service = service();
        let scope = scope();
        let navs = navs(vec![bank("bank", 8, 8)]);
        let world = world(false);
        stage_pick(&navs, Arc::clone(&world), 1, 1, scope, None);
        assert!(super::super::submit_pending_bank_pick_with_service(
            &navs, "test", scope, true, &service,
        ));
        let (ticket, job) = {
            let all = navs.lock().unwrap();
            let active = all["test"].bank_pick.current.as_ref().unwrap();
            (active.ticket.unwrap().ticket(), active.job.clone())
        };
        WorkService::wait_terminal(&service, &ticket)
            .expect("bank-pick terminal completes before owner reservation");
        let (terminal_before, noops_before) = {
            let service = service.lock();
            let result = match service.borrow_terminal(&ticket).unwrap() {
                Some(Settlement::Completed(result)) => result,
                _ => panic!("bank-pick terminal completed before owner reservation"),
            };
            (
                (result.index, result.access_tile, result.kind),
                service.cancellation_handle_noops(),
            )
        };

        assert!(super::super::reserve_bank_pick_result(
            &navs,
            "test",
            scope,
            &job,
            ticket,
            nav_planner::producer::OWNER_RESULT_MAX_BYTES + 1,
            nav_planner::producer::OwnerResultLedger::shared(),
        )
        .is_none());
        drop(job);
        assert!(navs.lock().unwrap()["test"].bank_pick.current.is_none());
        wait_for_returned_capacity(&service, 0);
        let service = service.lock();
        assert_eq!(service.capacity(), api::work::WorkCapacity::EMPTY);
        assert_eq!(service.cancellation_handle_noops(), noops_before + 1);
        match service
            .borrow_terminal(&ticket)
            .expect("abandoning an unconsumed terminal preserves its identity")
        {
            Some(Settlement::Completed(result)) => assert_eq!(
                (result.index, result.access_tile, result.kind),
                terminal_before,
                "owner reservation refusal does not rewrite the completed terminal"
            ),
            _ => panic!("owner reservation refusal must not rewrite the completed terminal"),
        }
    }

    #[test]
    fn full_owner_ledger_keeps_the_completed_terminal_charged_for_retry() {
        let service = service();
        let scope = scope();
        let navs = navs(vec![bank("bank", 8, 8)]);
        let world = world(false);
        stage_pick(&navs, Arc::clone(&world), 1, 1, scope, None);
        assert!(super::super::submit_pending_bank_pick_with_service(
            &navs, "test", scope, true, &service,
        ));
        let (ticket, job) = {
            let all = navs.lock().unwrap();
            let active = all["test"].bank_pick.current.as_ref().unwrap();
            (active.ticket.unwrap().ticket(), active.job.clone())
        };
        WorkService::wait_terminal(&service, &ticket)
            .expect("bank-pick terminal completes before owner reservation");
        let bytes = match service.lock().borrow_terminal(&ticket).unwrap() {
            Some(Settlement::Completed(result)) => result
                .owner_result_bytes()
                .expect("completed bank pick has a bounded owner charge"),
            _ => panic!("bank-pick terminal did not complete"),
        };
        assert!(bytes > 0);

        let full_ledger = nav_planner::producer::OwnerResultLedger::with_limits(bytes - 1, bytes);
        super::super::consume_completed_bank_pick(
            &navs,
            "test",
            scope,
            job.clone(),
            ticket,
            bytes,
            &service,
            &full_ledger,
        );
        let retained_request = {
            let all = navs.lock().unwrap();
            let active = all["test"].bank_pick.current.as_ref().unwrap();
            assert_eq!(active.ticket.unwrap().ticket(), ticket);
            assert!(active.owner_result_full);
            Arc::clone(&active.job.request)
        };
        assert!(Arc::ptr_eq(&retained_request, &job.request));
        assert_eq!(full_ledger.used_bytes(), 0);
        assert_eq!(service.lock().capacity().jobs(), 1);
        assert!(matches!(
            service.lock().borrow_terminal(&ticket),
            Ok(Some(Settlement::Completed(_)))
        ));

        let ledger = nav_planner::producer::OwnerResultLedger::with_limits(bytes, bytes);
        super::super::consume_completed_bank_pick(
            &navs, "test", scope, job, ticket, bytes, &service, &ledger,
        );
        let (posted, retained) = {
            let all = navs.lock().unwrap();
            let pick = &all["test"].bank_pick;
            assert!(pick.current.is_none());
            let retained = pick
                .owner_result
                .as_ref()
                .unwrap()
                .value()
                .owner_result_bytes()
                .unwrap();
            (pick.posted, retained)
        };
        assert_eq!(posted.request_id, 1);
        assert_eq!(posted.generation, 1);
        assert_eq!(posted.bank_index, 0);
        assert_eq!(posted.kind, PickKind::Reachable as u8);
        assert_eq!(retained, bytes);
        assert_eq!(ledger.used_bytes(), bytes);
        wait_for_returned_capacity(&service, 0);
        assert_eq!(service.lock().capacity(), api::work::WorkCapacity::EMPTY);

        drop(navs);
        assert_eq!(ledger.used_bytes(), 0);
    }

    #[test]
    fn walking_pick_publishes_a_borrowed_compact_route_and_rejects_a_stale_owner() {
        for stale in [false, true] {
            let service = service();
            let scope = scope();
            let banks = vec![bank("bank", 8, 8)];
            let navs = navs(banks.clone());
            let world = world(false);
            let request = request_for_banks(&world, banks, 7, 11, true);
            let (input, preflights) = request.work_input(11, false, "test").unwrap();
            let job = BankPickJob {
                generation: 11,
                request: Arc::clone(&request),
                deadline: None,
            };
            let worker = BankPickWorkerJob::for_job("test", job.clone(), input, preflights);
            {
                let mut all = navs.lock().unwrap();
                let bot = all.get_mut("test").unwrap();
                bot.route_generation = 11;
                bot.requested_route = request.first().map(|index| request.route_key(index));
                bot.bank_pick.generation = 11;
                bot.bank_pick.last_id = 7;
                bot.bank_pick.current = Some(super::super::ActivePick {
                    job: job.clone(),
                    scope,
                    deadline: None,
                    ticket: None,
                    cancellation: None,
                    pending_job: Some(Box::new(worker)),
                    submitting: false,
                    capacity_sequence: None,
                    owner_result_full: false,
                    last_submission_refusal: None,
                });
            }
            assert!(super::super::submit_pending_bank_pick_with_service(
                &navs, "test", scope, true, &service,
            ));
            let ticket = navs.lock().unwrap()["test"]
                .bank_pick
                .current
                .as_ref()
                .unwrap()
                .ticket
                .unwrap()
                .ticket();
            WorkService::wait_terminal(&service, &ticket).unwrap();
            let bytes = match service.lock().borrow_terminal(&ticket).unwrap() {
                Some(Settlement::Completed(result)) => result.owner_result_bytes().unwrap(),
                _ => panic!("walking selection did not complete"),
            };
            if stale {
                navs.lock()
                    .unwrap()
                    .get_mut("test")
                    .unwrap()
                    .route_generation += 1;
            }
            let ledger = nav_planner::producer::OwnerResultLedger::with_limits(bytes, bytes);
            super::super::consume_completed_bank_pick(
                &navs, "test", scope, job, ticket, bytes, &service, &ledger,
            );
            {
                let all = navs.lock().unwrap();
                let bot = &all["test"];
                assert!(
                    bot.route.is_none(),
                    "compact publication must not expand a legacy route"
                );
                assert_eq!(bot.has_route(), !stale);
                assert!(bot.bank_pick.current.is_none());
                if !stale {
                    let path = bot.route_path_for_follow().unwrap();
                    let plan = path.plan_for_follow().unwrap();
                    assert_eq!(plan.identity(), ticket.identity());
                    assert_eq!(plan.revision(), ticket.revision());
                    let Some(crate::walk_map::RouteProjectionPath::Compact(view)) =
                        bot.route_projection()
                    else {
                        panic!("the map must borrow the same compact route");
                    };
                    assert_eq!(view.destination(), plan.destination());
                    assert_eq!(bot.route_destination(), Some(plan.destination()));
                    assert!(view.legs().next().is_some());
                    assert_eq!(ledger.used_bytes(), bytes);
                } else {
                    assert_eq!(ledger.used_bytes(), 0);
                    assert!(bot.bank_pick.owner_result.is_none());
                }
            }
            wait_for_returned_capacity(&service, 0);
            assert_eq!(service.lock().capacity(), api::work::WorkCapacity::EMPTY);
            drop(navs);
            assert_eq!(ledger.used_bytes(), 0);
        }
    }

    #[test]
    fn many_cursor_and_results_are_dropped_before_single_fallback() {
        let world = world(false);
        let request = request_for_banks(&world, vec![bank("bank", 8, 8)], 1, 7, true);
        let (input, preflights) = request
            .work_input(7, false, "test")
            .expect("walking request has a bounded Many and Single reservation");
        let charge = input.charge;
        let revision = input.revision;
        let job = BankPickJob {
            generation: 7,
            request,
            deadline: None,
        };
        let mut worker = super::super::CooperativeBankPickJob::new(job, input, preflights);
        worker
            .begin_search_materialization(super::super::BankPickSearchKind::Many)
            .unwrap();
        while worker.build_order < worker.job.request.order.len() {
            worker
                .materialize_target_or_row(super::super::BankPickSearchKind::Many)
                .unwrap();
        }
        worker
            .finish_target_materialization(super::super::BankPickSearchKind::Many)
            .unwrap();
        let many_request = worker.search_request.take().unwrap();
        let many_preflight = worker.current_preflight().unwrap();
        let shared_state = Arc::clone(&worker.job.request.state);
        let state_refs = Arc::strong_count(&shared_state);
        worker.cursor = Some(
            SearchCursor::new_preflighted(
                many_request,
                worker.job.request.lease.clone(),
                Arc::clone(&shared_state),
                many_preflight,
            )
            .unwrap(),
        );
        worker.stage = super::super::BankPickStage::Search;
        worker.pending_many_results =
            Some(vec![Err(nav_planner::router::TargetError::NoPath)].into_boxed_slice());
        assert_eq!(Arc::strong_count(&shared_state), state_refs + 1);
        assert!(worker.cursor.is_some());
        assert!(worker.pending_many_results.is_some());

        worker.start_fallback_search();

        assert!(worker.cursor.is_none());
        assert!(worker.target_buffer.is_none());
        assert!(worker.pending_many_results.is_none());
        assert!(worker.pending_route.is_none());
        assert!(worker.search_preflights.primary.is_none());
        assert!(worker.search_preflights.fallback.is_some());
        assert_eq!(Arc::strong_count(&shared_state), state_refs);
        assert!(matches!(
            &worker.search_request,
            Some(SearchRequest::Single { .. })
        ));
        assert_eq!(worker.input.charge, charge);
        assert_eq!(worker.input.revision, revision);
        assert!(worker.retained().bytes() <= charge.total_bytes().unwrap());
    }

    #[test]
    fn preflight_token_mismatch_fails_closed() {
        let world = world(false);
        let lease = nav_planner::producer::lease(&world).unwrap();
        let state = Arc::new(WorldState::default());
        let preflight = SearchCursor::preflight(
            SearchRequestShape::Single {
                options: FindOptions::default(),
                avoid_capacity: 0,
                max_settles: 1,
            },
            &lease,
            &state,
        )
        .expect("small single request has a representable shape");
        let request = SearchRequest::Many {
            from: tile(0, 0),
            targets: vec![tile(8, 8)].into_boxed_slice(),
            options: FindOptions::default(),
            avoid: Box::default(),
            max_settles: 1,
            reconstruct_best: false,
        };
        assert!(matches!(
            SearchCursor::new_preflighted(request, lease, state, preflight),
            Err(nav_planner::router::SearchCursorError::PreflightMismatch)
        ));
    }

    #[test]
    fn cancellation_releases_preflight_tokens_and_partial_targets() {
        let world = world(false);
        let request = request_for_banks(&world, vec![bank("bank", 8, 8)], 1, 1, true);
        let (input, preflights) = request
            .work_input(1, false, "test")
            .expect("walking request reserves its single-search fallback");
        let job = BankPickJob {
            generation: 1,
            request,
            deadline: None,
        };
        let mut worker = super::super::CooperativeBankPickJob::new(job, input, preflights);
        worker
            .begin_search_materialization(super::super::BankPickSearchKind::Many)
            .unwrap();
        worker
            .materialize_target_or_row(super::super::BankPickSearchKind::Many)
            .unwrap();
        assert!(worker.target_buffer.is_some());
        assert!(worker.search_preflights.fallback.is_some());

        let outcome = worker.checkpoint(Checkpoint::Cancel(Cancellation::ScopeInvalidated));
        assert!(matches!(outcome, Some(StepOutcome::Yielded)));
        assert!(worker.target_buffer.is_none());
        assert!(worker.search_request.is_none());
        assert!(worker.search_preflights.primary.is_none());
        assert!(worker.search_preflights.fallback.is_none());
        assert!(worker.lease.is_none());
    }

    #[test]
    fn timeout_fallback_reuses_admission_charge_and_revision() {
        let world = world(false);
        let navs = navs(vec![bank("bank", 8, 8)]);
        let facts = navs
            .lock()
            .unwrap()
            .get("test")
            .and_then(|bot| bot.bank_pick.facts.clone())
            .unwrap();
        let state = WorldState::default();
        let from = tile(0, 0);
        let BankCandidates {
            order,
            target_count,
        } = super::super::bank_candidates(
            &world,
            &facts,
            from,
            &state,
            BankPreferences::default(),
            None,
            None,
        );
        let request = super::super::make_bank_pick_request(
            1,
            nav_planner::producer::lease(&world).unwrap(),
            facts,
            from,
            FindOptions::default(),
            Arc::new(state),
            order,
            target_count,
            Some(7),
            None,
            false,
        );
        let (input, preflights) = request
            .work_input(7, false, "test")
            .expect("bounded bank pick has an admission charge");
        let revision = input.revision;
        let charge = input.charge;
        let phase_total = |preflight: &SearchPreflight| {
            let reservation = preflight.reservation();
            input.base_input_bytes
                + preflight.input_bytes()
                + reservation.future_layout_bytes
                + reservation.peak_bytes
        };
        let primary_total = phase_total(&preflights.primary.as_ref().unwrap().token);
        let fallback_total = phase_total(preflights.fallback.as_ref().unwrap());
        assert_eq!(charge.result_bytes(), 0);
        assert_eq!(
            charge.total_bytes(),
            Some(primary_total.max(fallback_total))
        );
        assert!(charge.total_bytes().unwrap() <= BANK_PICK_JOB_BYTES);

        let job = BankPickJob {
            generation: 7,
            request,
            deadline: Some(Instant::now() - Duration::from_millis(1)),
        };
        let mut worker = super::super::CooperativeBankPickJob::new(job, input, preflights);
        worker
            .begin_search_materialization(super::super::BankPickSearchKind::Many)
            .unwrap();
        worker
            .materialize_target_or_row(super::super::BankPickSearchKind::Many)
            .unwrap();
        assert_eq!(worker.target_buffer.as_ref().unwrap().len(), 1);

        assert!(worker.timeout_fallback_due(Instant::now()));
        worker.start_timeout_fallback();

        assert!(worker.fallback_started);
        assert!(!worker.timeout_fallback_due(Instant::now()));
        assert_eq!(worker.input.revision, revision);
        assert_eq!(worker.input.charge, charge);
        assert!(matches!(
            &worker.search_request,
            Some(nav_planner::router::SearchRequest::Single { .. })
        ));
        assert!(worker.cursor.is_none());
        assert!(worker.target_buffer.is_none());
        assert!(worker.search_preflights.primary.is_none());
        assert!(worker.search_preflights.fallback.is_some());
        assert!(worker.pending_many_results.is_none());
        let fallback_preflight = worker.current_preflight().unwrap();
        assert!(worker.current_preflight().is_none());
        let fallback_request = worker.search_request.take().unwrap();
        worker.cursor = Some(
            SearchCursor::new_preflighted(
                fallback_request,
                worker.job.request.lease.clone(),
                Arc::clone(&worker.job.request.state),
                fallback_preflight,
            )
            .unwrap(),
        );
        let outcome = worker.checkpoint(Checkpoint::Cancel(Cancellation::ScopeInvalidated));
        assert!(matches!(outcome, Some(StepOutcome::Yielded)));
        assert!(worker.cursor.is_none());
        assert!(worker.search_preflights.fallback.is_none());
    }

    #[test]
    fn full_refused_nonwalking_pick_publishes_air_fallback_at_deadline() {
        let service = service();
        let world = world(false);
        let generation = 9;
        let mut admitted = Vec::new();
        let mut refused = None;
        for request_id in 1..=65 {
            let pending = navs(vec![bank("bank", 8, 8)]);
            stage_pick(
                &pending,
                Arc::clone(&world),
                request_id,
                generation,
                scope(),
                None,
            );
            assert!(super::super::submit_pending_bank_pick_with_service(
                &pending,
                "test",
                scope(),
                true,
                &service,
            ));
            if pending.lock().unwrap()["test"]
                .bank_pick
                .current
                .as_ref()
                .unwrap()
                .ticket
                .is_none()
            {
                refused = Some(pending);
                break;
            }
            admitted.push(pending);
        }
        let pending = refused.expect("the real WorkService job limit refuses demand with Full");
        let (request_id, deadline) = {
            let all = pending.lock().unwrap();
            let active = all["test"].bank_pick.current.as_ref().unwrap();
            assert_eq!(
                active.last_submission_refusal,
                Some(SubmissionRefusal::Full)
            );
            assert!(active.pending_job.is_some());
            (active.job.request.request_id, active.deadline.unwrap())
        };
        let capacity = service.lock().publications().capacity().sequence();
        let posted =
            super::super::poll_bank_pick_with_service(&pending, "test", deadline, &service);
        let retired = pending.lock().unwrap()["test"].bank_pick.current.is_none();
        assert_eq!(
            service.lock().publications().capacity().sequence(),
            capacity
        );
        drop(admitted);
        drop(pending);
        wait_for_returned_capacity(&service, 0);
        assert_eq!(WorkService::shutdown(&service), Ok(()));
        assert_eq!(posted.request_id, request_id);
        assert_eq!(posted.generation, generation);
        assert_eq!(posted.bank_index, 0);
        assert_eq!(posted.kind, PickKind::AirFallback as u8);
        assert!(retired, "deadline discards the unadmitted retained job");
    }

    #[test]
    fn stopping_refusal_posts_no_candidate_without_retry() {
        let service = service();
        assert_eq!(WorkService::shutdown(&service), Ok(()));
        let navs = navs(vec![bank("bank", 8, 8)]);
        stage_pick(&navs, world(false), 7, 9, scope(), None);
        assert!(!super::super::submit_pending_bank_pick_with_service(
            &navs,
            "test",
            scope(),
            true,
            &service,
        ));
        {
            let all = navs.lock().unwrap();
            let pick = &all["test"].bank_pick;
            assert!(pick.current.is_none(), "permanent refusal retires demand");
            assert!(matches!(
                pick.pending_inline
                    .as_ref()
                    .map(|pending| pending.result.kind),
                Some(PickKind::NoCandidate)
            ));
        }
        let capacity = service.lock().publications().capacity().sequence();
        let posted =
            super::super::poll_bank_pick_with_service(&navs, "test", Instant::now(), &service);
        assert_eq!(posted.request_id, 7);
        assert_eq!(posted.generation, 9);
        assert_eq!(posted.bank_index, -1);
        assert_eq!(posted.kind, PickKind::NoCandidate as u8);
        assert!(!super::super::submit_pending_bank_pick_with_service(
            &navs,
            "test",
            scope(),
            true,
            &service,
        ));
        assert_eq!(
            service.lock().publications().capacity().sequence(),
            capacity
        );
        assert_eq!(service.lock().capacity(), api::work::WorkCapacity::EMPTY);
    }

    #[test]
    fn overcharge_publishes_a_failure_for_selection_and_walking() {
        for walking in [false, true] {
            let navs = navs(vec![bank("bank", 8, 8)]);
            let mut state = WorldState::default();
            // Reserved captured storage counts even when its map is empty.
            state
                .varps
                .reserve(BANK_PICK_JOB_BYTES / std::mem::size_of::<(i32, i32)>());
            let state = Arc::new(state);
            assert!(!super::super::queue_bank(
                &navs,
                "test",
                scope(),
                &Some(world(false)),
                Some(&state),
                &GameSnapshot::new(),
                tile(0, 0),
                FindOptions::default(),
                7,
                BankPreferences::default(),
                None,
                walking,
                None,
                None,
                None,
            ));
            let all = navs.lock().unwrap();
            let bot = &all["test"];
            assert!(bot.bank_pick.current.is_none());
            assert!(bot.bank_pick.pending_inline.is_none());
            assert_eq!(
                bot.bank_pick.owner_result.as_ref().unwrap().value().kind,
                PickKind::NoCandidate
            );
            if walking {
                assert!(bot.walk_outcome_failed);
                assert_eq!(bot.walk_outcome_generation, bot.route_generation);
                assert_eq!(bot.walk_outcome_request_id, 0);
                assert_eq!((bot.walk_outcome_x, bot.walk_outcome_z), (8, 8));
                assert!(bot.requested_route.is_none());
            } else {
                assert_eq!(bot.bank_pick.posted.request_id, 7);
                assert_eq!(bot.bank_pick.posted.kind, PickKind::NoCandidate as u8);
            }
        }
    }

    #[test]
    fn burst_input_equality_uses_captured_query_contents() {
        let world = world(false);
        let first = navs(vec![bank("bank", 8, 8)]);
        let same = navs(vec![bank("bank", 8, 8)]);
        let different = navs(vec![bank("other", 12, 12)]);
        stage_pick(&first, Arc::clone(&world), 1, 1, scope(), None);
        stage_pick(&same, Arc::clone(&world), 2, 2, scope(), None);
        stage_pick(&different, world, 3, 3, scope(), None);
        let first = first.lock().unwrap();
        assert!(first["test"]
            .bank_pick
            .query_inputs_match_for_test(&same.lock().unwrap()["test"].bank_pick,));
        assert!(!first["test"]
            .bank_pick
            .query_inputs_match_for_test(&different.lock().unwrap()["test"].bank_pick,));
    }

    #[test]
    fn full_demand_waits_for_capacity_change_then_retries_the_same_request() {
        let service = service();
        let scope = scope();
        let world = world(false);
        let first = navs(vec![bank("bank", 8, 8)]);
        let second = navs(vec![bank("bank", 8, 8)]);
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        let mut release_gate = BankPickGateRelease(Some(release_tx));
        stage_pick(
            &first,
            Arc::clone(&world),
            1,
            1,
            scope,
            Some(BankPickStepGate {
                entered: entered_tx,
                release: release_rx,
            }),
        );
        stage_pick(&second, Arc::clone(&world), 1, 1, scope, None);
        let submit = |navs: &_, force| {
            super::super::submit_pending_bank_pick_with_service(
                navs, "test", scope, force, &service,
            )
        };
        assert!(submit(&first, true));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the real first bank-pick cursor reaches its bounded gate");
        assert!(submit(&second, true));
        assert_eq!(service.lock().capacity().jobs(), 2);

        let mut accepted = vec![Arc::clone(&second)];
        let mut full_demand = None;
        // The WorkService admits at most 64 retained jobs; these bounded
        // actual requests reach Full earlier if their preflight charges fill
        // the byte ledger first.
        for request_id in 3..=65 {
            let pending = navs(vec![bank("bank", 8, 8)]);
            stage_pick(&pending, Arc::clone(&world), request_id, 1, scope, None);
            let charge = {
                let all = pending.lock().unwrap();
                all["test"]
                    .bank_pick
                    .current
                    .as_ref()
                    .unwrap()
                    .pending_job
                    .as_ref()
                    .unwrap()
                    .inner
                    .input
                    .charge
                    .total_bytes()
                    .unwrap()
            };
            assert!(charge > 0, "every bank request has a real preflight charge");
            assert!(charge <= super::super::BANK_PICK_JOB_BYTES);
            let before = service.lock().capacity();
            let submission_ok = submit(&pending, true);
            let after = service.lock().capacity();
            let (ticket_present, pending_job_present, retained_request) = {
                let all = pending.lock().unwrap();
                let active = all["test"].bank_pick.current.as_ref().unwrap();
                (
                    active.ticket.is_some(),
                    active.pending_job.is_some(),
                    active
                        .ticket
                        .is_none()
                        .then(|| Arc::clone(&active.job.request)),
                )
            };

            if ticket_present {
                assert!(submission_ok, "a valid bank request was accepted");
                assert!(!pending_job_present);
                assert_eq!(after.jobs(), before.jobs() + 1);
                assert!(
                    after.bytes().saturating_sub(before.bytes()) >= charge,
                    "the accepted capacity increase includes the actual preflight charge"
                );
                accepted.push(pending);
            } else {
                assert!(
                    submission_ok,
                    "an unticketed retained request is specifically a Full refusal"
                );
                assert!(pending_job_present);
                assert_eq!(after, before, "a refused request does not change capacity");
                full_demand = Some((pending, retained_request.unwrap(), submission_ok));
                break;
            }
        }
        let (third, retained_request, full_retained) =
            full_demand.expect("bounded real bank requests must reach the WorkService Full limit");
        let observed = service.lock().publications().capacity().sequence();
        {
            let all = third.lock().unwrap();
            let active = all["test"].bank_pick.current.as_ref().unwrap();
            assert!(active.ticket.is_none());
            assert!(active.pending_job.is_some());
            assert_eq!(active.capacity_sequence, Some(observed));
            assert!(Arc::ptr_eq(&active.job.request, &retained_request));
            assert!(matches!(
                all["test"].bank_pick.work_observation_for_test(),
                Some(super::super::BankPickWorkObservation::Full {
                    capacity_sequence,
                    ..
                }) if capacity_sequence == observed
            ));
        }
        let retried_without_change = submit(&third, false);
        assert_eq!(
            service.lock().publications().capacity().sequence(),
            observed
        );
        release_gate.release();

        let first_ticket = first.lock().unwrap()["test"]
            .bank_pick
            .current
            .as_ref()
            .unwrap()
            .ticket
            .unwrap()
            .ticket();
        WorkService::wait_terminal(&service, &first_ticket).unwrap();
        let posted =
            super::super::poll_bank_pick_with_service(&first, "test", Instant::now(), &service);
        assert_eq!(posted.kind, PickKind::Reachable as u8);
        wait_for_returned_capacity(&service, accepted.len());
        assert_eq!(service.lock().capacity().jobs(), accepted.len());
        assert_ne!(
            service.lock().publications().capacity().sequence(),
            observed
        );

        let retried_after_change = submit(&third, false);
        let same_request = {
            let all = third.lock().unwrap();
            let active = all["test"].bank_pick.current.as_ref().unwrap();
            active.ticket.is_some() && Arc::ptr_eq(&active.job.request, &retained_request)
        };
        for pending in accepted.iter().chain(std::iter::once(&third)) {
            let ticket = pending.lock().unwrap()["test"]
                .bank_pick
                .current
                .as_ref()
                .unwrap()
                .ticket
                .unwrap()
                .ticket();
            WorkService::wait_terminal(&service, &ticket).unwrap();
            let posted = super::super::poll_bank_pick_with_service(
                pending,
                "test",
                Instant::now(),
                &service,
            );
            assert_eq!(posted.kind, PickKind::Reachable as u8);
        }
        wait_for_returned_capacity(&service, 0);
        assert_eq!(service.lock().capacity(), api::work::WorkCapacity::EMPTY);
        assert!(full_retained, "Full retains the actual third owner demand");
        assert!(!retried_without_change, "unchanged capacity must not retry");
        assert!(retried_after_change, "released capacity must retry");
        assert!(same_request, "a retry keeps the original captured request");
    }

    #[derive(Clone, Copy)]
    enum PickInvalidation {
        Reset,
        RouteReplacement,
        OwnerDrop,
    }

    fn invalidation_does_not_wait_for_work_service(invalidation: PickInvalidation) {
        let service = service();
        let scope = scope();
        let navs = navs(vec![bank("bank", 8, 8)]);
        let world = world(false);
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        let mut release_gate = BankPickGateRelease(Some(release_tx));
        stage_pick(
            &navs,
            Arc::clone(&world),
            1,
            1,
            scope,
            Some(BankPickStepGate {
                entered: entered_tx,
                release: release_rx,
            }),
        );
        assert!(super::super::submit_pending_bank_pick_with_service(
            &navs, "test", scope, true, &service,
        ));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("real cooperative bank-pick job reaches the bounded gate");
        let one_job = {
            let all = navs.lock().unwrap();
            let active = all["test"].bank_pick.current.as_ref().unwrap();
            assert!(active.ticket.is_some());
            service.lock().capacity()
        };
        assert_eq!(one_job.jobs(), 1);

        match invalidation {
            PickInvalidation::Reset => {
                super::super::super::reset_script_nav(&navs, "test", None);
                super::super::drain_bank_pick_cancellation(&navs, "test");
                super::super::drain_bank_pick_retired_owner(&navs, "test");
            }
            PickInvalidation::RouteReplacement => {
                let (replaced_tx, replaced_rx) = mpsc::sync_channel(1);
                let navs_for_replace = Arc::clone(&navs);
                let service_guard = service.lock();
                let replacer = std::thread::spawn(move || {
                    {
                        let mut all = navs_for_replace.lock().unwrap();
                        let bot = all.get_mut("test").unwrap();
                        bot.bank_pick.reset_for_route_replacement();
                        bot.route_generation = bot.route_generation.checked_add(1).unwrap();
                    }
                    super::super::drain_bank_pick_cancellation(&navs_for_replace, "test");
                    super::super::drain_bank_pick_retired_owner(&navs_for_replace, "test");
                    replaced_tx.send(()).unwrap();
                });
                let replaced = replaced_rx.recv_timeout(Duration::from_secs(2));
                drop(service_guard);
                replacer.join().unwrap();
                replaced.expect("route replacement invalidates without WorkService");
            }
            PickInvalidation::OwnerDrop => {
                let (dropped_tx, dropped_rx) = mpsc::sync_channel(1);
                let navs_for_drop = Arc::clone(&navs);
                let service_guard = service.lock();
                let dropper = std::thread::spawn(move || {
                    let removed = navs_for_drop.lock().unwrap().remove("test");
                    drop(removed);
                    dropped_tx.send(()).unwrap();
                });
                dropped_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("dropping NavBot never waits on the WorkService mutex");
                drop(service_guard);
                dropper.join().unwrap();
                let fresh = super::navs(vec![bank("bank", 8, 8)]);
                let bot = fresh.lock().unwrap().remove("test").unwrap();
                navs.lock().unwrap().insert("test".to_owned(), bot);
            }
        }

        let still_charged = service.lock().capacity();
        assert_eq!(
            still_charged.jobs(),
            1,
            "old charge survives owner invalidation"
        );
        assert_eq!(still_charged.bytes(), one_job.bytes());

        let next_generation = match invalidation {
            PickInvalidation::OwnerDrop => 1,
            PickInvalidation::Reset | PickInvalidation::RouteReplacement => 3,
        };
        stage_pick(&navs, Arc::clone(&world), 2, next_generation, scope, None);
        assert!(super::super::submit_pending_bank_pick_with_service(
            &navs, "test", scope, true, &service,
        ));
        let (new_ticket, two_jobs) = {
            let all = navs.lock().unwrap();
            let active = all["test"].bank_pick.current.as_ref().unwrap();
            (active.ticket.unwrap().ticket(), service.lock().capacity())
        };
        assert_eq!(
            two_jobs.jobs(),
            2,
            "replacement fits beside the old live job"
        );
        assert_eq!(two_jobs.bytes(), one_job.bytes() * 2);
        let observed = service.lock().publications().capacity().sequence();
        release_gate.release();
        WorkService::wait_for_capacity_change(&service, observed);
        let after_old_return = service.lock().capacity();
        assert_eq!(after_old_return.jobs(), 1);
        assert_eq!(after_old_return.bytes(), one_job.bytes());

        WorkService::wait_terminal(&service, &new_ticket).expect("replacement bank-pick completes");
        let posted =
            super::super::poll_bank_pick_with_service(&navs, "test", Instant::now(), &service);
        assert_eq!(posted.request_id, 2);
        assert_eq!(posted.kind, PickKind::Reachable as u8);
        wait_for_returned_capacity(&service, 0);
        assert_eq!(service.lock().capacity().jobs(), 0);
        let current = navs.lock().unwrap();
        assert!(current["test"].bank_pick.current.is_none());
    }

    #[test]
    fn route_replacement_releases_completed_terminal_charge_before_generation_change() {
        let service = service();
        let scope = scope();
        let navs = navs(vec![bank("bank", 8, 8)]);
        let world = world(false);
        stage_pick(&navs, Arc::clone(&world), 1, 1, scope, None);
        assert!(super::super::submit_pending_bank_pick_with_service(
            &navs, "test", scope, true, &service,
        ));
        let old_ticket = navs.lock().unwrap()["test"]
            .bank_pick
            .current
            .as_ref()
            .unwrap()
            .ticket
            .unwrap()
            .ticket();
        WorkService::wait_terminal(&service, &old_ticket)
            .expect("old cooperative bank-pick job completes");
        assert_eq!(service.lock().capacity().jobs(), 1);
        let (old_result_before, noops_before) = {
            let service = service.lock();
            let result = match service.borrow_terminal(&old_ticket).unwrap() {
                Some(Settlement::Completed(result)) => result,
                _ => panic!("old cooperative bank-pick job completed"),
            };
            (
                (result.index, result.access_tile, result.kind),
                service.cancellation_handle_noops(),
            )
        };

        let (replaced_tx, replaced_rx) = mpsc::sync_channel(1);
        let navs_for_replace = Arc::clone(&navs);
        let service_guard = service.lock();
        let replacer = std::thread::spawn(move || {
            {
                let mut all = navs_for_replace.lock().unwrap();
                let bot = all.get_mut("test").unwrap();
                bot.bank_pick.reset_for_route_replacement();
                bot.route_generation = bot.route_generation.checked_add(1).unwrap();
            }
            super::super::drain_bank_pick_cancellation(&navs_for_replace, "test");
            super::super::drain_bank_pick_retired_owner(&navs_for_replace, "test");
            replaced_tx.send(()).unwrap();
        });
        let replaced = replaced_rx.recv_timeout(Duration::from_secs(2));
        drop(service_guard);
        replacer.join().unwrap();
        replaced.expect("route replacement abandons without WorkService");
        wait_for_returned_capacity(&service, 0);
        {
            let service = service.lock();
            assert_eq!(service.capacity(), api::work::WorkCapacity::EMPTY);
            assert_eq!(service.cancellation_handle_noops(), noops_before + 1);
            match service
                .borrow_terminal(&old_ticket)
                .expect("abandoning an unconsumed terminal preserves its identity")
            {
                Some(Settlement::Completed(result)) => assert_eq!(
                    (result.index, result.access_tile, result.kind),
                    old_result_before,
                    "route replacement does not rewrite the completed terminal"
                ),
                _ => panic!("route replacement must not rewrite the completed terminal"),
            }
        }

        stage_pick(&navs, Arc::clone(&world), 2, 3, scope, None);
        assert!(super::super::submit_pending_bank_pick_with_service(
            &navs, "test", scope, true, &service,
        ));
        let new_ticket = navs.lock().unwrap()["test"]
            .bank_pick
            .current
            .as_ref()
            .unwrap()
            .ticket
            .unwrap()
            .ticket();
        assert!(matches!(
            service.lock().borrow_terminal(&old_ticket),
            Err(api::work::LedgerError::StaleIdentity)
        ));
        WorkService::wait_terminal(&service, &new_ticket)
            .expect("replacement bank-pick job completes");
        let posted =
            super::super::poll_bank_pick_with_service(&navs, "test", Instant::now(), &service);
        assert_eq!(posted.request_id, 2);
        assert_eq!(posted.kind, PickKind::Reachable as u8);
        wait_for_returned_capacity(&service, 0);
        assert_eq!(service.lock().capacity().jobs(), 0);
    }

    #[test]
    fn reset_route_replacement_and_owner_drop_keep_old_charge_until_worker_return() {
        invalidation_does_not_wait_for_work_service(PickInvalidation::Reset);
        invalidation_does_not_wait_for_work_service(PickInvalidation::RouteReplacement);
        invalidation_does_not_wait_for_work_service(PickInvalidation::OwnerDrop);
    }
    fn shop_facts_with_access(
        rows: impl IntoIterator<Item = (WorldTile, Vec<WorldTile>)>,
    ) -> Arc<api::service_pick::ShopKeeperFacts> {
        let data = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
        let keeper = api::shop_facts::keepers(&data)
            .expect("generated shop facts")
            .next()
            .expect("selected revision retains a pinned shop keeper");
        let rows = rows
            .into_iter()
            .enumerate()
            .map(|(index, (tile, access))| {
                api::service_pick::ResolvedShopKeeper::new(
                    u16::try_from(index).unwrap(),
                    keeper,
                    tile,
                    access,
                )
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Arc::new(api::service_pick::ShopKeeperFacts::from_rows(rows))
    }

    fn shop_request(
        facts: Arc<api::service_pick::ShopKeeperFacts>,
        eligible: Vec<u16>,
        from: WorldTile,
    ) -> script::native_bank::ServicePickRequest {
        script::native_bank::ServicePickRequest {
            kind: api::service_pick::ServiceKind::ShopKeeper,
            from,
            options: script::native::WalkOptions::default(),
            facts: script::native_bank::ServiceFacts::ShopKeeper(facts),
            eligible: Arc::from(eligible),
            prefer_order: true,
        }
    }

    fn native_service_input(
        request: script::native_bank::ServicePickRequest,
    ) -> (script::SlotScript, super::super::NativeServicePickInput) {
        use script::native::{ActionHandle, NativeTick, Script, ScriptFailure, ScriptFlow};
        use script::native_bank::{SelectService, ServicePickRequest};

        struct Selecting {
            request: Option<ServicePickRequest>,
            handle: Option<ActionHandle<SelectService>>,
        }
        impl Script for Selecting {
            fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
                if let Some(request) = self.request.take() {
                    self.handle = Some(
                        tick.actions
                            .begin::<SelectService>(request, &mut tick.cx)
                            .unwrap(),
                    );
                }
                assert!(tick
                    .actions
                    .poll(self.handle.as_ref().unwrap(), &mut tick.cx)
                    .is_pending());
                Ok(ScriptFlow::Continue)
            }
        }

        let mut slot = script::SlotScript::new();
        slot.start_test_script(
            Box::new(Selecting {
                request: Some(request),
                handle: None,
            }),
            None,
        )
        .unwrap();
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        slot.on_game_tick(&mut script::ScriptCtx {
            driver: &mut HeldDriver,
            tick: 1,
            here: Some((1, 1, 0)),
            walk: None,
            walk_with: None,
            inv: None,
            snapshot: Some(&snapshot),
            obj_names: None,
            compiled: script::CompiledTick::default(),
        });
        let action = slot
            .take_native_action()
            .expect("live native SelectService action");
        let authority = action.authority();
        let script::native::HostEffect::ServicePick(request) = action.effect else {
            panic!("SelectService must emit the typed service pick");
        };
        let evidence = EvidenceStamp {
            run: authority.run(),
            tick: 1,
            sequence: 1,
        };
        (
            slot,
            super::super::NativeServicePickInput {
                request,
                authority,
                evidence,
                session_permissions: None,
            },
        )
    }

    fn service_world_with_graph(
        width: usize,
        height: usize,
        blocked_tiles: &[(usize, usize)],
        graph: TransportGraph,
    ) -> Arc<NavWorld> {
        let mut flags = vec![0; 4 * width * height];
        for &(x, z) in blocked_tiles {
            flags[z * width + x] =
                CollisionFlag::SQ_BLOCKED as u32 | CollisionFlag::WALK_BLOCK_FLAGS as u32;
        }
        let (walk, blocked) = pack_walk(&flags);
        Arc::new(NavWorld::from_parts(
            WorldCollision {
                origin: tile(0, 0),
                width,
                height,
                walk,
                blocked,
                flags: None,
            },
            graph,
            vec![],
        ))
    }

    fn service_worker(
        world: &Arc<NavWorld>,
        input: super::super::NativeServicePickInput,
        state: WorldState,
        generation: u64,
        exclusions: Option<Arc<super::super::super::script_nav::ScriptRouteExclusions>>,
    ) -> (Arc<BankPickRequest>, super::super::CooperativeBankPickJob) {
        service_worker_with_options(
            world,
            input,
            state,
            generation,
            exclusions,
            FindOptions::default(),
        )
    }

    fn service_worker_with_options(
        world: &Arc<NavWorld>,
        input: super::super::NativeServicePickInput,
        state: WorldState,
        generation: u64,
        exclusions: Option<Arc<super::super::super::script_nav::ScriptRouteExclusions>>,
        options: FindOptions,
    ) -> (Arc<BankPickRequest>, super::super::CooperativeBankPickJob) {
        let (candidates, service_rows) =
            super::super::service_candidates(world, &input.request).expect("eligible service rows");
        let state = super::super::super::script_nav::patch_route_coin_reserve(
            Arc::new(state),
            input.authority.route_coin_reserve(),
        )
        .expect("reserve the same route coins as host admission");
        let request = super::super::make_service_pick_request(
            input.authority.request_id().get(),
            nav_planner::producer::lease(world).unwrap(),
            None,
            input.request.from,
            options,
            state,
            candidates.order,
            candidates.target_count,
            service_rows,
            super::super::service_pick_context(input),
            exclusions,
        );
        let (work_input, preflights) = request
            .work_input(generation, false, "test")
            .expect("service route and bounded diagnosis preflight");
        let job = BankPickJob {
            generation,
            request: Arc::clone(&request),
            deadline: None,
        };
        (
            request,
            super::super::CooperativeBankPickJob::new(job, work_input, preflights),
        )
    }

    fn finish_service_worker(mut worker: super::super::CooperativeBankPickJob) -> PickResult {
        use api::identity::Deadline;
        use api::work::{MonotonicClock, SharedCancellation, SliceBudget, SystemClock};
        use std::num::NonZeroU32;

        let clock = SystemClock;
        let cancellation = SharedCancellation::new();
        for _ in 0..100_000 {
            let budget = SliceBudget::new(
                NonZeroU32::new(1024).unwrap(),
                Deadline::after(clock.now(), Duration::from_millis(10)),
            );
            let mut context = StepContext::new(&clock, budget, &cancellation);
            match worker.step(&mut context) {
                StepOutcome::Yielded => {}
                StepOutcome::Completed(result) => return result,
                StepOutcome::Failed(never) => match never {},
            }
        }
        panic!("cooperative service pick exceeded its bounded slice count");
    }

    fn gated_service_world(
        from: WorldTile,
        to: WorldTile,
    ) -> (Arc<NavWorld>, api::selected::QuestGate) {
        use api::selected::{FactKey, InclusiveRange, QuestGate, StageWindow};
        use nav_planner::quest_gates::QuestGates;
        use nav_planner::transport::{TransportEdge, TransportKind};

        let gate = QuestGate::Window(StageWindow {
            quest: FactKey::new("service-test-quest"),
            signal: FactKey::new("service-test-stage"),
            values: InclusiveRange {
                min: Some(2),
                max: Some(4),
            },
        });
        let gates = QuestGates::new([gate.clone()]).unwrap();
        let mut graph = TransportGraph::default();
        graph.at.entry(from).or_default().push(0);
        graph.edges.push(TransportEdge {
            kind: TransportKind::Door,
            at: from,
            to,
            takeoff: None,
            worn_all_req: Vec::new(),
            player_delta: None,
            loc_id: 1,
            option: 1,
            ticks: 1,
            dir: None,
            open_loc_id: None,
            skill_req: Vec::new(),
            item_req: Vec::new(),
            consumed_req: Vec::new(),
            item_returns: Vec::new(),
            quest_req: Vec::new(),
            varp_req: Vec::new(),
            worn_req: Vec::new(),
            forbidden_held: Vec::new(),
            forbidden_worn: Vec::new(),
            members_req: false,
            wildy_cap: None,
            quest_gates: Some(gates),
        });
        let blocked = (0..16).map(|z| (6, z)).collect::<Vec<_>>();
        (service_world_with_graph(16, 16, &blocked, graph), gate)
    }

    #[test]
    fn shop_keeper_service_pick_searches_all_rows_and_allocates_only_order_and_targets() {
        if !api::test_support::game_data_available() {
            return;
        }
        let from = tile(1, 1);
        let mut rows = Vec::with_capacity(71);
        let mut eligible = Vec::with_capacity(71);
        for index in 0..70 {
            let access = tile(8 + (index % 8), 5 + (index / 8));
            rows.push((tile(access.x, access.z + 1), vec![access]));
            eligible.push(u16::try_from(index).unwrap());
        }
        let chosen = tile(4, 1);
        rows.push((tile(4, 2), vec![chosen]));
        eligible.push(70);
        let facts = shop_facts_with_access(rows);
        let request = shop_request(Arc::clone(&facts), eligible.clone(), from);
        let (mut slot, input) = native_service_input(request);
        let world = world(false);

        let mut candidates = None;
        let order_allocation = allocation_counter::measure(|| {
            candidates = Some(
                super::super::service_candidates(&world, &input.request)
                    .expect("complete eligible ShopKeeper domain"),
            );
        });
        assert_eq!(order_allocation.count_total, 1, "one ordered candidate Vec");
        let (candidates, service_rows) = candidates.unwrap();
        assert_eq!(candidates.order.len(), 71);
        assert_eq!(
            candidates
                .order
                .iter()
                .map(|candidate| candidate.index)
                .collect::<Vec<_>>(),
            (0..71).collect::<Vec<_>>(),
            "candidate order is the owner's complete index order"
        );
        assert_eq!(candidates.target_count, 71);
        let expected_targets = facts
            .rows()
            .iter()
            .map(|row| row.access()[0])
            .collect::<Vec<_>>();
        let request = super::super::make_service_pick_request(
            input.authority.request_id().get(),
            nav_planner::producer::lease(&world).unwrap(),
            None,
            from,
            FindOptions::default(),
            Arc::new(WorldState::empty()),
            candidates.order,
            candidates.target_count,
            service_rows,
            super::super::service_pick_context(input),
            None,
        );
        let script::native_bank::ServiceFacts::ShopKeeper(retained) =
            &request.service.as_ref().unwrap().request.facts
        else {
            panic!("ShopKeeper request keeps its shared facts");
        };
        assert!(
            Arc::ptr_eq(&facts, retained),
            "the request borrows shared facts"
        );

        let job = BankPickJob {
            generation: 1,
            request: Arc::clone(&request),
            deadline: None,
        };
        let (work_input, preflights) = request
            .work_input(1, false, "test")
            .expect("bounded service search preflight");
        let mut worker = super::super::CooperativeBankPickJob::new(job, work_input, preflights);
        let target_allocation = allocation_counter::measure(|| {
            worker
                .begin_search_materialization(super::super::BankPickSearchKind::First)
                .unwrap();
        });
        assert_eq!(target_allocation.count_total, 1, "one exact target buffer");
        assert_eq!(worker.target_buffer.as_ref().unwrap().capacity(), 71);
        let materialize = allocation_counter::measure(|| {
            while worker.build_order < worker.job.request.order.len() {
                worker
                    .materialize_target_or_row(super::super::BankPickSearchKind::First)
                    .unwrap();
            }
            worker
                .finish_target_materialization(super::super::BankPickSearchKind::First)
                .unwrap();
        });
        assert_eq!(
            materialize.count_total, 0,
            "retained access rows are borrowed while filling the one target buffer"
        );
        assert_eq!(
            order_allocation.count_total + target_allocation.count_total,
            2
        );
        match worker.search_request.as_ref().unwrap() {
            SearchRequest::First { targets, .. } => {
                assert_eq!(targets.as_ref(), expected_targets.as_slice());
                assert_eq!(targets.len(), 71);
            }
            _ => panic!("service candidates use one complete First target set"),
        }
        worker.stage = super::super::BankPickStage::StartSearch;
        let result = finish_service_worker(worker);
        assert_eq!(
            result.service_outcome,
            Some(script::native_bank::ServicePickOutcome::Routed {
                index: 70,
                access_tile: chosen,
                // Three run steps are 1.5 ticks. The old whole-tick cost rounded
                // this to 2; the route is the same.
                cost: api::service_pick::RouteCost::from_half_ticks(3),
                coins_spent: 0,
                unjudged: 0,
            }),
            "the cheapest route wins even when it is after the former 64-row page"
        );
        slot.stop();
    }

    #[test]
    fn service_pick_excludes_quest_gated_keeper_and_chooses_nearer_reachable_keeper() {
        if !api::test_support::game_data_available() {
            return;
        }
        let from = tile(2, 2);
        let gated_access = tile(8, 2);
        let near_access = tile(2, 6);
        let far_access = tile(2, 12);
        let (world, _) = gated_service_world(from, gated_access);
        let facts = shop_facts_with_access([
            (tile(8, 3), vec![gated_access]),
            (tile(2, 13), vec![far_access]),
            (tile(2, 7), vec![near_access]),
        ]);
        let (mut slot, input) = native_service_input(shop_request(facts, vec![0, 1, 2], from));
        let (request, worker) = service_worker(&world, input, WorldState::empty(), 1, None);
        assert_eq!(
            request.order.len(),
            3,
            "all item-eligible keepers enter one complete gated search"
        );
        let result = finish_service_worker(worker);
        assert_eq!(
            result.service_outcome,
            Some(script::native_bank::ServicePickOutcome::Routed {
                index: 2,
                access_tile: near_access,
                cost: api::service_pick::RouteCost::from_ticks(2),
                coins_spent: 0,
                unjudged: 0,
            }),
            "the closed one-tick quest gate cannot beat the nearer reachable keeper"
        );
        slot.stop();
    }

    #[test]
    fn service_pick_cost_keeps_half_ticks() {
        if !api::test_support::game_data_available() {
            return;
        }
        use api::service_pick::RouteCost;
        let from = tile(2, 2);
        // One run step is half a tick. The old whole-tick cost rounded 0.5 and
        // 1.0 ticks to the same value, which made a shop and a spawn tie.
        for (steps, half_ticks) in [(1, 1), (2, 2), (3, 3), (4, 4)] {
            let access = tile(2, 2 + steps);
            let facts = shop_facts_with_access([(tile(2, 3 + steps), vec![access])]);
            let (mut slot, input) = native_service_input(shop_request(facts, vec![0], from));
            let world = world(false);
            let (_, worker) = service_worker(&world, input, WorldState::empty(), 1, None);
            assert_eq!(
                finish_service_worker(worker).service_outcome,
                Some(script::native_bank::ServicePickOutcome::Routed {
                    index: 0,
                    access_tile: access,
                    cost: RouteCost::from_half_ticks(half_ticks),
                    coins_spent: 0,
                    unjudged: 0,
                }),
                "{steps} run steps cost {half_ticks} half ticks"
            );
            slot.stop();
        }
        assert_eq!(
            super::super::route_cost_from_ticks(0.5),
            Some(RouteCost::from_half_ticks(1))
        );
        assert_eq!(
            super::super::route_cost_from_ticks(1.0),
            Some(RouteCost::from_half_ticks(2))
        );
        assert_eq!(
            super::super::route_cost_from_ticks(2.5),
            Some(RouteCost::from_half_ticks(5))
        );
        assert_eq!(
            super::super::route_cost_from_ticks(0.0),
            Some(RouteCost::ZERO)
        );
        for refused in [f64::NAN, f64::INFINITY, -0.5, f64::from(u32::MAX)] {
            assert_eq!(
                super::super::route_cost_from_ticks(refused),
                None,
                "{refused} is not a route cost"
            );
        }
    }

    #[test]
    fn service_pick_distinguishes_empty_access_no_path_and_closed_unknown_window() {
        if !api::test_support::game_data_available() {
            return;
        }
        use api::selected::QuestGate;

        let from = tile(1, 1);
        let empty_facts = shop_facts_with_access([(tile(4, 4), Vec::<WorldTile>::new())]);
        let (mut empty_slot, empty_input) =
            native_service_input(shop_request(Arc::clone(&empty_facts), vec![0], from));
        let navs = Arc::new(crate::SharedMutex::new(
            HashMap::<String, crate::NavBot>::new(),
        ));
        let open_world = Some(world(false));
        super::super::queue_native_service_pick_scoped(
            &navs,
            "test",
            scope(),
            &open_world,
            Some(&Arc::new(WorldState::empty())),
            &GameSnapshot::new(),
            empty_input,
        );
        let empty = navs
            .lock()
            .unwrap()
            .get_mut("test")
            .unwrap()
            .bank_pick
            .take_service_receipt()
            .expect("empty-access domain settles inline")
            .1;
        assert_eq!(
            empty.outcome,
            script::native_bank::ServicePickOutcome::NoCandidate
        );
        empty_slot.stop();

        let from = tile(2, 2);
        let to = tile(8, 2);
        let (gated_world, gate) = gated_service_world(from, to);
        let facts = shop_facts_with_access([(tile(8, 3), vec![to])]);
        let (mut slot, input) =
            native_service_input(shop_request(Arc::clone(&facts), vec![0], from));
        let (_, worker) = service_worker(&gated_world, input, WorldState::empty(), 1, None);
        let result = finish_service_worker(worker);
        let Some(script::native_bank::ServicePickOutcome::NoPath {
            unresolved: Some(unresolved),
            ..
        }) = result.service_outcome
        else {
            panic!("closed quest-gated route reports established NoPath with its diagnostic");
        };
        assert_eq!(unresolved.as_ref(), std::slice::from_ref(&gate));
        assert!(matches!(gate, QuestGate::Window(_)));
        slot.stop();
    }

    fn ground_data() -> Arc<api::game_data::SelectedGameData> {
        api::game_data::for_revision(api::selected::ClientRevision::R289)
            .expect("selected 289 content")
    }

    fn ground_request(
        eligible: &[u16],
        from: WorldTile,
    ) -> script::native_bank::ServicePickRequest {
        script::native_bank::ServicePickRequest {
            kind: api::service_pick::ServiceKind::GroundSpawn,
            from,
            options: script::native::WalkOptions::default(),
            facts: script::native_bank::ServiceFacts::GroundSpawn(ground_data()),
            eligible: Arc::from(eligible),
            prefer_order: true,
        }
    }

    /// Stand rows of the shape `resolve_ground_stands` gives: `(stands, unknown)` per row.
    fn injected_stands(
        cap: usize,
        rows: &[(&[WorldTile], bool)],
    ) -> nav_planner::service_pick::RowStands {
        let mut builder = nav_planner::service_pick::RowStandsBuilder::new(rows.len(), cap);
        for &(stands, unknown) in rows {
            builder.push_row(stands.iter().copied(), unknown);
        }
        builder.finish()
    }

    /// One ground pick over injected stand rows, run to its outcome. The
    /// stand rows replace what the host resolves from the world's collision.
    fn ground_outcome(
        world: &Arc<NavWorld>,
        stands: nav_planner::service_pick::RowStands,
        eligible: &[u16],
        from: WorldTile,
    ) -> script::native_bank::ServicePickOutcome {
        let (mut slot, input) = native_service_input(ground_request(eligible, from));
        let mut order = Vec::new();
        let (target_count, unjudged) =
            super::super::ground_candidates(&stands, eligible, &mut order)
                .expect("eligible rows inside the stand pool");
        let outcome = if order.is_empty() || target_count == 0 {
            super::super::no_target_outcome(unjudged)
        } else {
            let request = super::super::make_service_pick_request(
                input.authority.request_id().get(),
                nav_planner::producer::lease(world).unwrap(),
                None,
                from,
                FindOptions::default(),
                Arc::new(WorldState::empty()),
                order,
                target_count,
                super::super::ServiceRows {
                    unjudged,
                    ground_stands: Some(Arc::new(stands)),
                },
                super::super::service_pick_context(input),
                None,
            );
            let (work_input, preflights) = request
                .work_input(1, false, "test")
                .expect("service route and bounded diagnosis preflight");
            let job = BankPickJob {
                generation: 1,
                request,
                deadline: None,
            };
            let worker = super::super::CooperativeBankPickJob::new(job, work_input, preflights);
            finish_service_worker(worker)
                .service_outcome
                .expect("a service pick settles with a typed outcome")
        };
        slot.stop();
        outcome
    }

    #[test]
    fn service_pick_counts_unjudged_rows() {
        if !api::test_support::game_data_available() {
            return;
        }
        use script::native_bank::ServicePickOutcome;
        // The 16 by 16 world holds none of the real map tiles, so every
        // ground row reads as outside the bake: its coverage is unknown.
        let selected_world = Some(world(false));
        let data = ground_data();
        let knife = data.item_by_alias("knife").unwrap().id;
        let rows: Vec<u16> = api::service_pick::ground_rows_for(&data, knife, true)
            .map(|(index, _)| index)
            .collect();
        for (eligible, expected) in [
            (
                &rows[..1],
                ServicePickOutcome::NoPath {
                    unresolved: None,
                    unjudged: 1,
                },
            ),
            (
                &rows[..3],
                ServicePickOutcome::NoPath {
                    unresolved: None,
                    unjudged: 3,
                },
            ),
        ] {
            let navs = Arc::new(crate::SharedMutex::new(
                HashMap::<String, crate::NavBot>::new(),
            ));
            let (mut slot, input) = native_service_input(ground_request(eligible, tile(1, 1)));
            super::super::queue_native_service_pick_scoped(
                &navs,
                "test",
                scope(),
                &selected_world,
                Some(&Arc::new(WorldState::empty())),
                &GameSnapshot::new(),
                input,
            );
            let outcome = navs
                .lock()
                .unwrap()
                .get_mut("test")
                .unwrap()
                .bank_pick
                .take_service_receipt()
                .expect("unjudged rows settle inline")
                .1
                .outcome;
            assert_eq!(outcome, expected, "{} eligible rows", eligible.len());
            slot.stop();
        }
        let outside = u16::try_from(data.obj_spawns().len()).unwrap();
        let navs = Arc::new(crate::SharedMutex::new(
            HashMap::<String, crate::NavBot>::new(),
        ));
        let (mut slot, input) = native_service_input(ground_request(&[outside], tile(1, 1)));
        super::super::queue_native_service_pick_scoped(
            &navs,
            "test",
            scope(),
            &selected_world,
            Some(&Arc::new(WorldState::empty())),
            &GameSnapshot::new(),
            input,
        );
        let receipt = navs
            .lock()
            .unwrap()
            .get_mut("test")
            .unwrap()
            .bank_pick
            .take_service_receipt()
            .expect("a row that the table lacks settles inline")
            .1;
        assert_eq!(receipt.outcome, ServicePickOutcome::NotSettled);
        slot.stop();
    }

    #[test]
    fn a_later_ground_row_routes_while_the_first_does_not() {
        if !api::test_support::game_data_available() {
            return;
        }
        use script::native_bank::ServicePickOutcome;
        // The wall at x = 6 cuts the 16 by 16 world in two: row 0 lies behind it.
        let world = world(true);
        let behind = [tile(10, 2)];
        let near = [tile(3, 1)];
        let far = [tile(3, 12)];
        let rows: [(&[WorldTile], bool); 3] = [(&behind, false), (&near, false), (&far, false)];
        let from = tile(1, 1);
        assert_eq!(
            ground_outcome(&world, injected_stands(4, &rows), &[0, 2], from),
            ServicePickOutcome::Routed {
                index: 2,
                access_tile: tile(3, 12),
                cost: api::service_pick::RouteCost::from_half_ticks(11),
                coins_spent: 0,
                unjudged: 0,
            },
            "the later row routes and the first does not"
        );
        assert_eq!(
            ground_outcome(&world, injected_stands(4, &rows), &[0, 1, 2], from),
            ServicePickOutcome::Routed {
                index: 1,
                access_tile: tile(3, 1),
                cost: api::service_pick::RouteCost::from_half_ticks(2),
                coins_spent: 0,
                unjudged: 0,
            },
            "the cheapest of the routed rows wins, in any index order"
        );
        assert_eq!(
            ground_outcome(&world, injected_stands(4, &rows), &[0], from),
            ServicePickOutcome::NoPath {
                unresolved: None,
                unjudged: 0,
            },
            "every row judged and none routes: the absence is proven"
        );
    }

    /// Amendment A5: stands that a row cap drops are unjudged coverage.
    #[test]
    fn only_the_ninth_stand_routes_so_the_pick_is_unjudged_not_unreachable() {
        if !api::test_support::game_data_available() {
            return;
        }
        use nav_planner::service_pick::{StandCoverage, SITE_ROW_STANDS};
        use script::native_bank::ServicePickOutcome;
        let world = world(true);
        let from = tile(1, 1);
        let behind: Vec<WorldTile> = (0..9).map(|z| tile(10, z)).collect();
        let mut stands = behind.clone();
        stands[8] = tile(3, 5);
        let kept = injected_stands(SITE_ROW_STANDS, &[(&stands, false)]);
        assert_eq!(
            kept.access(0),
            &stands[..8],
            "only the first eight are kept"
        );
        assert_eq!(kept.coverage(0), StandCoverage::Unknown);
        assert_eq!(
            ground_outcome(&world, kept, &[0], from),
            ServicePickOutcome::NoPath {
                unresolved: None,
                unjudged: 1,
            },
            "the eight kept stands do not route, and the ninth, which does, was dropped"
        );
        // The same row with all nine kept proves the route.
        let exact = injected_stands(9, &[(&stands, false)]);
        assert_eq!(exact.coverage(0), StandCoverage::Complete);
        assert_eq!(
            ground_outcome(&world, exact, &[0], from),
            ServicePickOutcome::Routed {
                index: 0,
                access_tile: tile(3, 5),
                cost: api::service_pick::RouteCost::from_half_ticks(4),
                coins_spent: 0,
                unjudged: 0,
            }
        );
        // Eight stands that all fail are a proof only while none was dropped.
        let eight = injected_stands(SITE_ROW_STANDS, &[(&behind[..8], false)]);
        assert_eq!(eight.coverage(0), StandCoverage::Complete);
        assert_eq!(
            ground_outcome(&world, eight, &[0], from),
            ServicePickOutcome::NoPath {
                unresolved: None,
                unjudged: 0,
            }
        );
        // A kept stand that routes still carries the unjudged count, so the
        // result is at most the best known one.
        let mut routed = stands.clone();
        routed[0] = tile(3, 1);
        let kept = injected_stands(SITE_ROW_STANDS, &[(&routed, false)]);
        assert_eq!(
            ground_outcome(&world, kept, &[0], from),
            ServicePickOutcome::Routed {
                index: 0,
                access_tile: tile(3, 1),
                cost: api::service_pick::RouteCost::from_half_ticks(2),
                coins_spent: 0,
                unjudged: 1,
            }
        );
    }

    /// All 20 usable pickaxe rows on the real 289 pack; the broken adamant is not a tool.
    #[test]
    fn ground_pick_on_the_real_pack_shares_one_pool_and_allocates_only_order_and_targets() {
        let Some(pack) = api::test_support::local_asset_path(
            "NAV_PACK",
            "",
            "reviewed real 289 navpack for ground picks",
        ) else {
            return;
        };
        if !api::test_support::game_data_available() {
            return;
        }
        let world = Arc::new(NavWorld::load_pack(&pack).unwrap());
        let data = ground_data();
        let pickaxes = |members_world: bool| -> Vec<u16> {
            [
                "bronze_pickaxe",
                "iron_pickaxe",
                "steel_pickaxe",
                "adamant_pickaxe",
            ]
            .iter()
            .flat_map(|alias| {
                let item = data.item_by_alias(alias).unwrap().id;
                api::service_pick::ground_rows_for(&data, item, members_world)
                    .map(|(index, _)| index)
                    .collect::<Vec<_>>()
            })
            .collect()
        };
        let members = pickaxes(true);
        let free = pickaxes(false);
        assert_eq!((members.len(), free.len()), (20, 5));
        let lumbridge = WorldTile {
            x: 3222,
            z: 3218,
            level: 0,
        };
        let (mut slot, input) = native_service_input(ground_request(&members, lumbridge));

        let started = std::time::Instant::now();
        let (first, first_rows) =
            super::super::service_candidates(&world, &input.request).expect("ground rows");
        let built = started.elapsed();
        let pool = first_rows.ground_stands.clone().expect("the shared pool");
        eprintln!(
            "ground stands: first pick built {} rows, {} stand tiles, {} B heap in {built:?}; {} of 20 usable pickaxe rows give targets ({} targets), unjudged {}",
            pool.rows(),
            pool.stands(),
            pool.heap_bytes(),
            first.order.len(),
            first.target_count,
            first_rows.unjudged,
        );
        assert_eq!(
            first.order.len(),
            20,
            "every usable pickaxe row has a stand"
        );
        assert_eq!(first_rows.unjudged, 0, "the real bake covers every row");

        let mut second = None;
        let order_allocation = allocation_counter::measure(|| {
            second = Some(
                super::super::service_candidates(&world, &input.request).expect("ground rows"),
            );
        });
        assert_eq!(order_allocation.count_total, 1, "one ordered candidate Vec");
        let (second, second_rows) = second.unwrap();
        assert!(
            Arc::ptr_eq(&pool, second_rows.ground_stands.as_ref().unwrap()),
            "two picks borrow one pool"
        );
        assert_eq!(second.target_count, first.target_count);

        let (request, mut worker) = service_worker(
            &world,
            input,
            WorldState::default().with_map_members(true),
            1,
            None,
        );
        let target_allocation = allocation_counter::measure(|| {
            worker
                .begin_search_materialization(super::super::BankPickSearchKind::First)
                .unwrap();
        });
        assert_eq!(target_allocation.count_total, 1, "one exact target buffer");
        let materialize = allocation_counter::measure(|| {
            while worker.build_order < worker.job.request.order.len() {
                worker
                    .materialize_target_or_row(super::super::BankPickSearchKind::First)
                    .unwrap();
            }
            worker
                .finish_target_materialization(super::super::BankPickSearchKind::First)
                .unwrap();
        });
        assert_eq!(
            materialize.count_total, 0,
            "the shared stand tiles are borrowed while the one target buffer fills"
        );
        let expected: Vec<WorldTile> = members
            .iter()
            .flat_map(|&row| pool.access(row).iter().copied())
            .collect();
        match worker.search_request.as_ref().unwrap() {
            SearchRequest::First { targets, .. } => {
                assert_eq!(targets.as_ref(), expected.as_slice());
            }
            _ => panic!("ground candidates use one complete First target set"),
        }
        worker.stage = super::super::BankPickStage::StartSearch;
        let outcome = finish_service_worker(worker).service_outcome.unwrap();
        eprintln!("ground pick over the 20 usable pickaxe rows from Lumbridge: {outcome:?}");
        let script::native_bank::ServicePickOutcome::Routed {
            index,
            access_tile,
            unjudged,
            ..
        } = outcome
        else {
            panic!("the 20 usable pickaxe rows give a routed pick from Lumbridge: {outcome:?}");
        };
        assert!(members.contains(&index));
        assert!(api::service_pick::ground_stand_is_valid(
            &data.obj_spawns()[usize::from(index)],
            access_tile
        ));
        assert_eq!(unjudged, 0);
        assert!(request.service_rows.ground_stands.is_some());
        slot.stop();
    }

    #[test]
    fn service_route_search_respects_per_bot_avoid_rectangles() {
        if !api::test_support::game_data_available() {
            return;
        }
        let facts = shop_facts_with_access([(tile(4, 4), vec![tile(4, 3)])]);
        let (mut slot, input) = native_service_input(shop_request(facts, vec![0], tile(1, 1)));
        let bot = crate::NavBot {
            requested_exclusions: Some(Arc::new(
                super::super::super::script_nav::ScriptRouteExclusions {
                    avoid: vec![nav_planner::router::AvoidRect {
                        min_x: 2,
                        max_x: 2,
                        min_z: 0,
                        max_z: 15,
                        level: Some(0),
                    }],
                    ..Default::default()
                },
            )),
            ..Default::default()
        };
        let exclusions = bot.requested_exclusions.clone().unwrap();
        let world = world(false);
        let (request, worker) = service_worker(
            &world,
            input,
            WorldState::empty(),
            1,
            Some(Arc::clone(&exclusions)),
        );
        assert!(Arc::ptr_eq(
            request.exclusions.as_ref().unwrap(),
            &exclusions
        ));
        assert_eq!(
            finish_service_worker(worker).service_outcome,
            Some(script::native_bank::ServicePickOutcome::NoPath {
                unresolved: None,
                unjudged: 0,
            })
        );
        slot.stop();
    }

    #[test]
    fn service_pick_mismatch_and_missing_world_are_not_settled() {
        if !api::test_support::game_data_available() {
            return;
        }
        let facts = shop_facts_with_access([(tile(4, 4), vec![tile(4, 3)])]);
        let request = shop_request(Arc::clone(&facts), vec![0], tile(1, 1));
        let world = Some(world(false));
        for missing_world in [false, true] {
            let (mut slot, mut input) = native_service_input(request.clone());
            if !missing_world {
                input.request.kind = api::service_pick::ServiceKind::Bank;
            }
            let selected_world = if missing_world { None } else { world.clone() };
            let navs = Arc::new(crate::SharedMutex::new(
                HashMap::<String, crate::NavBot>::new(),
            ));
            super::super::queue_native_service_pick_scoped(
                &navs,
                "test",
                scope(),
                &selected_world,
                Some(&Arc::new(WorldState::empty())),
                &GameSnapshot::new(),
                input,
            );
            let receipt = navs
                .lock()
                .unwrap()
                .get_mut("test")
                .unwrap()
                .bank_pick
                .take_service_receipt()
                .expect("refusal settles as a typed service result")
                .1;
            assert_eq!(
                receipt.outcome,
                script::native_bank::ServicePickOutcome::NotSettled
            );
            slot.stop();
        }
    }

    #[test]
    fn superseded_cancelled_or_revoked_service_receipts_are_not_delivered() {
        if !api::test_support::game_data_available() {
            return;
        }
        let facts = shop_facts_with_access([(tile(4, 4), vec![tile(4, 3)])]);
        let (mut slot, input) = native_service_input(shop_request(facts, vec![0], tile(1, 1)));
        let request_id = input.authority.request_id().get();
        let context = super::super::service_pick_context(input);
        let navs = Arc::new(crate::SharedMutex::new(
            HashMap::<String, crate::NavBot>::new(),
        ));
        let pending = super::super::pending_service_pick(
            1,
            request_id,
            scope(),
            context.clone(),
            script::native_bank::ServicePickOutcome::NotSettled,
        );
        let bytes = pending.result.owner_result_bytes().unwrap();
        let ledger = nav_planner::producer::OwnerResultLedger::with_limits(bytes, bytes);
        let reservation = ledger.try_reserve_bytes(bytes).unwrap();
        let (commit, owner) = super::super::pending_owner_result(pending, reservation);
        {
            let mut all = navs.lock().unwrap();
            all.entry("test".to_string())
                .or_default()
                .bank_pick
                .generation = 2;
        }
        super::super::apply_bank_pick_result(&navs, "test", commit, owner);
        assert_eq!(ledger.used_bytes(), 0);
        assert!(
            navs.lock()
                .unwrap()
                .get_mut("test")
                .unwrap()
                .bank_pick
                .take_service_receipt()
                .is_none(),
            "superseded generation cannot publish its result"
        );

        for generation in [2, 3, 4] {
            let pending = super::super::pending_service_pick(
                generation,
                request_id,
                scope(),
                context.clone(),
                script::native_bank::ServicePickOutcome::NotSettled,
            );
            {
                let mut all = navs.lock().unwrap();
                let pick = &mut all.entry("test".to_string()).or_default().bank_pick;
                pick.generation = generation;
                pick.pending_inline = Some(Box::new(pending));
            }
            super::super::publish_pending_inline(&navs, "test");
            if generation == 2 {
                navs.lock()
                    .unwrap()
                    .get_mut("test")
                    .unwrap()
                    .bank_pick
                    .reset_for_route_replacement();
            } else if generation == 3 {
                navs.lock()
                    .unwrap()
                    .get_mut("test")
                    .unwrap()
                    .bank_pick
                    .reset();
            } else {
                slot.stop();
            }
            assert!(navs
                .lock()
                .unwrap()
                .get_mut("test")
                .unwrap()
                .bank_pick
                .take_service_receipt()
                .is_none());
        }
    }

    #[test]
    fn service_search_failure_and_budget_exhaustion_remain_undecided() {
        if !api::test_support::game_data_available() {
            return;
        }
        let facts = shop_facts_with_access([(tile(4, 4), vec![tile(4, 3)])]);
        let world = world(false);
        let (mut slot, input) = native_service_input(shop_request(facts, vec![0], tile(1, 1)));
        let (_, mut worker) = service_worker(&world, input, WorldState::empty(), 1, None);
        worker.search_preflights.primary = None;
        let result = finish_service_worker(worker);
        assert_eq!(
            result.service_outcome,
            Some(script::native_bank::ServicePickOutcome::NotSettled),
            "a failed/unavailable cooperative cursor is not reported as NoPath"
        );
        assert_eq!(
            super::super::service_first_route_error(
                nav_planner::router::RouteError::BudgetExhausted
            ),
            Some(script::native_bank::ServicePickOutcome::BudgetExhausted)
        );
        assert_eq!(
            super::super::service_first_route_error(nav_planner::router::RouteError::NoPath),
            None,
            "NoPath requires the separate relaxed-gate diagnosis"
        );
        slot.stop();
    }

    /// S1: Hudo routes from a fresh members account with default options.
    /// Bedabin needs a carried Shantay pass and the danger-zone allowance;
    /// one-fact-only states must not route. Jiminua needs that allowance too.
    #[test]
    #[ignore = "requires WORLD_NAV_PACK (or NAV_PACK) pointing to the real 289 nav pack"]
    fn new_knife_keepers_route_or_name_their_gate() {
        use nav_planner::router::MissingReq;
        use std::path::PathBuf;

        script::require_local_game_data_for_test!(api::selected::ClientRevision::R289);
        let pack = std::env::var_os("WORLD_NAV_PACK")
            .or_else(|| std::env::var_os("NAV_PACK"))
            .map(PathBuf::from)
            .expect("new knife keeper route test requires WORLD_NAV_PACK or NAV_PACK");
        let data = api::game_data::for_revision(api::selected::ClientRevision::R289)
            .expect("R289 selected facts");
        let world = Arc::new(NavWorld::load_pack(&pack).expect("load the real 289 nav pack"));
        world
            .bind_named_bank_facts(&data)
            .expect("bind selected bank facts");
        world
            .bind_shop_keeper_facts(&data)
            .expect("bind selected shop keeper facts");
        let keepers = Arc::clone(world.shop_keeper_facts().expect("bound shop keeper facts"));
        let banks = Arc::clone(world.named_bank_facts().expect("bound bank facts"));
        let coins = data.item_by_alias("coins").expect("selected coins item").id;

        // A fresh members account: no quests, every skill at 1, empty
        // equipment, an observed inventory and 100 coins for one fare.
        let fresh_state = |coins_held: i32| {
            let mut state = WorldState::empty().with_map_members(true);
            state.inventory_ready = true;
            state.inv.insert(coins, coins_held);
            state.equipment_ready = true;
            state.stats = (0..21).map(|skill| (skill, 1)).collect();
            state
        };

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum KnifeRoute {
            FreshDefaultOptions,
            JiminuaDangerAllowance,
            BedabinPassAndDangerAllowance,
            UnmodelledEntrance,
        }

        let mut checked = 0usize;
        for (config, name, route_kind) in [
            ("gnome_hudo", "Hudo", KnifeRoute::FreshDefaultOptions),
            (
                "bedabin",
                "Bedabin Nomad",
                KnifeRoute::BedabinPassAndDangerAllowance,
            ),
            (
                "ogre_trader1",
                "Ogre trader",
                KnifeRoute::UnmodelledEntrance,
            ),
            ("jiminua", "Jiminua", KnifeRoute::JiminuaDangerAllowance),
        ] {
            let rows: Vec<_> = keepers
                .rows()
                .iter()
                .filter(|row| row.keeper.keeper_config == config)
                .collect();
            assert!(
                !rows.is_empty(),
                "{config} ({name}) has no resolved pinned placement row"
            );
            for row in rows {
                checked += 1;
                assert!(
                    !row.access().is_empty(),
                    "{config} placement at {:?} has no standable access tile",
                    row.tile
                );
                // Use a fresh-account Ardougne bank for Jiminua so the probe
                // starts west of Karamja; other placements use the nearest bank.
                let bank = banks
                    .banks()
                    .iter()
                    .filter(|bank| {
                        bank.routable
                            && bank.eligible(|_| Some(1), |_| false, BankPreferences::default())
                            && (route_kind != KnifeRoute::JiminuaDangerAllowance
                                || bank.name.to_ascii_lowercase().contains("ardougne"))
                    })
                    .min_by_key(|bank| {
                        let air = bank.air_tile();
                        let dx = i64::from(air.x) - i64::from(row.tile.x);
                        let dz = i64::from(air.z) - i64::from(row.tile.z);
                        let level = i64::from(air.level != row.tile.level);
                        (level, dx * dx + dz * dz)
                    })
                    .unwrap_or_else(|| panic!("{config} has no eligible bank for its route probe"));
                let pick = |state: WorldState, options: FindOptions| {
                    let (mut slot, input) = native_service_input(shop_request(
                        Arc::clone(&keepers),
                        vec![row.index],
                        bank.tile,
                    ));
                    let (_, worker) =
                        service_worker_with_options(&world, input, state, 1, None, options);
                    let result = finish_service_worker(worker);
                    slot.stop();
                    result.service_outcome
                };
                // This account setting is granted only in explicit allowance
                // branches, never in a fresh default-options check.
                let permissive = FindOptions {
                    zones: nav_planner::zones::ZoneExempt::all(),
                    ..FindOptions::default()
                };
                // The pack models a closed barrier either as a stage gate on
                // a transport edge (the pick's `unresolved`) or as a supply
                // the edge spends (a toll or a pass, which the pick's NoPath
                // does not carry). Name both kinds here: the relaxed router
                // search reports the missing carry/wear facts of the route it
                // found, and under the permissive account it also reveals a
                // route whose only barrier was the danger-zone permission.
                let missing_carry = |state: &WorldState, options: FindOptions| {
                    for access in row.access() {
                        if let Some(missing) = nav_planner::router::find_missing_item_reqs(
                            &world.collision,
                            &world.graph,
                            bank.tile,
                            *access,
                            options,
                            state,
                        ) {
                            return Some(missing);
                        }
                    }
                    None
                };
                if route_kind == KnifeRoute::UnmodelledEntrance {
                    // Gu'Tanoth opens through the ogre guards' dialogue
                    // (`@enter_gutanoth` in
                    // `scripts/quests/quest_itwatchtower/scripts/ogre_guard.rs2`),
                    // which the nav model has no edge for. The required
                    // assertion is that no account the model can express
                    // reaches it: a fresh default account, and a capable
                    // account with the danger-zone allowance, every quest
                    // journal row proven, every skill at 99, and every
                    // carry/worn gate relaxed.
                    let fresh = pick(fresh_state(100), FindOptions::default());
                    assert!(
                        matches!(
                            fresh,
                            Some(script::native_bank::ServicePickOutcome::NoPath { .. })
                        ),
                        "{config} placement at {:?} from bank {:?}: the pick routed for a fresh \
                         account and must not: {fresh:?}",
                        row.tile,
                        bank.tile
                    );
                    let mut capable = fresh_state(100);
                    if let Some(identity) = data.quest_identity() {
                        for quest in &identity.rows {
                            capable.quests.insert(quest.id.clone());
                            capable.quests.insert(quest.display.clone());
                            if let Some(title) = &quest.journal_title {
                                capable.quests.insert(title.clone());
                            }
                        }
                    }
                    capable.stats = (0..21).map(|skill| (skill, 99)).collect();
                    for access in row.access() {
                        assert!(
                            nav_planner::router::find_with(
                                &world.collision,
                                &world.graph,
                                bank.tile,
                                *access,
                                permissive,
                                &capable,
                            )
                            .is_err(),
                            "{config} placement at {:?} access {access:?}: a capable account \
                             routes, so the entrance is modelled after all",
                            row.tile
                        );
                    }
                    assert!(
                        missing_carry(&capable, permissive).is_none(),
                        "{config} placement at {:?}: the relaxed carry/wear diagnosis routes; \
                         the entrance is modelled after all",
                        row.tile
                    );
                    continue;
                }
                match route_kind {
                    KnifeRoute::FreshDefaultOptions => {
                        let outcome = pick(fresh_state(100), FindOptions::default());
                        assert!(
                            matches!(
                                outcome,
                                Some(script::native_bank::ServicePickOutcome::Routed { .. })
                            ),
                            "{config} must route from a fresh account with default walk options: \
                             {outcome:?}"
                        );
                    }
                    KnifeRoute::JiminuaDangerAllowance => {
                        let fresh = pick(fresh_state(100), FindOptions::default());
                        assert!(
                            matches!(
                                fresh,
                                Some(script::native_bank::ServicePickOutcome::NoPath {
                                    unresolved: None,
                                    unjudged: 0,
                                })
                            ),
                            "Jiminua must not route from the fresh default-options account: \
                             {fresh:?}"
                        );
                        let allowed = pick(fresh_state(100), permissive);
                        assert!(
                            matches!(
                                allowed,
                                Some(script::native_bank::ServicePickOutcome::Routed {
                                    index,
                                    ..
                                }) if index == row.index
                            ),
                            "Jiminua must route when the fresh account allows danger zones: \
                             {allowed:?}"
                        );
                        if let Some(missing) = missing_carry(&fresh_state(100), permissive) {
                            assert!(
                                missing.is_empty(),
                                "Jiminua's danger-permitted route has no carry gate: \
                                 {missing:?}"
                            );
                        }
                    }
                    KnifeRoute::BedabinPassAndDangerAllowance => {
                        let pass = data.item_by_alias("shantay_pass").expect("Shantay pass").id;
                        assert_eq!(pass, 1854, "selected Shantay pass id");
                        let fresh = pick(fresh_state(100), FindOptions::default());
                        assert!(
                            matches!(
                                fresh,
                                Some(script::native_bank::ServicePickOutcome::NoPath {
                                    unresolved: None,
                                    unjudged: 0,
                                })
                            ),
                            "a fresh account must not route to Bedabin: {fresh:?}"
                        );
                        let missing = missing_carry(&fresh_state(100), permissive)
                            .expect("the danger-permitted Bedabin route needs a carry");
                        assert_eq!(
                            missing,
                            [MissingReq::Carry { id: pass, count: 1 }],
                            "Bedabin requires exactly one carried Shantay pass"
                        );

                        let mut pass_only = fresh_state(100);
                        pass_only.inv.insert(pass, 1);
                        let pass_only_outcome = pick(pass_only, FindOptions::default());
                        assert!(
                            pass_only_outcome.as_ref().is_some_and(|outcome| {
                                !matches!(
                                    outcome,
                                    script::native_bank::ServicePickOutcome::Routed { .. }
                                )
                            }),
                            "a pass without the danger-zone allowance must be refused: \
                             {pass_only_outcome:?}"
                        );

                        let allowance_only = pick(fresh_state(100), permissive);
                        assert!(
                            allowance_only.as_ref().is_some_and(|outcome| {
                                !matches!(
                                    outcome,
                                    script::native_bank::ServicePickOutcome::Routed { .. }
                                )
                            }),
                            "the danger-zone allowance without a pass must be refused: \
                             {allowance_only:?}"
                        );

                        let mut both = fresh_state(100);
                        both.inv.insert(pass, 1);
                        let both_outcome = pick(both, permissive);
                        assert!(
                            matches!(
                                both_outcome,
                                Some(script::native_bank::ServicePickOutcome::Routed { .. })
                            ),
                            "a carried pass and danger-zone allowance must route: \
                             {both_outcome:?}"
                        );
                    }
                    KnifeRoute::UnmodelledEntrance => unreachable!(),
                }
            }
        }
        assert_eq!(checked, 11, "the four keepers' R289 placement rows");
    }
    #[test]
    #[ignore = "requires WORLD_NAV_PACK (or NAV_PACK) pointing to the real 289 nav pack"]
    fn western_member_axe_and_pickaxe_picks_preserve_route_coins() {
        use api::bank_memory::{BankMemory, Origin};
        use api::snapshot::{
            ActorView, ItemActionFamily, ItemContainer, ItemView, LocalPlayerView, PlayerView,
            WorldStateView,
        };
        use script::acquire::run::AcquireRun;
        use script::acquire::{
            plan, AcquireRequest, AcquireVerdict, BankChoice, BankStage, CloseBank, CoinPolicy,
            Need, NeedKind, OpenGate, Presence, SourceSet, VendorChoice, WorldFacts,
        };
        use script::native::{HostEffect, NativeTick, Script, ScriptFailure, ScriptFlow, WalkBit};
        use script::native_bank::ServicePickReceipt;
        use std::path::PathBuf;

        script::require_local_game_data_for_test!(api::selected::ClientRevision::R289);
        let pack = std::env::var_os("WORLD_NAV_PACK")
            .or_else(|| std::env::var_os("NAV_PACK"))
            .map(PathBuf::from)
            .expect("western tool pick test requires WORLD_NAV_PACK or NAV_PACK");
        let data =
            api::game_data::for_revision(api::selected::ClientRevision::R289).expect("R289 data");
        let world = Arc::new(NavWorld::load_pack(&pack).expect("load the real 289 nav pack"));
        world
            .bind_shop_keeper_facts(&data)
            .expect("bind selected shop keeper facts");
        world
            .bind_named_bank_facts(&data)
            .expect("bind selected bank facts");
        let keepers = Arc::clone(world.shop_keeper_facts().expect("bound shop keeper facts"));
        let banks = Arc::clone(world.named_bank_facts().expect("bound bank facts"));
        let coins = data.item_by_alias("coins").expect("coins").id;
        let jiminua = keepers
            .rows()
            .iter()
            .find(|row| row.keeper.keeper_config == "jiminua")
            .expect("Jiminua's placement");
        let from = banks
            .banks()
            .iter()
            .filter(|bank| {
                bank.routable
                    && bank.eligible(
                        |_| Some(1),
                        |_| false,
                        api::named_banks::BankPreferences::default(),
                    )
                    && bank.name.to_ascii_lowercase().contains("ardougne")
            })
            .min_by_key(|bank| {
                let air = bank.air_tile();
                let dx = i64::from(air.x) - i64::from(jiminua.tile.x);
                let dz = i64::from(air.z) - i64::from(jiminua.tile.z);
                let level = i64::from(air.level != jiminua.tile.level);
                (level, dx * dx + dz * dz)
            })
            .expect("Jiminua has a fresh-account Ardougne bank")
            .tile;
        let route_options = FindOptions {
            zones: nav_planner::zones::ZoneExempt::all(),
            ..FindOptions::default()
        };
        let state_for = |held_coins| {
            let mut state = WorldState::empty().with_map_members(true);
            state.inventory_ready = true;
            state.inv.insert(coins, held_coins);
            state.equipment_ready = true;
            state.stats = (0..21).map(|skill| (skill, 1)).collect();
            state
        };
        struct BuyingTool {
            banks: Arc<NamedBankFacts>,
            data: Arc<api::game_data::SelectedGameData>,
            item: i32,
            run: Option<AcquireRun>,
        }

        impl Script for BuyingTool {
            fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
                let run = self.run.get_or_insert_with(|| {
                    let request = AcquireRequest {
                        needs: Arc::from([Need {
                            item: self.item,
                            name: Arc::from("Bronze tool"),
                            target: 1,
                            minimum: 1,
                            presence: Presence::Held,
                            kind: NeedKind::Required,
                            sources: SourceSet::PACK | SourceSet::SHOP,
                            alternatives: Arc::from([self.item]),
                            fetch: Default::default(),
                        }]),
                        deposit: None,
                        bank: BankChoice {
                            bank: None,
                            explicit: None,
                            required: false,
                        },
                        stage: BankStage::Planned,
                        partial_ok: false,
                        close: CloseBank::Close,
                        vendor: VendorChoice::Nearest,
                        coins: CoinPolicy::ForPurchase {
                            sources: SourceSet::PACK | SourceSet::BANK,
                        },
                        walk: script::native::WalkOptions {
                            allow_danger_zones: WalkBit::Allow,
                            ..Default::default()
                        },
                        required_after: tick.cx.evidence(),
                    };
                    let AcquireVerdict::Plan(plan) = plan::plan(
                        &request,
                        &tick.cx.snapshot().stock(),
                        WorldFacts {
                            data: Some(&self.data),
                            members: true,
                        },
                    )
                    .unwrap() else {
                        panic!("the tool needs a shop trip");
                    };
                    AcquireRun::new(request, plan, &self.banks, &tick.cx)
                });
                if run.poll(tick, OpenGate::Open).is_ready() {
                    panic!("acquisition ended before choosing a keeper");
                }
                Ok(ScriptFlow::Continue)
            }
        }

        for (alias, held, banked, expected, expected_picks) in [
            ("bronze_axe", 53, None, "bob", 2),
            ("bronze_axe", 40, None, "bob", 2),
            ("bronze_axe", 40, Some(Origin::Session), "bob", 2),
            ("bronze_axe", 40, Some(Origin::Hint), "bob", 2),
            ("bronze_axe", 54, None, "bob", 2),
            ("bronze_axe", 83, None, "bob", 2),
            ("bronze_axe", 84, None, "jiminua", 1),
            ("bronze_pickaxe", 100, None, "aemad", 1),
        ] {
            let item = data.item_by_alias(alias).expect("selected tool").id;
            let bank = banked.map(|origin| BankMemory::seeded(&[(coins, 100)], origin));
            let mut snapshot = GameSnapshot::new();
            snapshot.seed_ingame(2);
            snapshot.seed_tile(from);
            snapshot.seed_local_player(LocalPlayerView {
                player: PlayerView {
                    index: 0,
                    network: from,
                    actor: ActorView {
                        name: Some("alice".into()),
                        actions: Vec::new(),
                        tile: from,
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
                    skill_level: 1,
                    headicons: 0,
                    weapon: None,
                },
                energy: 100,
                weight: 0,
                animation_update: None,
            });
            snapshot.seed_world(WorldStateView {
                map_base_x: from.x - 52,
                map_base_z: from.z - 52,
                level: from.level,
                members: true,
                ..Default::default()
            });
            snapshot.seed_inventory(
                vec![ItemView {
                    def: api::ItemDefView {
                        id: coins,
                        name: Some("Coins".into()),
                        stackable: true,
                        members: false,
                        base_value: 1,
                        noted: false,
                        certificate_link: -1,
                        certificate_template: -1,
                    },
                    container: ItemContainer::Inventory,
                    action_family: ItemActionFamily::Held,
                    slot: 0,
                    count: held,
                    actions: Vec::new(),
                    component_id: 3214,
                }],
                28,
            );
            snapshot.seed_equipment(Vec::new());
            let mut slot = script::SlotScript::new();
            slot.start_test_script(
                Box::new(BuyingTool {
                    banks: Arc::clone(&banks),
                    data: Arc::clone(&data),
                    item,
                    run: None,
                }),
                None,
            )
            .unwrap();
            let mut picks = 0;
            let mut destination = None;
            for tick in 1..=12u64 {
                snapshot.seed_tick(tick as u32);
                slot.on_game_tick(&mut script::ScriptCtx {
                    driver: &mut HeldDriver,
                    tick,
                    here: Some((from.x, from.z, from.level)),
                    walk: None,
                    walk_with: None,
                    inv: None,
                    snapshot: Some(&snapshot),
                    obj_names: None,
                    compiled: script::CompiledTick {
                        selected: Some(&data),
                        bank_memory: bank.as_ref(),
                        shop_keepers: Some(&keepers),
                        world_members: api::selected::Truth::True,
                        ..Default::default()
                    },
                });
                let Some(action) = slot.take_native_action() else {
                    continue;
                };
                let authority = action.authority();
                match action.effect {
                    HostEffect::ServicePick(request) => {
                        picks += 1;
                        let evidence = EvidenceStamp {
                            run: authority.run(),
                            tick,
                            sequence: tick,
                        };
                        let (_, worker) = service_worker_with_options(
                            &world,
                            super::super::NativeServicePickInput {
                                request,
                                authority: authority.clone(),
                                evidence,
                                session_permissions: None,
                            },
                            state_for(held),
                            picks,
                            None,
                            route_options,
                        );
                        let outcome = finish_service_worker(worker).service_outcome.unwrap();
                        eprintln!("{alias} held={held} bank={banked:?}: pick {picks} {outcome:?}");
                        slot.complete_native_service_pick(
                            &authority,
                            ServicePickReceipt {
                                request_id: authority.request_id().get(),
                                evidence,
                                outcome,
                            },
                        );
                    }
                    HostEffect::Walk(walk) => {
                        let fare = if expected == "jiminua" { 30 } else { 0 };
                        assert_eq!(authority.route_coin_reserve(), held - fare);
                        destination = Some(walk.target);
                        break;
                    }
                    HostEffect::Interaction(request) => {
                        panic!("unexpected interaction: {request:?}")
                    }
                    HostEffect::BankPick(_) => {
                        panic!("{alias} with {held} held, {banked:?} must not route to a bank")
                    }
                    HostEffect::AssessWalk(_) => panic!("the trip must dispatch its walk"),
                    HostEffect::ServerOrdered(_) => panic!("the trip must not send a bank packet"),
                }
            }
            slot.stop();
            let destination =
                destination.expect("the acquisition selected a vendor and began walking");
            assert_eq!(
                picks, expected_picks,
                "{alias} with {held} held, {banked:?}"
            );
            assert!(keepers.rows().iter().any(|row| {
                row.keeper.keeper_config == expected && row.access().contains(&destination)
            }), "{alias} with {held} held, {banked:?} should walk to {expected}, got {destination:?}");
            if expected == "jiminua" {
                let return_route = nav_planner::router::find_with(
                    &world.collision,
                    &world.graph,
                    destination,
                    from,
                    route_options,
                    &state_for(held - 30 - 24),
                )
                .expect("30 coins left after buying the axe still pay for the way back");
                assert!(return_route.legs.iter().any(|leg| matches!(
                    leg,
                    nav_planner::router::Leg::Transport { edge }
                        if edge.consumed_req.contains(&(coins, 30))
                )));
            }
        }
    }

    #[expect(
        dead_code,
        reason = "The regression test measures the former state layout without constructing or reading its obsolete fields."
    )]
    struct FormerBankPickStateShape {
        generation: u64,
        last_id: u64,
        current: Option<super::super::ActivePick>,
        pending_cancel: Option<(
            script::work_admission::cancellation::WorkCancellation<super::super::BankPickSpec>,
            api::identity::Cancellation,
        )>,
        pending_inline: Option<Box<super::super::PendingInlinePick>>,
        owner_result: Option<Arc<nav_planner::producer::OwnerResult<super::super::PickResult>>>,
        retired_owner: Option<Arc<nav_planner::producer::OwnerResult<super::super::PickResult>>>,
        posted: script::native::snapshot_source::BankSelectionInput,
        native_receipt: Option<(
            script::native::HostAuthority,
            script::native_bank::BankPickReceipt,
        )>,
        service_receipt: Option<(
            script::native::HostAuthority,
            script::native_bank::ServicePickReceipt,
        )>,
        facts: Option<Arc<api::named_banks::NamedBankFacts>>,
    }

    #[repr(C)]
    struct FormerSplitReceiptSlots {
        bank: Option<(
            script::native::HostAuthority,
            script::native_bank::BankPickReceipt,
        )>,
        service: Option<(
            script::native::HostAuthority,
            script::native_bank::ServicePickReceipt,
        )>,
    }

    #[test]
    fn bank_pick_host_state_uses_one_typed_receipt_slot() {
        use std::mem::size_of;

        let state_bytes = size_of::<super::super::BankPickState>();
        let shared_slot_bytes = size_of::<super::super::HostPickReceipt>();
        let former_split_bytes = size_of::<FormerSplitReceiptSlots>();
        let former_state_bytes = size_of::<FormerBankPickStateShape>();
        assert!(
            state_bytes < former_state_bytes,
            "BankPickState {state_bytes} must remain smaller than the former dual-slot shape {former_state_bytes}"
        );
        assert!(
            shared_slot_bytes < former_split_bytes,
            "typed shared slot {shared_slot_bytes} must be smaller than the former dual slots {former_split_bytes}"
        );
        println!(
            "bank_pick_state_bytes={state_bytes} former_state_bytes={former_state_bytes} typed_receipt_slot_bytes={shared_slot_bytes} former_split_receipt_slots_bytes={former_split_bytes}"
        );
    }
}

#[cfg(feature = "js")]
#[test]
fn bank_callback_answers_progress_on_unchanged_host_frames_without_game_ticks() {
    if !api::test_support::game_data_available() {
        return;
    }
    use api::snapshot::{ItemActionFamily, ItemContainer, ItemView};

    let source = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
async loop() {
    if (globalThis.__started) return;
    globalThis.__started = true;
    globalThis.__matches = [];
    await Bank.depositAllMatching((name) => {
        globalThis.__matches.push(name);
        return false;
    });
    globalThis.__done = true;
}
}
"#;
    let scripts: crate::ScriptWall = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let slot = crate::script_slot_or_insert(&scripts, "test");
    {
        let mut slot = slot.lock().unwrap();
        let prepared = crate::script_runtime::prepared_test_start_card(
            source,
            script_js::LoadShape::CompatClass,
            vec![],
        )
        .expect("compat bank fixture prepares");
        let start = crate::script_runtime::js_surface_start(
            prepared,
            None,
            Some(api::game_data::for_revision(client::io::ClientRevision::R289).unwrap()),
            Arc::new(NamedBankFacts::from_banks(vec![])),
            Arc::from(Vec::<api::loadout::Loadout>::new()),
        );
        slot.start_surface_with_settings(start).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match slot.poll_start() {
                script::slot::StartPoll::Settled(script::slot::StartOutcome::Ready) => break,
                script::slot::StartPoll::Pending => {
                    assert!(Instant::now() < deadline, "Load start stalled");
                    std::thread::yield_now();
                }
                other => panic!("Load start failed: {other:?}"),
            }
        }
    }
    let side: Vec<_> = (0..5)
        .map(|index| ItemView {
            def: api::ItemDefView {
                id: 100 + index,
                name: Some(format!("Kept item {index}")),
                stackable: false,
                members: false,
                base_value: 0,
                noted: false,
                certificate_link: -1,
                certificate_template: -1,
            },
            container: ItemContainer::BankSide,
            action_family: ItemActionFamily::Component,
            slot: index,
            count: 1,
            actions: vec![Some("Deposit-1".into()), Some("Deposit-All".into())],
            component_id: 701,
        })
        .collect();
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(1);
    snapshot.seed_tile(tile(3091, 3958));
    snapshot.seed_inventory(
        side.iter()
            .cloned()
            .map(|mut item| {
                item.container = ItemContainer::Inventory;
                item.action_family = ItemActionFamily::Held;
                item.actions.clear();
                item.component_id = -1;
                item
            })
            .collect(),
        28,
    );
    snapshot.seed_bank_observation(600, 1, Some(vec![]), side);
    snapshot.seed_side_modal(700);
    let cheats = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let navs = navs(vec![]);
    let observe = |tick, tick_edge| {
        crate::script_runtime::script_observe::script_observe(
            &mut HeldDriver,
            "test",
            true,
            tick_edge,
            tick,
            Some((3091, 3958, 0)),
            None,
            None,
            Some(&snapshot),
            None,
            &scripts,
            &cheats,
            &navs,
            &None,
            false,
            false,
        )
    };
    let probe = |expression| slot.lock().unwrap().probe(expression).unwrap();
    for _ in 0..4 {
        assert!(
            !observe(0, false),
            "no callback answer can wake before a tick"
        );
    }
    let tick = (1..=4)
        .find(|tick| {
            observe(*tick, true);
            for _ in 0..8 {
                observe(*tick, false);
                if probe("globalThis.__matches?.length ?? 0") == serde_json::json!(1) {
                    return true;
                }
            }
            false
        })
        .expect("the real host starts the first bank predicate");

    for _ in 0..32 {
        observe(tick, false);
        if probe("globalThis.__done === true") == serde_json::json!(true) {
            break;
        }
    }
    assert_eq!(
        probe("globalThis.__matches"),
        serde_json::json!([
            "Kept item 0",
            "Kept item 1",
            "Kept item 2",
            "Kept item 3",
            "Kept item 4"
        ]),
        "ready bank answers must progress without a new snapshot or game tick"
    );
    assert_eq!(probe("globalThis.__done === true"), serde_json::json!(true));
    assert!(
        !observe(tick, false),
        "a completed bank has no callback wake"
    );
    slot.lock().unwrap().stop();
}

mod journal_diagnosis {
    use super::*;
    use api::prereq_knowledge::Observation;
    use api::quest_progress::EvidenceProvider;
    use api::selected::{FactKey, InclusiveRange, QuestGate, StageWindow, Truth};
    use api::work::{MonotonicClock, SharedCancellation, SliceBudget};
    use nav_planner::quest_gates::{QuestEvidence, QuestGates};
    use nav_planner::transport::{TransportEdge, TransportKind};
    use std::cell::Cell;
    use std::num::NonZeroU32;

    struct CheckpointClock(Cell<Instant>);

    impl MonotonicClock for CheckpointClock {
        fn now(&self) -> Instant {
            let now = self.0.get();
            self.0.set(now + Duration::from_millis(3));
            now
        }
    }

    struct GateEvidence {
        stamp: EvidenceStamp,
        false_gate: Option<QuestGate>,
    }

    impl EvidenceProvider for GateEvidence {
        fn observe_gate(&self, gate: &QuestGate, required: EvidenceStamp) -> Option<Observation> {
            Some(Observation {
                truth: if self.stamp.meets(required) && self.false_gate.as_ref() == Some(gate) {
                    Truth::False
                } else {
                    Truth::Unknown
                },
                observed: Some(self.stamp),
            })
        }
    }

    fn pick(false_first: bool, second: bool, public: bool) -> BankPickOutcome {
        pick_with_deadline(false_first, second, public, None)
    }

    fn pick_with_deadline(
        false_first: bool,
        second: bool,
        public: bool,
        timeout_stage: Option<BankPickStage>,
    ) -> BankPickOutcome {
        let windows = ["first", "second"].map(|signal| StageWindow {
            quest: FactKey::new("bank-journal"),
            signal: FactKey::new(signal),
            values: InclusiveRange {
                min: Some(1),
                max: Some(1),
            },
        });
        let mut flags = vec![0; 4 * 16 * 16];
        for z in 0..16 {
            flags[z * 16 + 6] =
                CollisionFlag::SQ_BLOCKED as u32 | CollisionFlag::WALK_BLOCK_FLAGS as u32;
        }
        // Each candidate has its own gated compartment. The unknown gate
        // cannot provide an alternate route to the proven-false candidate.
        for x in 7..16 {
            flags[8 * 16 + x] =
                CollisionFlag::SQ_BLOCKED as u32 | CollisionFlag::WALK_BLOCK_FLAGS as u32;
        }
        let mut graph = TransportGraph::default();
        for (index, z) in [2, 12].into_iter().enumerate() {
            let at = tile(5, z);
            graph.at.entry(at).or_default().push(index);
            graph.edges.push(TransportEdge {
                takeoff: None,
                worn_all_req: vec![],
                forbidden_held: vec![],
                forbidden_worn: vec![],
                kind: TransportKind::Door,
                player_delta: None,
                at,
                to: tile(7, z),
                loc_id: 1530 + i32::try_from(index).unwrap(),
                option: 1,
                ticks: 1,
                dir: None,
                open_loc_id: None,
                skill_req: vec![],
                item_req: vec![],
                consumed_req: vec![],
                item_returns: vec![],
                quest_req: vec![],
                varp_req: vec![],
                worn_req: vec![],
                members_req: false,
                wildy_cap: None,
                quest_gates: Some(
                    QuestGates::new(vec![QuestGate::Window(windows[index].clone())]).unwrap(),
                ),
            });
        }
        let mut banks = vec![bank("first", 12, 2)];
        if second {
            banks.push(bank("second", 12, 12));
        }
        if public {
            banks.push(bank("public", 0, 15));
        }
        let stands = banks
            .iter()
            .map(|bank| nav_planner::pack::BankStand {
                name: "Bank booth".into(),
                tile: bank.tile,
                access: nav_planner::pack::BankAccess::Booth { op: 2 },
            })
            .collect();
        let (walk, blocked) = pack_walk(&flags);
        let world = Arc::new(NavWorld::from_parts(
            WorldCollision {
                origin: tile(0, 0),
                width: 16,
                height: 16,
                walk,
                blocked,
                flags: None,
            },
            graph,
            stands,
        ));
        let (mut slot, action) = native_pick_action(banks, tile(0, 2), None, false);
        let authority = action.authority();
        let script::native::HostEffect::BankPick(request) = action.effect else {
            panic!("real Select emits BankPick");
        };
        let stamp = EvidenceStamp {
            run: authority.run(),
            tick: 1,
            sequence: 1,
        };
        let state = WorldState::empty()
            .with_establishable(Arc::from(windows.clone()))
            .with_quest_evidence(QuestEvidence::new(
                Arc::new(GateEvidence {
                    stamp,
                    false_gate: false_first.then(|| QuestGate::Window(windows[0].clone())),
                }),
                stamp,
            ));
        let mut request = super::super::harness::request(
            &world,
            authority.request_id().get(),
            1,
            tile(0, 2),
            state,
            false,
            Some(NativeBankPickInput {
                request,
                authority,
                evidence: stamp,
            }),
        );
        let allow = script::native::PrereqAllow {
            dialogue: false,
            quest_start: true,
        };
        Arc::get_mut(&mut request)
            .unwrap()
            .native
            .as_mut()
            .unwrap()
            .prereq_allow = allow;
        let (input, preflights) = request.work_input(1, false, "test").unwrap();
        assert!(preflights.journal.is_some());
        let job = BankPickJob {
            generation: 1,
            request,
            deadline: None,
        };
        let mut worker = CooperativeBankPickJob::new(job.clone(), input, preflights);
        let cancellation = SharedCancellation::new();
        // Three clock reads fit inside the slice: both entry checkpoints
        // can progress, but a zero-unit cursor completion still yields in
        // Finish before publication, exposing the post-diagnosis deadline.
        let clock = CheckpointClock(Cell::new(Instant::now()));
        let mut signalled = false;
        for _ in 0..32_768 {
            let mut context = StepContext::new(
                &clock,
                SliceBudget::new(
                    NonZeroU32::new(if timeout_stage.is_some() { 1 } else { 64 }).unwrap(),
                    api::identity::Deadline::after(clock.now(), Duration::from_millis(10)),
                ),
                &cancellation,
            );
            if !signalled
                && worker.search_kind == Some(BankPickSearchKind::Journal)
                && timeout_stage == Some(worker.stage)
            {
                job.request.timeout_fallback.store(true, Ordering::Release);
                signalled = true;
            }
            match worker.step(&mut context) {
                StepOutcome::Yielded => {}
                StepOutcome::Completed(result) => {
                    assert_eq!(signalled, timeout_stage.is_some());
                    assert!(result.route.is_none(), "selection never arms a route");
                    let pending = job.pending_inline(
                        Scope::Slot(api::identity::SlotKey::from_incarnation(1).unwrap()),
                        result,
                    );
                    let super::super::HostPickReceipt::Bank(_, receipt) =
                        pending.pick_receipt.unwrap()
                    else {
                        panic!("a native bank pick publishes a bank receipt");
                    };
                    slot.stop();
                    return receipt.outcome;
                }
                StepOutcome::Failed(never) => match never {},
            }
        }
        panic!("tiny bank diagnosis did not complete within its bounded slices");
    }

    #[test]
    fn deadline_during_journal_search_preserves_genuine_no_path() {
        if !api::test_support::game_data_available() {
            return;
        }
        let outcome = pick_with_deadline(true, false, false, Some(BankPickStage::Search));
        assert!(matches!(outcome, BankPickOutcome::NoCandidate { detail }
            if detail.as_ref() == "bank selection failed: NoPath"));
    }

    #[test]
    fn deadline_after_journal_diagnosis_preserves_needs_step() {
        if !api::test_support::game_data_available() {
            return;
        }
        let outcome = pick_with_deadline(false, false, false, Some(BankPickStage::Finish));
        let BankPickOutcome::NeedsStep { gates, allow } = outcome else {
            panic!("a completed journal diagnosis must not become an air fallback");
        };
        assert_eq!(gates.len(), 1);
        assert_eq!(gates[0].truth, Truth::Unknown);
        assert!(!allow.dialogue && allow.quest_start);
    }

    #[test]
    fn deadline_after_journal_diagnosis_preserves_genuine_no_path() {
        if !api::test_support::game_data_available() {
            return;
        }
        let outcome = pick_with_deadline(true, false, false, Some(BankPickStage::Finish));
        assert!(matches!(outcome, BankPickOutcome::NoCandidate { detail }
            if detail.as_ref() == "bank selection failed: NoPath"));
    }

    #[test]
    fn unknown_bank_gate_requests_a_journal_with_original_grants() {
        if !api::test_support::game_data_available() {
            return;
        }
        let BankPickOutcome::NeedsStep { gates, allow } = pick(false, false, false) else {
            panic!("an unknown journal-establishable gate needs a read");
        };
        assert_eq!(gates.len(), 1);
        assert_eq!(gates[0].truth, Truth::Unknown);
        assert_eq!(gates[0].crossing.loc_id, 1530);
        assert!(!allow.dialogue && allow.quest_start);
    }

    #[test]
    fn proven_false_bank_gate_preserves_the_real_no_path_detail() {
        if !api::test_support::game_data_available() {
            return;
        }
        assert!(
            matches!(pick(true, false, false), BankPickOutcome::NoCandidate { detail }
        if detail.as_ref() == "bank selection failed: NoPath")
        );
    }

    #[test]
    fn a_false_candidate_does_not_hide_a_later_unknown_candidate() {
        if !api::test_support::game_data_available() {
            return;
        }
        let BankPickOutcome::NeedsStep { gates, .. } = pick(true, true, false) else {
            panic!("the unknown candidate remains diagnosable after a false candidate");
        };
        assert_eq!(gates.len(), 1);
        assert_eq!(gates[0].truth, Truth::Unknown);
        assert_eq!(gates[0].crossing.loc_id, 1531);
    }

    #[test]
    fn a_strictly_reachable_candidate_precedes_every_journal_diagnosis() {
        if !api::test_support::game_data_available() {
            return;
        }
        let BankPickOutcome::Selected(selected) = pick(false, false, true) else {
            panic!("a reachable public bank must not request a journal");
        };
        assert_eq!(selected.bank_index, 1);
        assert_eq!(selected.kind, NativePickKind::Reachable);
    }
}
