//! design-bank-snapshot §7 S5: the host BankBudget planner reads the
//! account's bank memory ([`nav_planner::bank_fetch::BankRows`]), not the open
//! bank. A closed bank with a `Session` memory still plans; a `Session`
//! shortage is `NoPath` in place; a `Hint` or never-observed `Unknown`
//! shortage costs exactly one verifying trip that the open bank settles.
use super::*;
use api::bank_memory::{BankMemory, Origin};
use nav_planner::bank_fetch::{nearest_bank_access, BankStep};
use nav_planner::transport::TransportGraphBuilder;
use parking_lot::RwLock;

const COINS: i32 = 995;
const KNIFE: i32 = 2;

fn origin_tile() -> Tile {
    Tile {
        x: 0,
        z: 0,
        level: 0,
    }
}

fn far_side() -> Tile {
    Tile {
        x: 4,
        z: 4,
        level: 0,
    }
}

fn fetch_on() -> FindOptions {
    FindOptions {
        allow_bank_fetch: true,
        ..FindOptions::default()
    }
}

/// The knife world's door gated on a `consumed_req` of `count` × `id`
/// instead of the worn knife (the Al Kharid toll's shape).
fn rebuild_first_edge(world: &mut NavWorld, edit: impl FnOnce(&mut TransportEdge)) {
    let mut edges = world
        .graph
        .edges()
        .map(|edge| edge.to_owned())
        .collect::<Vec<_>>();
    let teleports = world
        .graph
        .teleports()
        .map(|edge| edge.to_owned())
        .collect();
    edit(&mut edges[0]);
    let builder = TransportGraphBuilder {
        edges,
        teleports,
        ..Default::default()
    };
    world.graph = builder.build_indexed(&world.collision);
}

fn toll_world(id: i32, count: i32) -> NavWorld {
    let mut world = knife_nav_world(KNIFE);
    rebuild_first_edge(&mut world, |edge| {
        edge.worn_req.clear();
        edge.consumed_req = vec![(id, count)];
    });
    world
}

/// The bank fixture placed in the 5×5 test world at scene `(x, z)`, with
/// its bank (the knife × 20) open and loaded, or closed.
fn fixture(x: i32, z: i32, open: bool) -> (Client, GameSnapshot) {
    let mut client = bank_fetch_client();
    client.map_build_base_x = 0;
    client.map_build_base_z = 0;
    client.local_player = Some(client::dash3d::ClientPlayer::at(x, z));
    if !open {
        client.main_modal_id = -1;
    }
    let mut snapshot = GameSnapshot::new();
    snapshot.rebuild(&client);
    assert_eq!(snapshot.bank_loaded(), open, "fixture bank open={open}");
    if !open {
        assert!(snapshot.bank().is_empty(), "a closed bank posts no rows");
    }
    (client, snapshot)
}

/// What the slot's observer leaves after the fixture bank was open once:
/// a `Session` memory holding the knife × 20.
fn session_memory() -> BankMemory {
    let (_, open) = fixture(0, 0, true);
    let mut memory = BankMemory::default();
    memory.track(&open, 1);
    assert_eq!(memory.origin(), Origin::Session);
    assert_eq!(memory.rows(), &[(KNIFE, 20)]);
    memory
}

/// The same memory after a relog: `Hint`, rows kept (§1.4).
fn hint_memory() -> BankMemory {
    let mut memory = session_memory();
    memory.relogged();
    assert_eq!(memory.origin(), Origin::Hint);
    memory
}

fn session_steps(arms: &WalkArms, slot: &str) -> Option<Vec<BankStep>> {
    arms.lock().unwrap().get(slot).and_then(|arm| {
        arm.lock()
            .unwrap()
            .bank_fetch
            .as_ref()
            .map(|pending| pending.steps.iter().cloned().collect())
    })
}

fn access_walk(world: &NavWorld) -> BankStep {
    let access = nearest_bank_access(
        &world.collision,
        world.banks(),
        WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
    )
    .expect("the knife world has an access tile");
    BankStep::Walk {
        x: access.x,
        z: access.z,
        level: access.level,
    }
}

/// The `bank_session_and_direct_route_both_emit_replaced_once` shape with
/// the rows from a seeded `Session` memory and the fixture bank **closed**:
/// the manual WalkTo arms the knife trip without the bank being open.
#[test]
fn a_closed_bank_with_a_session_memory_plans_the_walk_to_session() {
    let world = knife_nav_world(KNIFE);
    let (_, closed) = fixture(0, 0, false);
    let state = WorldState::from_snapshot(&closed);
    let bank = BankRows::of(&session_memory());
    let arms: WalkArms = Arc::new(crate::SharedMutex::new(HashMap::new()));
    let route = arm_walk_on(
        &world,
        origin_tile(),
        far_side(),
        fetch_on(),
        &state,
        &bank,
        test_admission(),
        &arms,
        Some("alice"),
    )
    .expect("a Session memory holding the knife plans the trip with the bank shut")
    .route;
    assert_eq!(
        route.dest,
        WorldTile {
            x: 4,
            z: 4,
            level: 0
        }
    );
    assert_eq!(
        session_steps(&arms, "alice"),
        Some(vec![
            access_walk(&world),
            BankStep::Open,
            BankStep::Withdraw {
                id: KNIFE,
                count: 1
            },
            BankStep::Wear { id: KNIFE },
        ])
    );

    // The same closed bank with no memory cannot refute the knife: it plans
    // the one verifying trip.
    let arms: WalkArms = Arc::new(crate::SharedMutex::new(HashMap::new()));
    arm_walk_on(
        &world,
        origin_tile(),
        far_side(),
        fetch_on(),
        &state,
        &BankRows::default(),
        test_admission(),
        &arms,
        Some("alice"),
    )
    .expect("an Unknown memory plans the verifying trip");
    assert_eq!(
        session_steps(&arms, "alice"),
        Some(vec![
            access_walk(&world),
            BankStep::Open,
            BankStep::Withdraw {
                id: KNIFE,
                count: 1
            },
            BankStep::Wear { id: KNIFE },
        ])
    );
}

/// Manual WalkTo with fetch on over a 10-coin toll the memory lacks:
/// `Session` is `NoPath` in place with no session armed; an `Unknown` or a
/// `Hint` memory arms Walk/Open/Withdraw/Close, the open bank (which holds
/// no coins) refuses the Withdraw and the session aborts, and the next arm
/// on the now-`Session` rows is `NoPath` — one trip (H1).
#[test]
fn a_toll_the_memory_lacks_is_no_path_only_for_a_session_memory() {
    let world = toll_world(COINS, 10);
    let (_, closed) = fixture(0, 0, false);
    let state = WorldState::from_snapshot(&closed);
    let arm = |bank: &BankRows, arms: &WalkArms| {
        arm_walk_on(
            &world,
            origin_tile(),
            far_side(),
            fetch_on(),
            &state,
            bank,
            test_admission(),
            arms,
            Some("alice"),
        )
    };

    let arms: WalkArms = Arc::new(crate::SharedMutex::new(HashMap::new()));
    assert!(
        arm(&BankRows::of(&session_memory()), &arms).is_err(),
        "Session is NoPath"
    );
    assert_eq!(session_steps(&arms, "alice"), None, "no session armed");

    let walk = access_walk(&world);
    let trip = vec![
        walk.clone(),
        BankStep::Open,
        BankStep::Withdraw {
            id: COINS,
            count: 10,
        },
        BankStep::Close,
    ];
    let arms: WalkArms = Arc::new(crate::SharedMutex::new(HashMap::new()));
    arm(&BankRows::default(), &arms).expect("an Unknown shortage plans the verifying trip");
    assert_eq!(session_steps(&arms, "alice"), Some(trip.clone()));

    let mut memory = hint_memory();
    let arms: WalkArms = Arc::new(crate::SharedMutex::new(HashMap::new()));
    arm(&BankRows::of(&memory), &arms).expect("a Hint shortage plans the verifying trip");
    assert_eq!(session_steps(&arms, "alice"), Some(trip));

    // The player is at the access tile and the fixture bank is open without
    // coins. The same pump settles Walk/Open, then truthfully refuses Withdraw.
    let BankStep::Walk { x, z, level } = walk else {
        unreachable!()
    };
    let (mut client, open) = fixture(x, z, true);
    let entry = arms.lock().unwrap().get("alice").cloned().unwrap();
    let mut walk_arm = entry.lock().unwrap();
    assert!(
        !step_walk_arm_bank_fetch(
            &mut client,
            &open,
            &mut walk_arm,
            Some(&world),
            Some((x, z, level)),
            false,
        ),
        "the missing-coin refusal emits no effect"
    );
    assert!(
        walk_arm.bank_fetch.is_none(),
        "satisfied Walk/Open steps do not delay the truthful Withdraw refusal"
    );
    assert!(
        walk_arm.route.is_none(),
        "the refused Withdraw ends the session and its route"
    );
    drop(walk_arm);

    // That open bank is the observation: the memory is Session now.
    memory.track(&open, 2);
    assert_eq!(memory.origin(), Origin::Session);
    let arms: WalkArms = Arc::new(crate::SharedMutex::new(HashMap::new()));
    assert!(
        arm(&BankRows::of(&memory), &arms).is_err(),
        "the next arm is NoPath"
    );
    assert_eq!(session_steps(&arms, "alice"), None);
}

/// A `Hint` overlay plans a whole-stack `Withdraw` (the overlaid row is
/// exactly the shortage). The open bank holds more, so one production pump
/// drains the satisfied Walk/Open steps, rewrites Withdraw, and sends one
/// Withdraw-X effect.
#[test]
fn a_hint_whole_stack_withdraw_settles_through_withdraw_x() {
    let world = toll_world(KNIFE, 7);
    let (_, closed) = fixture(0, 0, false);
    let state = WorldState::from_snapshot(&closed);
    let mut hint = BankRows::of(&hint_memory());
    hint.rows.clear();
    let arms: WalkArms = Arc::new(crate::SharedMutex::new(HashMap::new()));
    arm_walk_on(
        &world,
        origin_tile(),
        far_side(),
        fetch_on(),
        &state,
        &hint,
        test_admission(),
        &arms,
        Some("alice"),
    )
    .expect("the Hint overlay plans the trip");
    let walk = access_walk(&world);
    assert_eq!(
        session_steps(&arms, "alice"),
        Some(vec![
            walk.clone(),
            BankStep::Open,
            BankStep::Withdraw {
                id: KNIFE,
                count: 7
            },
            BankStep::Close,
        ])
    );
    let BankStep::Walk { x, z, level } = walk else {
        unreachable!()
    };
    let (mut client, open) = fixture(x, z, true);
    let entry = arms.lock().unwrap().get("alice").cloned().unwrap();
    let mut walk_arm = entry.lock().unwrap();
    let here = Some((x, z, level));
    let out_before = client.out.pos;
    assert!(
        step_walk_arm_bank_fetch(&mut client, &open, &mut walk_arm, Some(&world), here, false),
        "satisfied Walk/Open steps and the Withdraw-X rewrite drain to one send"
    );
    let out_after = client.out.pos;
    assert!(out_after > out_before, "the Withdraw-X effect was emitted");
    let pending = walk_arm
        .bank_fetch
        .as_ref()
        .expect("the amount remains pending");
    assert_eq!(
        pending.steps.iter().cloned().collect::<Vec<_>>(),
        vec![
            BankStep::WithdrawX { id: KNIFE },
            BankStep::WithdrawXAmount {
                id: KNIFE,
                count: 7
            },
            BankStep::Close,
        ],
        "the pump stops at the first emitted effect"
    );
    assert!(
        pending.progress.flight.as_ref().is_some_and(|flight| {
            matches!(
                &flight.target,
                FlightTarget::Obj { id, .. } if *id == KNIFE
            )
        }),
        "the in-flight acknowledgement remains correlated to the requested obj"
    );
    assert!(
        !step_walk_arm_bank_fetch(&mut client, &open, &mut walk_arm, Some(&world), here, false),
        "an unchanged snapshot does not acknowledge or resend Withdraw-X"
    );
    assert_eq!(
        client.out.pos, out_after,
        "the pending effect is not duplicated on the same snapshot"
    );
}

/// A script walk (`Walk` interact) with fetch on reads the slot's memory:
/// a `Session` memory plans through a closed bank.
#[test]
fn a_script_walk_plans_from_the_slot_memory_with_the_bank_closed() {
    let world = Some(Arc::new(knife_nav_world(KNIFE)));
    let (mut client, closed) = fixture(0, 0, false);
    let state = WorldState::from_snapshot(&closed);
    let memory = RwLock::new(session_memory());
    let (navs, _) = empty_nav();
    bind_test_route_scope(&navs, "alice");
    let walk: script::interact::InteractReq = serde_json::from_value(serde_json::json!({
        "op": "walk",
        "x": 4,
        "z": 4,
        "level": 0,
        "allow_bank_fetch": true,
        "request_id": 41,
    }))
    .expect("walk request decodes");
    assert!(dispatch_script_interact_cached(
        &mut client,
        &closed,
        None,
        Some((0, 0, 0)),
        crate::script_runtime::CachedSlot {
            navs: &navs,
            world: &world,
            state: Some(state),
            bank: Some(&memory),
            name: "alice",
            cache: None,
            obj_names_arc: None,
        },
        [walk],
    ));
    assert!(
        wait_until(2_000, || {
            crate::script_runtime::pump_route_work(&navs, "alice");
            navs.lock()
                .unwrap()
                .get("alice")
                .is_some_and(|bot| bot.bank_fetch.is_some())
        }),
        "the script walk latched a BankBudget session from the memory"
    );
    let steps: Vec<BankStep> = navs.lock().unwrap()["alice"]
        .bank_fetch
        .as_ref()
        .map(|pending| pending.steps.iter().cloned().collect())
        .unwrap();
    assert!(steps.contains(&BankStep::Withdraw {
        id: KNIFE,
        count: 1
    }));
}

/// `route_inspect_bank_planned` (§5): a compat inspect with the bank closed
/// plans the bank session from a known memory, and the one verifying trip
/// from an `Unknown` one.
#[test]
fn a_compat_inspect_with_a_closed_bank_is_bank_planned() {
    let world = Some(Arc::new(knife_nav_world(KNIFE)));
    let (mut client, closed) = fixture(0, 0, false);
    let state = WorldState::from_snapshot(&closed);
    let (navs, _) = empty_nav();
    let inspect = |client: &mut Client, memory: &RwLock<BankMemory>, request_id: u64| {
        let request: script::interact::InteractReq = serde_json::from_value(serde_json::json!({
            "op": "inspect-route",
            "x": 4,
            "z": 4,
            "level": 0,
            "from_x": 0,
            "from_z": 0,
            "from_level": 0,
            "allow_bank_fetch": true,
            "request_id": request_id,
        }))
        .expect("inspect request decodes");
        #[cfg(feature = "js")]
        let reqs =
            script_js::wire::decode_interact_batch(&script_js::wire::encode_interact_batch(&[
                request,
            ]))
            .expect("inspect wire decodes");
        #[cfg(not(feature = "js"))]
        let reqs = [request];
        dispatch_script_interact_cached(
            client,
            &closed,
            None,
            Some((0, 0, 0)),
            crate::script_runtime::CachedSlot {
                navs: &navs,
                world: &world,
                state: Some(state.clone()),
                bank: Some(memory),
                name: "alice",
                cache: None,
                obj_names_arc: None,
            },
            reqs,
        );
        let start = Instant::now();
        loop {
            crate::script_runtime::poll_inspection_for_test(&navs, "alice");
            let term = navs.lock().unwrap().get("alice").and_then(|bot| {
                [bot.inspect.latest.as_ref(), bot.inspect.prev.as_ref()]
                    .into_iter()
                    .flatten()
                    .find(|term| term.request_id == request_id)
                    .cloned()
            });
            if let Some(term) = term {
                return term;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "inspect {request_id} did not publish"
            );
            std::thread::yield_now();
        }
    };
    let unknown = inspect(&mut client, &RwLock::new(BankMemory::default()), 501);
    assert!(unknown.ok, "{}", unknown.reason);
    assert!(
        unknown.bank_planned,
        "an Unknown memory plans the one verifying trip"
    );
    let known = inspect(&mut client, &RwLock::new(session_memory()), 502);
    assert!(known.ok, "{}", known.reason);
    assert!(
        known.bank_planned,
        "the closed bank's memory plans the session"
    );
}

#[cfg(feature = "js")]
/// D6 pin: compat `Bank.*` and `Inventory.count` read the posted open bank
/// and pack only. With the fixture bank open they see the knives; with it
/// closed they answer empty/0 although the slot's memory (passed to the
/// observer) is `Session` and holds them.
#[test]
fn compat_bank_reads_stay_open_bank_only_with_a_known_memory() {
    const SRC: &str = r#"
import { Bank } from '../../api/bank/Bank.js';
import { Inventory } from '../../api/inventory/Inventory.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            items: Bank.items().length,
            count: Bank.count('Knife'),
            by_id: Bank.countById(2),
            held: Inventory.count('Knife'),
            empty_name_is_positive_zero: Object.is(Bank.count('Absent'), 0),
            empty_id_is_positive_zero: Object.is(Bank.countById(999), 0),
        };
    }
}
"#;
    let memory = RwLock::new(session_memory());
    let observe = |open: bool| {
        let scripts: ScriptWall = Arc::new(Mutex::new(HashMap::new()));
        script_slot_or_insert(&scripts, "alice")
            .lock()
            .unwrap()
            .start_load_with_loadouts_settled(
                SRC.into(),
                script_js::LoadShape::CompatClass,
                vec![],
                &[],
            )
            .expect("the compat isolate starts");
        let cheats = Arc::new(Mutex::new(HashMap::new()));
        let (navs, _) = empty_nav();
        let (mut client, snapshot) = fixture(0, 0, open);
        for tick in 1..=20 {
            script_observe_cached_with_channels(
                &mut client,
                Some(&snapshot),
                ObserveInputs {
                    name: "alice",
                    up: true,
                    tick_edge: true,
                    wait_families_dirty: false,
                    tick,
                    here: Some((0, 0, 0)),
                    inv: None,
                    state: Some(Arc::new(WorldState::from_snapshot(&snapshot))),
                    bank_memory: Some(&memory),
                    npc_boxes: None,
                    obj_names: None,
                    scripts: &scripts,
                    cheats: &cheats,
                    navs: &navs,
                    world: &None,
                    hold: false,
                    guardian_hold: false,
                    ours: false,
                    guardian_active_event: None,
                    canlight: None,
                    slot_input: None,
                    cache: None,
                    obj_names_arc: None,
                    channels: None,
                    channel_world: crate::script_channels::BrokerWorld::Unavailable,
                    run_policy: None,
                    debug_replies: None,
                    service_arm: None,
                    statuses: None,
                },
            );
            let probe = script_slot(&scripts, "alice")
                .unwrap()
                .lock()
                .unwrap()
                .probe("globalThis.__probe ?? null")
                .expect("probe");
            if !probe.is_null() {
                return probe;
            }
        }
        panic!("the compat loop never ran (open={open})");
    };
    let open = observe(true);
    assert_eq!(
        open,
        serde_json::json!({
            "items": 1, "count": 20, "by_id": 20, "held": 0,
            "empty_name_is_positive_zero": true, "empty_id_is_positive_zero": true,
        }),
        "control: the open bank is read"
    );
    let closed = observe(false);
    assert_eq!(
        closed,
        serde_json::json!({
            "items": 0, "count": 0, "by_id": 0, "held": 0,
            "empty_name_is_positive_zero": true, "empty_id_is_positive_zero": true,
        }),
        "a closed bank reads empty whatever the memory holds"
    );
}

/// A trip planned from the memory can leave the player at a bank away from
/// the arm-time origin: when the session clears there, the post-session
/// route is found again from where the player stands, under the live state;
/// with no route from there, the walk ends instead of aiming off-scene.
#[test]
fn the_post_session_route_resumes_from_the_bank() {
    let walk = access_walk(&knife_nav_world(KNIFE));
    let BankStep::Walk { x, z, level } = walk else {
        unreachable!()
    };
    let at_bank = WorldTile { x, z, level };
    // The fixture pack carries 3 bones (obj 1); the door takes `need`.
    for (need, routable) in [(3, true), (5, false)] {
        let world = toll_world(1, need);
        let (mut client, closed) = fixture(x, z, false);
        let origin = WorldTile {
            x: 0,
            z: 0,
            level: 0,
        };
        let dest = WorldTile {
            x: 4,
            z: 4,
            level: 0,
        };
        let planned_state = WorldState {
            inv: HashMap::from([(1, need)]),
            ..WorldState::default()
        };
        let final_route = find_with(
            &world.collision,
            &world.graph,
            origin,
            dest,
            FindOptions::default(),
            &planned_state,
        )
        .expect("the planned post state crosses");
        let final_route = Arc::new(final_route);
        let mut bot = NavBot {
            route: Some(Arc::clone(&final_route)),
            bank_fetch: Some(PendingBankFetch {
                steps: std::collections::VecDeque::from([BankStep::Close]),
                dest,
                opts: FindOptions::default(),
                final_route: crate::walk_plan::RoutePath::legacy(Arc::clone(&final_route)),
                avoid: Vec::new(),
                progress: Default::default(),
            }),
            ..Default::default()
        };
        step_bank_fetch_on_bot(
            &mut client,
            &closed,
            &mut bot,
            Some(&world),
            Some((x, z, level)),
            false,
        );
        assert!(
            bot.bank_fetch.is_none(),
            "Close landed: the session cleared"
        );
        if routable {
            let route = bot.route.expect("the route resumes from the bank");
            assert_eq!(route.dest, dest);
            match route.legs.first() {
                Some(nav_planner::router::Leg::Walk { tiles }) => {
                    assert_eq!(tiles.first(), Some(&at_bank))
                }
                other => panic!("the resumed route starts with a walk: {other:?}"),
            }
        } else {
            assert!(
                bot.route.is_none(),
                "no route from the bank under the live state: the walk ends"
            );
        }
    }
}

/// The toll world with its far corner `(4, 4)` solid: a radius walk there
/// uses the production route job's unmodeled-solid stand search, and an Area
/// walk searches every standable tile around it at once.
fn solid_toll_world() -> NavWorld {
    let mut world = knife_nav_world_with_target(KNIFE, true);
    rebuild_first_edge(&mut world, |edge| {
        edge.worn_req.clear();
        edge.consumed_req = vec![(COINS, 10)];
    });
    world
}

/// The closed fixture bank at the origin, with the client's own `(4, 4)`
/// solid as the world's is.
fn solid_fixture() -> (Client, GameSnapshot) {
    let (mut client, _) = fixture(0, 0, false);
    client.collision[0].flags[4][4] |= client::dash3d::CollisionFlag::SQ_BLOCKED;
    let mut snapshot = GameSnapshot::new();
    snapshot.rebuild(&client);
    (client, snapshot)
}

/// The one verifying trip for the 10-coin toll.
fn toll_trip(world: &NavWorld) -> Vec<BankStep> {
    vec![
        access_walk(world),
        BankStep::Open,
        BankStep::Withdraw {
            id: COINS,
            count: 10,
        },
        BankStep::Close,
    ]
}

/// H1 (REVIEW-BANK-SNAPSHOT-S5): the solid-radius and Area goal searches
/// read a `Hint` as advisory, as the exact walk does. With the bank closed
/// and a hint that holds no coins or too few, every goal around the solid
/// `(4, 4)` is behind the 10-coin toll; the goal-set diagnosis is overlaid
/// on the hint, so the search reaches a goal and plans the one verifying
/// trip, and the post-session route goes to that goal. A never-observed
/// `Unknown` memory (no rows) plans the same trip. The same rows as a
/// `Session` memory stay `NoPath` in place.
fn assert_one_trip_unless_session(arrival: nav_planner::arrival::ArrivalKind) {
    let world = Arc::new(solid_toll_world());
    let (_, closed) = solid_fixture();
    let state = WorldState::from_snapshot(&closed);
    let request = |bank_origin, rows: &[(i32, i32)]| ScriptRouteRequest {
        candidate_goals: None,
        admission: test_admission(),
        generation: 1,
        request_id: 1,
        world: Arc::clone(&world),
        from: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        to: WorldTile {
            x: 4,
            z: 4,
            level: 0,
        },
        radius: 1,
        loc_id: None,
        arrival,
        opts: fetch_on(),
        state: Some(Arc::new(state.clone())),
        prereq_catalog: None,
        bank_origin,
        bank: rows.to_vec(),
        live_geometry: None,
        exclusions: None,
        compat_tile_intent: false,
        completion: Default::default(),
    };
    let assert_trip = |outcome: RouteOutcome, targets: &[WorldTile], label: &str| {
        let RouteOutcome::BankSession { pending, route } = outcome else {
            panic!("{label}: no verifying trip");
        };
        assert_eq!(
            pending.steps.iter().cloned().collect::<Vec<_>>(),
            toll_trip(&world),
            "{label}"
        );
        assert!(targets.contains(&pending.dest), "{:?}", pending.dest);
        assert_eq!(pending.final_route.destination(), pending.dest);
        let BankStep::Walk { x, z, level } = access_walk(&world) else {
            panic!("the toll trip starts with a walk to bank access");
        };
        assert_eq!(
            route.dest,
            WorldTile { x, z, level },
            "production publishes the bank-access route before the final route"
        );
    };
    for rows in [&[][..], &[(KNIFE, 20)][..], &[(COINS, 3)][..]] {
        let (outcome, targets) = request(Origin::Hint, rows).drive_route_job_for_test();
        assert_trip(
            outcome,
            &targets,
            &format!("{arrival:?} with Hint rows {rows:?}"),
        );
        assert!(
            matches!(
                request(Origin::Session, rows).drive_route_job_for_test().0,
                RouteOutcome::NoPath
            ),
            "{arrival:?} with Session rows {rows:?} is NoPath in place"
        );
    }
    let (outcome, targets) = request(Origin::Unknown, &[]).drive_route_job_for_test();
    assert_trip(
        outcome,
        &targets,
        &format!("{arrival:?} with an Unknown bank"),
    );
}

#[test]
fn a_solid_radius_walk_plans_the_trip_a_hint_or_unknown_bank_lacks_the_toll_for() {
    assert_one_trip_unless_session(nav_planner::arrival::ArrivalKind::Reach);
}

#[test]
fn an_area_walk_plans_the_trip_a_hint_or_unknown_bank_lacks_the_toll_for() {
    assert_one_trip_unless_session(nav_planner::arrival::ArrivalKind::Area);
}

/// The enabled compat dispatch (`walk-near`, radius 1, fetch on) to a solid
/// tile with the bank closed: a `Hint` memory without coins and no memory
/// at all latch the one verifying trip; a `Session` memory without coins
/// ends the walk failed, with no session.
#[test]
fn a_compat_walk_near_a_solid_tile_plans_the_verifying_trip_with_the_bank_closed() {
    let world = Some(Arc::new(solid_toll_world()));
    let (mut client, closed) = solid_fixture();
    let state = WorldState::from_snapshot(&closed);
    let mut walk = |memory: Option<&RwLock<BankMemory>>| {
        let (navs, _) = empty_nav();
        bind_test_route_scope(&navs, "alice");
        assert!(dispatch_script_interact_cached(
            &mut client,
            &closed,
            None,
            Some((0, 0, 0)),
            crate::script_runtime::CachedSlot {
                navs: &navs,
                world: &world,
                state: Some(state.clone()),
                bank: memory,
                name: "alice",
                cache: None,
                obj_names_arc: None,
            },
            [script::interact::InteractReq::WalkNear {
                x: 4,
                z: 4,
                level: 0,
                radius: 1,
                compat_tile_intent: false,
                allow_teleports: false,
                allow_wilderness: false,
                allow_bank_fetch: true,
                allow_prereq_dialogue: None,
                allow_quest_start: None,
                request_id: 43,
                track_door_crossing: false,
                avoid: Vec::new(),
                cross: Vec::new(),
            }],
        ));
        assert!(
            wait_for_route_work(&navs, "alice", |bot| {
                !bot.route_work_pending() && (bot.bank_fetch.is_some() || bot.walk_outcome_failed)
            }),
            "route work did not settle"
        );
        let navs = navs.lock().unwrap();
        let bot = &navs["alice"];
        (
            bot.bank_fetch
                .as_ref()
                .map(|pending| pending.steps.iter().cloned().collect::<Vec<_>>()),
            bot.walk_outcome_failed,
        )
    };
    let hint = RwLock::new(hint_memory());
    assert_eq!(
        walk(Some(&hint)),
        (Some(toll_trip(world.as_ref().unwrap())), false),
        "a Hint without coins plans the one trip"
    );
    let session = RwLock::new(session_memory());
    assert_eq!(
        walk(Some(&session)),
        (None, true),
        "Session is NoPath in place"
    );
    assert_eq!(
        walk(None),
        (Some(toll_trip(world.as_ref().unwrap())), false),
        "an Unknown bank plans the one trip"
    );
}

/// S2b's manual WalkTo admission as the routing tests use it (no zones).
fn test_admission() -> crate::admission::Admission {
    crate::admission::Admission::manual(
        crate::WalkGlobals::default().manual_decision(false),
        Default::default(),
        0,
    )
}
