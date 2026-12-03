use super::*;
use crate::traveller::OperateNotAllowedReason;
use api::snapshot::{LocLayer, WorldTile};
use nav_planner::router::{find_with, FindOptions, Leg, Route};
use nav_planner::test_support::state_route::closed_passage_world;
use nav_planner::transport::{
    Condition, EdgeExtra, Observed, OperateAction, Probe, SlotContent, StateTerm, StateValue,
    StateVar, StateVarId, UnknownWhy,
};
use nav_planner::{producer, WorldState};
use std::sync::Arc;

#[path = "route_parity_tests.rs"]
mod route_parity_tests;

const STAND: WorldTile = WorldTile {
    x: 3200,
    z: 3200,
    level: 0,
};
const ORIGIN: WorldTile = WorldTile {
    x: 3199,
    z: 3200,
    level: 0,
};
const LEVER: WorldTile = WorldTile {
    x: 3201,
    z: 3200,
    level: 0,
};
const GATE: WorldTile = WorldTile {
    x: 3202,
    z: 3200,
    level: 0,
};
const P1: WorldTile = WorldTile {
    x: 3203,
    z: 3200,
    level: 0,
};
const LANDING: WorldTile = WorldTile {
    x: 3204,
    z: 3200,
    level: 0,
};
const LEVER_ID: i32 = 33;
const CLOSED_ID: i32 = 37;
const OPEN_ID: i32 = 38;

fn probe(tile: WorldTile, content: SlotContent) -> Probe {
    Probe {
        tile,
        layer: LocLayer::Wall,
        content,
    }
}

fn state_value(probe: Probe) -> StateValue {
    StateValue {
        probes: vec![probe].into_boxed_slice(),
    }
}

fn state_var(tile: WorldTile, closed_id: i32, open_id: i32) -> Arc<StateVar> {
    Arc::new(StateVar {
        values: vec![
            state_value(probe(tile, SlotContent::Loc(closed_id))),
            state_value(probe(tile, SlotContent::Loc(open_id))),
        ]
        .into_boxed_slice(),
    })
}

fn operate_action(spec: Arc<StateVar>) -> OperateAction {
    OperateAction {
        loc_id: LEVER_ID,
        option: 1,
        at: LEVER,
        layer: LocLayer::Wall,
        stand: STAND,
        ticks: 1,
        var: StateVarId(0),
        spec,
        from: 0,
        to: 1,
        life: 500,
    }
}

fn operate_route(action: OperateAction) -> Route {
    Route {
        legs: vec![Leg::Operate {
            action: Box::new(action),
        }],
        dest: STAND,
        ticks: 1.0,
    }
}

fn mark(
    snapshot: &mut GameSnapshot,
    replay_complete: &[WorldTile],
    unsettled: &[(WorldTile, LocLayer)],
) {
    snapshot.seed_loc_observation(replay_complete, unsettled);
}

fn fixture(
    gate_id: Option<i32>,
    lever_id: Option<i32>,
    player: (i32, i32),
) -> (Client, GameSnapshot) {
    let mut client = scene_client();
    if let Some(id) = gate_id {
        plant_loc(&mut client, id, "Gate", "Open", 2, 0);
    }
    if let Some(id) = lever_id {
        plant_loc(&mut client, id, "Lever", "Pull", 1, 0);
    }
    let snapshot = snap_at(&mut client, player.0, player.1);
    (client, snapshot)
}

fn blocked_why(outcome: TravelOutcome) -> BlockedWhy {
    let TravelOutcome::Blocked { why, .. } = outcome else {
        panic!("expected a typed block, got {outcome:?}");
    };
    why
}

fn conditioned_crossing(spec: Arc<StateVar>, walk_through: bool) -> TransportEdge {
    let mut edge = door_edge();
    edge.at = GATE;
    edge.to = LANDING;
    edge.takeoff = Some(STAND);
    edge.loc_id = CLOSED_ID;
    edge.dir = Some(DoorDir::E);
    edge.extra = Some(Box::new(EdgeExtra {
        conditions: vec![Condition::State(StateTerm {
            var: StateVarId(7),
            want: 1,
            spec,
        })],
        walk_through,
        sequence: None,
    }));
    edge
}

fn crossing_route(edge: TransportEdge) -> Route {
    Route {
        dest: edge.to,
        legs: vec![Leg::Transport {
            edge: Box::new(edge),
        }],
        ticks: 2.0,
    }
}

fn crossing_outcome(
    traveller: &mut Traveller,
    recorder: &mut FollowRec,
    snapshot: &GameSnapshot,
    route: &Route,
    options: &mut TravelOptions<'_>,
) -> Option<TravelOutcome> {
    traveller.follow(recorder, snapshot, route.clone(), options)
}

fn crossing_recorder() -> FollowRec {
    FollowRec {
        route: Some((0, 0)),
        ..FollowRec::default()
    }
}

#[test]
fn crossing_open_state_walks_through_without_an_interaction() {
    let mut client = scene_client();
    plant_loc(&mut client, OPEN_ID, "Open gate", "Close", 2, 0);
    let mut snapshot = snap_at(&mut client, 0, 0);
    mark(&mut snapshot, &[GATE], &[]);
    let route = crossing_route(conditioned_crossing(
        state_var(GATE, CLOSED_ID, OPEN_ID),
        true,
    ));
    let mut traveller = Traveller::new();
    let mut recorder = crossing_recorder();
    let mut options = TravelOptions::default();

    assert!(crossing_outcome(
        &mut traveller,
        &mut recorder,
        &snapshot,
        &route,
        &mut options
    )
    .is_none());
    assert_eq!(recorder.loc_ops, 0);
    assert_eq!(recorder.walked, vec![(4, 0)]);
}

#[test]
fn crossing_closed_state_blocks_before_any_send() {
    let mut client = scene_client();
    plant_loc(&mut client, CLOSED_ID, "Closed gate", "Open", 2, 0);
    let mut snapshot = snap_at(&mut client, 0, 0);
    mark(&mut snapshot, &[GATE], &[]);
    let route = crossing_route(conditioned_crossing(
        state_var(GATE, CLOSED_ID, OPEN_ID),
        true,
    ));
    let mut traveller = Traveller::new();
    let mut recorder = crossing_recorder();
    let mut options = TravelOptions::default();

    assert!(matches!(
        crossing_outcome(
            &mut traveller,
            &mut recorder,
            &snapshot,
            &route,
            &mut options
        ),
        Some(TravelOutcome::Blocked {
            why: BlockedWhy::StateConditionUnmet {
                var: StateVarId(7),
                observed: Observed::Value(0),
            },
            ..
        })
    ));
    assert!(recorder.walked.is_empty());
    assert_eq!(recorder.loc_ops, 0);
}

#[test]
fn crossing_unknown_waits_then_walks_when_open_is_observed() {
    let mut client = scene_client();
    plant_loc(&mut client, OPEN_ID, "Open gate", "Close", 2, 0);
    let mut snapshot = snap_at(&mut client, 0, 0);
    let route = crossing_route(conditioned_crossing(
        state_var(GATE, CLOSED_ID, OPEN_ID),
        true,
    ));
    let mut traveller = Traveller::new();
    let mut recorder = crossing_recorder();
    let mut options = TravelOptions {
        budget_ticks_per_hop: 3,
        ..TravelOptions::default()
    };

    assert!(crossing_outcome(
        &mut traveller,
        &mut recorder,
        &snapshot,
        &route,
        &mut options
    )
    .is_none());
    assert!(recorder.walked.is_empty());
    assert_eq!(recorder.loc_ops, 0);

    advance(&mut snapshot);
    mark(&mut snapshot, &[GATE], &[]);
    assert!(crossing_outcome(
        &mut traveller,
        &mut recorder,
        &snapshot,
        &route,
        &mut options
    )
    .is_none());
    assert_eq!(recorder.walked, vec![(4, 0)]);
    assert_eq!(recorder.loc_ops, 0);
}

#[test]
fn crossing_unknown_ends_at_budget_with_observed_reason() {
    let mut client = scene_client();
    plant_loc(&mut client, OPEN_ID, "Open gate", "Close", 2, 0);
    let mut snapshot = snap_at(&mut client, 0, 0);
    let route = crossing_route(conditioned_crossing(
        state_var(GATE, CLOSED_ID, OPEN_ID),
        true,
    ));
    let mut traveller = Traveller::new();
    let mut recorder = crossing_recorder();
    let mut options = TravelOptions {
        budget_ticks_per_hop: 2,
        ..TravelOptions::default()
    };

    assert!(crossing_outcome(
        &mut traveller,
        &mut recorder,
        &snapshot,
        &route,
        &mut options
    )
    .is_none());
    advance(&mut snapshot);
    assert!(crossing_outcome(
        &mut traveller,
        &mut recorder,
        &snapshot,
        &route,
        &mut options
    )
    .is_none());
    advance(&mut snapshot);
    assert!(matches!(
        crossing_outcome(
            &mut traveller,
            &mut recorder,
            &snapshot,
            &route,
            &mut options
        ),
        Some(TravelOutcome::Blocked {
            why: BlockedWhy::StateConditionUnmet {
                var: StateVarId(7),
                observed: Observed::Unknown(UnknownWhy::ReplayIncomplete),
            },
            ..
        })
    ));
    assert!(recorder.walked.is_empty());
    assert_eq!(recorder.loc_ops, 0);
}

fn clear_loc(client: &mut Client, tile: WorldTile) {
    client.world.del_wall(0, tile.x - STAND.x, tile.z - STAND.z);
}

#[test]
fn expiry_during_sequence_walk_blocks_and_replans_from_observed_tile() {
    let spec = Arc::new(StateVar {
        values: Box::new([
            StateValue {
                probes: Box::new([
                    probe(P1, SlotContent::Loc(CLOSED_ID)),
                    probe(LANDING, SlotContent::Empty),
                ]),
            },
            StateValue {
                probes: Box::new([
                    probe(P1, SlotContent::Empty),
                    probe(LANDING, SlotContent::Loc(OPEN_ID)),
                ]),
            },
        ]),
    });
    let mut client = scene_client();
    plant_loc(
        &mut client,
        CLOSED_ID,
        "Closed gate",
        "Open",
        P1.x - STAND.x,
        0,
    );
    plant_loc(&mut client, LEVER_ID, "Lever", "Pull", LEVER.x - STAND.x, 0);
    let mut snapshot = snap_at(&mut client, 0, 0);
    mark(&mut snapshot, &[P1, LANDING, LEVER], &[]);
    assert_eq!(
        spec.observe(&snapshot),
        Observed::Value(0),
        "the fixture must begin with a replay-complete closed state"
    );
    assert_eq!(snapshot.tile(), Some((STAND.x, STAND.z, STAND.level)));
    assert!(matches!(
        probe(LEVER, SlotContent::Loc(LEVER_ID)).observe(&snapshot),
        nav_planner::transport::ProbeSeen::Holds
    ));

    let world = closed_passage_world(
        operate_action(Arc::clone(&spec)),
        conditioned_crossing(Arc::clone(&spec), true),
        Box::new([STAND, LEVER, GATE, P1]),
    );
    let lease = producer::lease(&world).expect("closed-passage lease");
    let state = WorldState::empty().with_loc_state(&lease, &snapshot);
    let route = find_with(
        &world.collision,
        &world.graph,
        STAND,
        LANDING,
        FindOptions::default(),
        &state,
    )
    .expect("closed observation uses the lever sequence");
    assert!(
        route
            .legs
            .iter()
            .any(|leg| matches!(leg, Leg::Operate { .. })),
        "the planned route must operate the lever"
    );

    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let mut options = TravelOptions {
        close_enough: 0,
        ..TravelOptions::default()
    };
    let mut at = STAND;
    let mut next_steps = std::collections::VecDeque::new();
    let mut expired = false;
    let mut terminal = None;

    for _ in 0..16 {
        if at == GATE && !expired {
            mark(&mut snapshot, &[P1, LANDING, LEVER], &[]);
            assert_eq!(
                spec.observe(&snapshot),
                Observed::Value(1),
                "the leaf is present and the gate is open while the walker is at the gate"
            );
            clear_loc(&mut client, LANDING);
            plant_loc(
                &mut client,
                CLOSED_ID,
                "Closed gate",
                "Open",
                P1.x - STAND.x,
                0,
            );
            bump_rebuild(&mut client, &mut snapshot);
            mark(&mut snapshot, &[P1, LANDING, LEVER], &[]);
            assert_eq!(
                spec.observe(&snapshot),
                Observed::Value(0),
                "expiry removes the leaf and restores the closed gate"
            );
            expired = true;
        }

        mark(&mut snapshot, &[P1, LANDING, LEVER], &[]);
        if recorder.loc_ops > 0 && !expired {
            assert_eq!(
                probe(P1, SlotContent::Empty).observe(&snapshot),
                nav_planner::transport::ProbeSeen::Holds,
                "the closed leaf must be absent after operation"
            );
            assert_eq!(
                probe(LANDING, SlotContent::Loc(OPEN_ID)).observe(&snapshot),
                nav_planner::transport::ProbeSeen::Holds,
                "the open leaf must be present after operation"
            );
            assert_eq!(
                spec.observe(&snapshot),
                Observed::Value(1),
                "the lever must make the replayed gate open before expiry"
            );
        }
        recorder.route = Some((at.x - STAND.x, at.z - STAND.z));
        let (loc_ops, walked) = (recorder.loc_ops, recorder.walked.len());
        let outcome = traveller.follow(&mut recorder, &snapshot, route.clone(), &mut options);
        match (recorder.loc_ops - loc_ops, &recorder.walked[walked..]) {
            (1, []) => {
                assert!(!expired, "expiry must not cause a second lever operation");
                clear_loc(&mut client, P1);
                plant_loc(
                    &mut client,
                    OPEN_ID,
                    "Open leaf",
                    "Close",
                    LANDING.x - STAND.x,
                    0,
                );
            }
            (0, &[(x, z)]) => {
                let target_x = STAND.x + x;
                let target_z = STAND.z + z;
                let sign = (target_x - at.x).signum();
                assert_ne!(sign, 0, "walk send must advance along the passage");
                next_steps.clear();
                for dx in 1..=(target_x - at.x).abs() {
                    next_steps.push_back(WorldTile {
                        x: at.x + dx * sign,
                        z: target_z,
                        level: 0,
                    });
                }
            }
            (0, []) => {}
            sends => panic!("unexpected sends within one poll: {sends:?}"),
        }
        if let Some(outcome) = outcome {
            terminal = Some(outcome);
            break;
        }
        at = next_steps.pop_front().unwrap_or(at);
        plant_player(&mut client, at.x - STAND.x, at.z - STAND.z);
        bump_rebuild(&mut client, &mut snapshot);
    }

    assert!(
        expired,
        "the gate must expire while the walker is en route; at={at:?}, next_steps={next_steps:?}, terminal={terminal:?}, walks={:?}",
        recorder.walked
    );
    let outcome = terminal.expect("the expired crossing must end the run");
    assert!(
        matches!(
            outcome,
            TravelOutcome::Blocked {
                why: BlockedWhy::StateConditionUnmet {
                    var: StateVarId(0),
                    observed: Observed::Value(0),
                },
                ..
            }
        ),
        "unexpected expiry outcome: {outcome:?}"
    );
    assert_eq!(recorder.loc_ops, 1, "expiry must not resend the lever");
    assert_eq!(
        recorder.walked,
        vec![(P1.x - STAND.x, 0)],
        "the baked approach reaches its takeoff, but no walk-through send reaches the landing"
    );

    let fresh_state = WorldState::empty().with_loc_state(&lease, &snapshot);
    let fresh = find_with(
        &world.collision,
        &world.graph,
        at,
        LANDING,
        FindOptions::default(),
        &fresh_state,
    )
    .expect("closed state must produce a fresh route");
    assert!(
        fresh
            .legs
            .iter()
            .any(|leg| matches!(leg, Leg::Operate { .. })),
        "the new plan from the observed tile must include the lever"
    );
}

#[test]
fn crossing_landing_wins_over_closed_observation() {
    let mut client = scene_client();
    plant_loc(&mut client, OPEN_ID, "Open gate", "Close", 2, 0);
    let mut snapshot = snap_at(&mut client, 0, 0);
    mark(&mut snapshot, &[GATE], &[]);
    let route = crossing_route(conditioned_crossing(
        state_var(GATE, CLOSED_ID, OPEN_ID),
        true,
    ));
    let mut traveller = Traveller::new();
    let mut recorder = crossing_recorder();
    let mut options = TravelOptions::default();

    assert!(crossing_outcome(
        &mut traveller,
        &mut recorder,
        &snapshot,
        &route,
        &mut options
    )
    .is_none());
    plant_loc(&mut client, CLOSED_ID, "Closed gate", "Open", 2, 0);
    plant_player(&mut client, LANDING.x - 3200, LANDING.z - 3200);
    bump_rebuild(&mut client, &mut snapshot);
    mark(&mut snapshot, &[GATE], &[]);

    assert_eq!(
        crossing_outcome(
            &mut traveller,
            &mut recorder,
            &snapshot,
            &route,
            &mut options
        ),
        Some(TravelOutcome::Arrived { at: LANDING })
    );
    assert_eq!(recorder.loc_ops, 0);
}

#[test]
fn operate_already_open_completes_without_sending() {
    let (_client, mut snapshot) = fixture(Some(OPEN_ID), None, (0, 0));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let route = operate_route(operate_action(state_var(GATE, CLOSED_ID, OPEN_ID)));
    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let mut options = TravelOptions::default();

    assert_eq!(
        traveller.follow(&mut recorder, &snapshot, route, &mut options),
        Some(TravelOutcome::Arrived { at: STAND })
    );
    assert_eq!(recorder.loc_ops, 0);
}

#[test]
fn operate_closed_with_settled_lever_sends_once_then_completes() {
    let (mut client, mut snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 0));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let route = operate_route(operate_action(state_var(GATE, CLOSED_ID, OPEN_ID)));
    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let mut options = TravelOptions::default();

    assert!(traveller
        .follow(&mut recorder, &snapshot, route.clone(), &mut options)
        .is_none());
    assert_eq!(recorder.loc_ops, 1);
    plant_loc(&mut client, OPEN_ID, "Open gate", "Close", 2, 0);
    bump_rebuild(&mut client, &mut snapshot);
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    assert_eq!(
        traveller.follow(&mut recorder, &snapshot, route, &mut options),
        Some(TravelOutcome::Arrived { at: STAND })
    );
    assert_eq!(
        recorder.loc_ops, 1,
        "the completed value suppresses another send"
    );
}

#[test]
fn operate_send_emits_wire_attempt_event() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let (_client, mut snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 0));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let route = operate_route(operate_action(state_var(GATE, CLOSED_ID, OPEN_ID)));
    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    let mut options = TravelOptions {
        on_event: Some(Box::new(move |event| sink.borrow_mut().push(event))),
        ..TravelOptions::default()
    };

    assert!(traveller
        .follow(&mut recorder, &snapshot, route, &mut options)
        .is_none());
    assert_eq!(recorder.loc_ops, 1);
    let events = events.borrow();
    assert!(matches!(
        events.as_slice(),
        [TravelEvent::OperateAttempt {
            loc_id: LEVER_ID,
            actual_id: LEVER_ID,
            target: LEVER,
            option: 1,
            refusal: None,
            ..
        }]
    ));
}

#[test]
fn operate_unknown_observations_wait_to_budget_without_sending() {
    let cases = [
        ("scene", UnknownWhy::SceneNotReady),
        ("level", UnknownWhy::OtherLevel),
        ("zones", UnknownWhy::OutsideActiveZones),
        ("replay", UnknownWhy::ReplayIncomplete),
        ("slot", UnknownWhy::SlotUnsettled),
        ("no value", UnknownWhy::NoValueMatches),
        ("two values", UnknownWhy::TwoValuesMatch),
    ];
    for (case, expected) in cases {
        let (mut client, mut snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 0));
        let mut spec = state_var(GATE, CLOSED_ID, OPEN_ID);
        match case {
            "scene" => snapshot.seed_ingame(1),
            "level" => {
                spec = state_var(WorldTile { level: 1, ..GATE }, CLOSED_ID, OPEN_ID);
                mark(&mut snapshot, &[WorldTile { level: 1, ..GATE }, LEVER], &[]);
            }
            "zones" => {
                let far = WorldTile {
                    x: GATE.x + 4 * 64,
                    ..GATE
                };
                spec = state_var(far, CLOSED_ID, OPEN_ID);
                mark(&mut snapshot, &[far, LEVER], &[]);
            }
            "replay" => mark(&mut snapshot, &[], &[]),
            "slot" => mark(&mut snapshot, &[GATE, LEVER], &[(GATE, LocLayer::Wall)]),
            "no value" => {
                plant_loc(&mut client, 39, "Other loc", "Open", 2, 0);
                bump_rebuild(&mut client, &mut snapshot);
                mark(&mut snapshot, &[GATE, LEVER], &[]);
            }
            "two values" => {
                spec = Arc::new(StateVar {
                    values: vec![
                        state_value(probe(GATE, SlotContent::Loc(CLOSED_ID))),
                        state_value(probe(GATE, SlotContent::Loc(CLOSED_ID))),
                    ]
                    .into_boxed_slice(),
                });
                mark(&mut snapshot, &[GATE, LEVER], &[]);
            }
            _ => unreachable!(),
        }
        let route = operate_route(operate_action(spec));
        let mut traveller = Traveller::new();
        let mut recorder = FollowRec::default();
        let mut options = TravelOptions {
            budget_ticks_per_hop: 1,
            ..TravelOptions::default()
        };

        assert!(
            traveller
                .follow(&mut recorder, &snapshot, route.clone(), &mut options)
                .is_none(),
            "{case}"
        );
        assert_eq!(recorder.loc_ops, 0, "{case}");
        let mut outcome = None;
        for _ in 0..2 {
            let tick = snapshot.tick().wrapping_add(1);
            snapshot.seed_tick(tick);
            outcome = traveller.follow(&mut recorder, &snapshot, route.clone(), &mut options);
            if outcome.is_some() {
                break;
            }
        }
        assert_eq!(
            blocked_why(outcome.expect("unknown state expires within the hop budget")),
            BlockedWhy::OperateNotAllowed {
                loc_id: LEVER_ID,
                at: LEVER,
                why: OperateNotAllowedReason::StateUnknown(expected),
            },
            "{case}"
        );
        assert_eq!(recorder.loc_ops, 0, "{case}");
    }
}

#[test]
fn operate_requires_exact_stand_and_never_sends_from_another_tile() {
    let (_client, mut snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 1));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let route = operate_route(operate_action(state_var(GATE, CLOSED_ID, OPEN_ID)));
    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let mut options = TravelOptions {
        budget_ticks_per_hop: 0,
        ..TravelOptions::default()
    };

    assert!(traveller
        .follow(&mut recorder, &snapshot, route.clone(), &mut options)
        .is_none());
    assert_eq!(recorder.loc_ops, 0);
    advance(&mut snapshot);
    assert_eq!(
        blocked_why(
            traveller
                .follow(&mut recorder, &snapshot, route, &mut options)
                .expect("stand mismatch exhausts the bounded wait")
        ),
        BlockedWhy::OperateNotAllowed {
            loc_id: LEVER_ID,
            at: LEVER,
            why: OperateNotAllowedReason::WrongStand {
                expected: STAND,
                observed: WorldTile {
                    x: 3200,
                    z: 3201,
                    level: 0
                },
            },
        }
    );
    assert_eq!(recorder.loc_ops, 0);
}

#[test]
fn operate_waits_when_lever_is_absent_or_unsettled() {
    for (lever_id, unsettled) in [(None, false), (Some(LEVER_ID), true)] {
        let (_client, mut snapshot) = fixture(Some(CLOSED_ID), lever_id, (0, 0));
        mark(
            &mut snapshot,
            &[GATE, LEVER],
            if unsettled {
                &[(LEVER, LocLayer::Wall)]
            } else {
                &[]
            },
        );
        let route = operate_route(operate_action(state_var(GATE, CLOSED_ID, OPEN_ID)));
        let mut traveller = Traveller::new();
        let mut recorder = FollowRec::default();
        let mut options = TravelOptions {
            budget_ticks_per_hop: 0,
            ..TravelOptions::default()
        };

        assert!(traveller
            .follow(&mut recorder, &snapshot, route.clone(), &mut options)
            .is_none());
        assert_eq!(recorder.loc_ops, 0);
        advance(&mut snapshot);
        let outcome = traveller
            .follow(&mut recorder, &snapshot, route, &mut options)
            .expect("the unavailable lever exhausts the bounded wait");
        let expected = if unsettled {
            OperateNotAllowedReason::LeverUnknown(UnknownWhy::SlotUnsettled)
        } else {
            OperateNotAllowedReason::LeverAbsent
        };
        assert_eq!(
            blocked_why(outcome),
            BlockedWhy::OperateNotAllowed {
                loc_id: LEVER_ID,
                at: LEVER,
                why: expected,
            }
        );
        assert_eq!(recorder.loc_ops, 0);
    }
}

#[test]
fn operate_blocks_an_unexpected_state_without_sending() {
    let (_client, mut snapshot) = fixture(Some(39), Some(LEVER_ID), (0, 0));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let spec = Arc::new(StateVar {
        values: vec![
            state_value(probe(GATE, SlotContent::Loc(CLOSED_ID))),
            state_value(probe(GATE, SlotContent::Loc(OPEN_ID))),
            state_value(probe(GATE, SlotContent::Loc(39))),
        ]
        .into_boxed_slice(),
    });
    let route = operate_route(operate_action(spec));
    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let mut options = TravelOptions::default();

    assert_eq!(
        blocked_why(
            traveller
                .follow(&mut recorder, &snapshot, route, &mut options)
                .expect("a third state value is terminal")
        ),
        BlockedWhy::OperateStateUnexpected {
            loc_id: LEVER_ID,
            at: LEVER,
            value: 2,
        }
    );
    assert_eq!(recorder.loc_ops, 0);
}

#[test]
fn operate_send_refusal_is_retained_as_the_last_reason() {
    let (_client, mut snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 0));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let mut action = operate_action(state_var(GATE, CLOSED_ID, OPEN_ID));
    action.option = 2;
    let route = operate_route(action);
    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let mut options = TravelOptions {
        budget_ticks_per_hop: 0,
        ..TravelOptions::default()
    };

    assert!(traveller
        .follow(&mut recorder, &snapshot, route.clone(), &mut options)
        .is_none());
    assert_eq!(
        recorder.loc_ops, 0,
        "the missing option is refused before dispatch"
    );
    advance(&mut snapshot);
    assert_eq!(
        blocked_why(
            traveller
                .follow(&mut recorder, &snapshot, route, &mut options)
                .expect("the refused send ends at the hop budget")
        ),
        BlockedWhy::OperateNotAllowed {
            loc_id: LEVER_ID,
            at: LEVER,
            why: OperateNotAllowedReason::SendRefused(SendReason::InvalidAction),
        }
    );
}
#[test]
fn operate_lost_sends_reuse_door_backoff() {
    let (_client, mut snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 0));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let route = operate_route(operate_action(state_var(GATE, CLOSED_ID, OPEN_ID)));
    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let mut options = TravelOptions::default();

    let expected = [
        (1, 1),
        (2, 1),
        (3, 2),
        (6, 2),
        (7, 3),
        (14, 3),
        (15, 4),
        (30, 4),
        (31, 5),
    ];
    for (tick, sends) in expected {
        snapshot.seed_tick(tick);
        mark(&mut snapshot, &[GATE, LEVER], &[]);
        assert!(traveller
            .follow(&mut recorder, &snapshot, route.clone(), &mut options)
            .is_none());
        assert_eq!(recorder.loc_ops, sends, "tick {tick}");
    }
    assert!(recorder.walked.is_empty());
}

#[test]
fn operate_rechecks_state_and_lever_before_each_retry() {
    let (_client, mut snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 0));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let route = operate_route(operate_action(state_var(GATE, CLOSED_ID, OPEN_ID)));
    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let mut options = TravelOptions::default();

    snapshot.seed_tick(1);
    assert!(traveller
        .follow(&mut recorder, &snapshot, route.clone(), &mut options)
        .is_none());
    assert_eq!(recorder.loc_ops, 1);

    snapshot.seed_tick(3);
    mark(&mut snapshot, &[GATE, LEVER], &[(LEVER, LocLayer::Wall)]);
    assert!(traveller
        .follow(&mut recorder, &snapshot, route.clone(), &mut options)
        .is_none());
    assert_eq!(
        recorder.loc_ops, 1,
        "an unsettled lever cannot authorize a retry"
    );

    snapshot.seed_tick(4);
    mark(&mut snapshot, &[], &[]);
    assert!(traveller
        .follow(&mut recorder, &snapshot, route.clone(), &mut options)
        .is_none());
    assert_eq!(
        recorder.loc_ops, 1,
        "an incomplete state replay cannot authorize a retry"
    );

    snapshot.seed_tick(5);
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    assert!(traveller
        .follow(&mut recorder, &snapshot, route, &mut options)
        .is_none());
    assert_eq!(recorder.loc_ops, 2);
}

#[test]
fn operate_no_effect_reports_send_count_at_the_hop_budget() {
    let (_client, mut snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 0));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let route = operate_route(operate_action(state_var(GATE, CLOSED_ID, OPEN_ID)));
    let mut traveller = Traveller::new();
    let mut recorder = FollowRec::default();
    let mut options = TravelOptions {
        budget_ticks_per_hop: 7,
        ..TravelOptions::default()
    };

    assert!(traveller
        .follow(&mut recorder, &snapshot, route.clone(), &mut options)
        .is_none());
    let mut outcome = None;
    for tick in 2..=9 {
        snapshot.seed_tick(tick);
        outcome = traveller.follow(&mut recorder, &snapshot, route.clone(), &mut options);
        if outcome.is_some() {
            break;
        }
    }
    assert_eq!(
        recorder.loc_ops, 3,
        "door retries occur at elapsed ticks 0, 2 and 6"
    );
    assert_eq!(
        blocked_why(outcome.expect("the operation does not affect the state before the budget")),
        BlockedWhy::OperateNoEffect {
            loc_id: LEVER_ID,
            at: LEVER,
            sends: 3,
        }
    );
}

#[test]
fn crossing_state_is_rechecked_before_an_approach_send() {
    let mut client = scene_client();
    plant_loc(&mut client, OPEN_ID, "Open gate", "Close", 2, 0);
    plant_loc(&mut client, LEVER_ID, "Lever", "Pull", 1, 0);
    let mut snapshot = snap_at(&mut client, 0, 0);
    mark(&mut snapshot, &[GATE], &[]);
    let spec = state_var(GATE, CLOSED_ID, OPEN_ID);
    let mut edge = conditioned_crossing(spec, false);
    edge.kind = TransportKind::Ladder;
    edge.at = LEVER;
    edge.loc_id = LEVER_ID;
    edge.to = LANDING;
    edge.takeoff = Some(WorldTile {
        x: 3201,
        z: 3201,
        level: 0,
    });
    let route = crossing_route(edge);
    let mut traveller = Traveller::new();
    let mut recorder = crossing_recorder();
    let mut options = TravelOptions::default();

    assert!(traveller
        .follow(&mut recorder, &snapshot, route.clone(), &mut options)
        .is_none());
    assert_eq!(recorder.loc_ops, 0);
    assert_eq!(
        recorder.walked.len(),
        1,
        "first poll approaches, it does not operate"
    );
    plant_loc(&mut client, CLOSED_ID, "Closed gate", "Open", 2, 0);
    bump_rebuild(&mut client, &mut snapshot);
    mark(&mut snapshot, &[GATE], &[]);
    assert!(matches!(
        traveller.follow(&mut recorder, &snapshot, route, &mut options),
        Some(TravelOutcome::Blocked {
            why: BlockedWhy::StateConditionUnmet {
                var: StateVarId(7),
                observed: Observed::Value(0),
            },
            ..
        })
    ));
    assert_eq!(recorder.loc_ops, 0);
    assert_eq!(
        recorder.walked.len(),
        1,
        "the state check precedes a second approach send"
    );
}

#[test]
fn state_observation_rechecks_allocate_nothing() {
    let (_client, mut snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 0));
    mark(&mut snapshot, &[GATE, LEVER], &[]);
    let spec = state_var(GATE, CLOSED_ID, OPEN_ID);
    let probe = probe(GATE, SlotContent::Loc(CLOSED_ID));
    let allocations = allocation_counter::measure(|| {
        for _ in 0..1000 {
            std::hint::black_box(spec.observe(&snapshot));
            std::hint::black_box(probe.observe(&snapshot));
        }
    })
    .count_total;
    assert_eq!(allocations, 0);
}

#[test]
fn operate_and_walk_share_the_stand_progress_index() {
    let (_client, _snapshot) = fixture(Some(CLOSED_ID), Some(LEVER_ID), (0, 0));
    let action = operate_action(state_var(GATE, CLOSED_ID, OPEN_ID));
    let mut crossing = door_edge();
    crossing.takeoff = Some(P1);
    let route = Route {
        legs: vec![
            Leg::Walk {
                tiles: vec![ORIGIN, STAND],
            },
            Leg::Operate {
                action: Box::new(action),
            },
            Leg::Walk {
                tiles: vec![STAND, GATE, P1],
            },
            Leg::Transport {
                edge: Box::new(crossing),
            },
        ],
        dest: LANDING,
        ticks: 5.0,
    };
    let options = TravelOptions::default();
    let mut run = FollowRun::start(route, &options);

    let first = run.next_leg().expect("initial walk");
    assert_eq!(run.current_route_index, Some(0));
    assert_eq!(first.walk_tiles().unwrap(), &[ORIGIN, STAND]);
    run.current_route_index = None;

    let operate = run.next_leg().expect("operate leg");
    assert_eq!(
        run.current_route_index,
        Some(1),
        "hold occupies the preceding stand"
    );
    assert!(operate.operate_action().is_some());
    run.current_route_index = None;

    let walk = run.next_leg().expect("sequence walk");
    assert_eq!(run.current_route_index, Some(1), "p0 keeps the stand index");
    assert_eq!(walk.walk_tiles().unwrap(), &[STAND, GATE, P1]);
    assert_eq!(
        run.route_index_next, 4,
        "only p1 and p2 add progress indexes"
    );
    run.current_route_index = None;

    let crossing = run.next_leg().expect("crossing leg");
    assert_eq!(run.current_route_index, Some(3));
    assert!(crossing.transport_takeoff().is_some());
}

fn advance(snapshot: &mut GameSnapshot) {
    let tick = snapshot.tick().wrapping_add(1);
    snapshot.seed_tick(tick);
}
