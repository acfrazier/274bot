use super::*;
use crate::contract::{ContractError, LegView, NavLease, RoutePlanLease};
use crate::producer;
use crate::router::{
    CompactRoute, Route, RouteTrace, SearchCursor, SearchCursorError, SearchOutcome, SearchRequest,
    SearchRequestShape,
};
use crate::transport::{
    Condition, EdgeExtra, OperateAction, Probe, Sequence, SlotContent, StateTables, StateTerm,
    StateValue, StateVar, StateVarId,
};
use crate::world::NavWorld;
use crate::world_state::{EdgeAdmission, LocState, MissingRequirement};
use api::snapshot::LocLayer;

const BUDGET: usize = 256;
const CLOSED: u8 = 0;
const OPEN: u8 = 1;
const VAR: StateVarId = StateVarId(0);
const LEVER: i32 = 44;
const WALL: i32 = 31;
const ACTION_TICKS: i32 = 3;
const CROSS_TICKS: i32 = 1;

struct GateRoute {
    world: Arc<NavWorld>,
    lease: NavLease,
    start: WorldTile,
    stand: WorldTile,
    takeoff: WorldTile,
    landing: WorldTile,
    sequence_row: u32,
}

impl GateRoute {
    fn new(prefix_jumps: i32, path_steps: i32, target_zone: bool) -> Self {
        Self::configured(prefix_jumps, path_steps, target_zone, |_, _| None)
    }

    fn configured(
        prefix_jumps: i32,
        path_steps: i32,
        target_zone: bool,
        requirements: impl FnOnce(&mut TransportEdge, &mut TransportEdge) -> Option<TransportEdge>,
    ) -> Self {
        Self::configured_with_wilderness(prefix_jumps, path_steps, target_zone, requirements, None)
    }

    fn configured_with_wilderness(
        prefix_jumps: i32,
        path_steps: i32,
        target_zone: bool,
        requirements: impl FnOnce(&mut TransportEdge, &mut TransportEdge) -> Option<TransportEdge>,
        wilderness: Option<WildernessRules>,
    ) -> Self {
        let start = tile(0, 0, 0);
        let stand = tile(prefix_jumps * 2, 0, 0);
        let takeoff = tile(stand.x + path_steps, 0, 0);
        let landing = tile(takeoff.x + 1, 0, 0);
        let lever_at = tile(stand.x, 1, 0);
        let mut extras = vec![
            (takeoff.x, 0, CollisionFlag::W_E as u32),
            (landing.x, 0, CollisionFlag::W_W as u32),
        ];
        let mut builder = TransportGraph::default();
        if let Some(wilderness) = wilderness {
            builder.wilderness = wilderness;
        }
        for i in 0..prefix_jumps {
            let from = tile(i * 2, 0, 0);
            let to = tile(from.x + 2, 0, 0);
            extras.push((from.x + 1, 0, CollisionFlag::WR_GRND as u32));
            builder.at.insert(from, vec![builder.edges.len()]);
            builder.edges.push(pinned_door(from, to, 1));
        }
        extras.extend((0..=landing.x).map(|x| (x, 1, CollisionFlag::WR_GRND as u32)));
        let collision = bake(landing.x as usize + 1, 2, &extras);
        let spec = Arc::new(StateVar {
            values: [SlotContent::Loc(WALL), SlotContent::Empty]
                .map(|content| StateValue {
                    probes: Box::new([Probe {
                        tile: takeoff,
                        layer: LocLayer::Wall,
                        content,
                    }]),
                })
                .into(),
        });
        let crossing = builder.edges.len() as u32;
        let mut direct = pinned_door(takeoff, landing, CROSS_TICKS);
        direct.loc_id = WALL;
        direct.extra = Some(Box::new(EdgeExtra {
            conditions: vec![Condition::State(StateTerm {
                var: VAR,
                want: OPEN,
                spec: Arc::clone(&spec),
            })],
            walk_through: true,
            sequence: None,
        }));
        let sequence_row = crossing + 1;
        let mut sequence = pinned_door(stand, landing, ACTION_TICKS + CROSS_TICKS);
        sequence.at = takeoff;
        sequence.loc_id = WALL;
        sequence.extra = Some(Box::new(EdgeExtra {
            conditions: Vec::new(),
            walk_through: false,
            sequence: Some(0),
        }));
        let alternative = requirements(&mut direct, &mut sequence);
        builder.at.insert(takeoff, vec![crossing as usize]);
        builder.edges.push(direct);
        builder.at.insert(stand, vec![sequence_row as usize]);
        builder.edges.push(sequence);
        builder.at.insert(landing, vec![builder.edges.len()]);
        builder.edges.push(pinned_door(landing, stand, 1));
        if let Some(edge) = alternative {
            builder
                .at
                .get_mut(&takeoff)
                .unwrap()
                .push(builder.edges.len());
            builder.edges.push(edge);
        }
        if target_zone {
            builder.zones = Some(
                ZoneTable::from_parts(
                    vec![
                        Zone::npc(tile(stand.x + 1, 0, 0), 0, ZoneClass::Always, u16::MAX, 0),
                        Zone::npc(lever_at, 0, ZoneClass::Always, u16::MAX, 0),
                    ],
                    vec![ZoneKind::new("target", "Target", 12, 0, false, false)],
                    vec![],
                    vec![],
                    vec![],
                    start,
                    collision.width as u32,
                    collision.height as u32,
                    &builder.wilderness,
                )
                .unwrap(),
            );
        }
        let graph = builder
            .build_with_state(StateTables {
                vars: Box::new([Arc::clone(&spec)]),
                actions: Box::new([OperateAction {
                    loc_id: LEVER,
                    option: 1,
                    at: lever_at,
                    layer: LocLayer::Ground,
                    stand,
                    ticks: ACTION_TICKS,
                    var: VAR,
                    spec,
                    from: CLOSED,
                    to: OPEN,
                    life: 90,
                }]),
                paths: Box::new([(stand.x..=takeoff.x).map(|x| tile(x, 0, 0)).collect()]),
                sequences: Box::new([Sequence {
                    action: 0,
                    path: 0,
                    crossing,
                }]),
            })
            .unwrap();
        let world = Arc::new(NavWorld::from_parts(collision, graph, Vec::new()));
        let lease = producer::lease(&world).unwrap();
        Self {
            world,
            lease,
            start,
            stand,
            takeoff,
            landing,
            sequence_row,
        }
    }

    fn state(&self) -> WorldState {
        WorldState {
            loc_state: Some(Box::new(LocState {
                pack: self.lease.identity().pack(),
                observed: Box::new([(VAR, CLOSED)]),
            })),
            ..WorldState::empty()
        }
    }

    fn legacy(&self, from: WorldTile, to: WorldTile) -> Route {
        find_with(
            &self.world.collision,
            &self.world.graph,
            from,
            to,
            FindOptions::default(),
            &self.state(),
        )
        .unwrap()
    }

    fn single(&self, from: WorldTile, to: WorldTile) -> CompactRoute {
        let SearchOutcome::Single { route: Ok(route) } = advance_real_route_cursor(
            SearchRequest::Single {
                from,
                to,
                options: FindOptions::default(),
                avoid: Box::new([]),
                max_settles: BUDGET,
            },
            &self.lease,
            &self.state(),
        ) else {
            panic!("the single-target route must exist");
        };
        route
    }

    fn assert_inward(&self, route: CompactRoute, prefix_jumps: i32) {
        let plan = self.publish(route);
        let view = plan.view(&self.lease).unwrap();
        let legacy = self.legacy(self.start, self.landing);
        let legacy_view = producer::route_view(&self.lease, &legacy).unwrap();
        assert_eq!(view.destination(), self.landing);
        let walk_steps = self.takeoff.x - self.stand.x;
        assert_eq!(
            view.ticks(),
            f64::from(prefix_jumps + ACTION_TICKS + CROSS_TICKS) + f64::from(walk_steps) * 0.5
        );
        assert_eq!(legacy.ticks, view.ticks());
        assert_eq!(legacy_view.leg_count(), view.leg_count());
        let operate_index = prefix_jumps as usize * 2 + 1;
        assert_eq!(view.leg_count(), operate_index + 4);
        for (index, (actual, expected)) in view.legs().zip(legacy_view.legs()).enumerate() {
            match (actual, expected) {
                (LegView::Walk(a), LegView::Walk(b)) => {
                    assert_eq!(a, b);
                    assert_eq!(view.leg(index).unwrap().walk_tiles(), Some(a));
                }
                (LegView::Operate(a), LegView::Operate(b)) => {
                    assert_eq!(index, operate_index);
                    assert_eq!(
                        (a.loc_id(), a.anchor(), a.stand(), a.option(), a.ticks()),
                        (b.loc_id(), b.anchor(), b.stand(), b.option(), b.ticks())
                    );
                    assert_eq!((a.loc_id(), a.stand()), (LEVER, self.stand));
                    let Some(Leg::Operate { action }) = plan.owned_leg(index) else {
                        panic!("indexed cursor lost the operation");
                    };
                    assert_eq!((action.loc_id, action.stand), (LEVER, self.stand));
                }
                (LegView::Transport(a), LegView::Transport(b)) => {
                    assert_eq!((a.loc_id(), a.landing()), (b.loc_id(), b.landing()));
                    let Some(Leg::Transport { edge }) = plan.owned_leg(index) else {
                        panic!("indexed cursor lost the crossing");
                    };
                    assert_eq!(edge.to, b.landing());
                    if index == operate_index + 2 {
                        assert_eq!((edge.takeoff, edge.to), (Some(self.takeoff), self.landing));
                        let extra = edge.extra.expect("condition retained on route crossing");
                        assert!(extra.walk_through && extra.sequence.is_none());
                        assert!(
                            matches!(extra.conditions.as_slice(), [Condition::State(term)] if term.var == VAR && term.want == OPEN)
                        );
                    }
                }
                mismatch => panic!("leg {index} differs: {mismatch:?}"),
            }
        }
        let mut cursor = producer::route_plan_cursor(&plan).unwrap();
        assert!(matches!(
            cursor.next_leg(),
            Some(producer::RoutePlanLeg::Walk(_))
        ));
        for _ in 0..prefix_jumps * 2 {
            cursor.next_leg().unwrap();
        }
        assert!(
            matches!(cursor.next_leg(), Some(producer::RoutePlanLeg::Operate(step)) if step.row() == self.sequence_row && step.at() == self.stand)
        );
        let debug = format!("{:?}", plan.compact_route());
        assert!(debug.contains(&format!("loc_id: {LEVER},")));
        assert!(debug.contains(&format!("stand: {:?},", self.stand)));
        assert!(view.leg(view.leg_count()).is_err());
    }

    fn publish(&self, route: CompactRoute) -> RoutePlanLease {
        use api::identity::{ProcessIncarnation, RequestIdMinter, Scope, WorkIdentity};
        let buffers = std::mem::size_of_val(route.walk_tiles.as_ref())
            + std::mem::size_of_val(route.tags.as_ref())
            + std::mem::size_of_val(route.edge_ids.as_ref())
            + std::mem::size_of_val(route.checkpoints.as_ref());
        assert_eq!(route.try_retained_bytes(), Some(buffers));
        let admitted = self.world.graph.route_transition_budget(BUDGET).unwrap();
        assert!(buffers < CompactRoute::storage_upper_bound(admitted).unwrap());
        let bytes = producer::compact_route_result_bytes(&route).unwrap();
        let ledger = producer::OwnerResultLedger::with_limits(bytes, bytes);
        let charge = ledger.reserve_compact_route(&route).unwrap();
        let id = WorkIdentity::new(
            RequestIdMinter::new().mint().unwrap(),
            ProcessIncarnation::from_start_nonce(std::num::NonZeroU64::MIN),
            Scope::Process,
            None,
        )
        .unwrap();
        let plan = producer::publish_compact_route(
            &self.lease,
            id,
            api::work::InputRevision::FIRST,
            route,
            charge,
        );
        assert_eq!(ledger.used_bytes(), bytes);
        plan
    }
}

fn pinned_door(from: WorldTile, to: WorldTile, ticks: i32) -> TransportEdge {
    let mut edge = door(from, to, ticks).edges.remove(0);
    edge.takeoff = Some(from);
    edge
}

#[test]
fn single_predecessor_constructor_publishes_the_sequence() {
    let gate = GateRoute::new(0, 3, false);
    gate.assert_inward(gate.single(gate.start, gate.landing), 0);
    let outward = gate.single(gate.landing, gate.start);
    assert_eq!(
        outward.to_route(&gate.world.graph),
        gate.legacy(gate.landing, gate.start)
    );
    assert_eq!(outward.ticks(), 1.0);
    assert!(outward
        .cursor(&gate.world.graph)
        .all(|leg| !matches!(leg, super::super::CompactRouteLeg::Operate(_))));
}

#[test]
fn many_trace_constructor_publishes_the_sequence_after_a_checkpoint() {
    let gate = GateRoute::new(33, 3, false);
    let SearchOutcome::Many {
        best: Some((0, best)),
        results,
    } = advance_real_route_cursor(
        SearchRequest::Many {
            from: gate.start,
            targets: Box::new([gate.landing]),
            options: FindOptions::default(),
            avoid: Box::new([]),
            max_settles: BUDGET,
            reconstruct_best: true,
        },
        &gate.lease,
        &gate.state(),
    )
    else {
        panic!("the many-target route must exist");
    };
    assert_eq!(results[0].unwrap().ticks, best.ticks());
    assert!(best.leg_count() > 64);
    gate.assert_inward(best, 33);
}

#[test]
fn first_trace_constructor_publishes_the_sequence() {
    let gate = GateRoute::new(0, 3, false);
    let SearchOutcome::First { search } = advance_real_route_cursor(
        SearchRequest::First {
            from: gate.start,
            targets: Box::new([gate.landing]),
            fallback: Box::new([gate.takeoff]),
            options: FindOptions::default(),
            avoid: Box::new([]),
            max_settles: BUDGET,
        },
        &gate.lease,
        &gate.state(),
    ) else {
        panic!("the first-route result must exist");
    };
    let (route, fallback) = search.into_routes();
    assert!(fallback.is_none());
    gate.assert_inward(route.unwrap(), 0);
}

#[test]
fn sequence_reservation_counts_both_uses_of_one_row() {
    let gate = GateRoute::new(0, 17, false);
    let make_trace = || RouteTrace {
        origin: gate.stand,
        destination: gate.landing,
        ticks: 26.0,
        // The return reaches the stand with a new resource balance. Its encoded
        // predecessor action is the same as an ordinary transport.
        steps: vec![
            (1 << 30) | gate.sequence_row,
            (1 << 30) | (gate.sequence_row + 1),
            (1 << 30) | gate.sequence_row,
        ],
        essence: None,
    };
    assert!(matches!(
        super::super::drive_to_completion(make_trace().materialize(&gate.world.graph, 4)),
        Err(SearchCursorError::ResultNotRepresentable)
    ));
    let route =
        super::super::drive_to_completion(make_trace().materialize(&gate.world.graph, 40)).unwrap();
    let graph = &gate.world.graph;
    assert_eq!(
        route
            .cursor(graph)
            .filter(|leg| matches!(leg, super::super::CompactRouteLeg::Operate(_)))
            .count(),
        2
    );
    assert_eq!(route.destination(), gate.landing);
    assert!(
        route.try_retained_bytes().unwrap()
            <= super::super::compact_route_backing_bytes(
                graph.route_transition_budget(40).unwrap()
            )
            .unwrap()
    );
}

#[test]
fn destination_only_target_cannot_be_passed_by_a_sequence() {
    let gate = GateRoute::new(0, 3, true);
    let goal = tile(gate.stand.x + 1, 0, 0);
    let SearchOutcome::Many {
        results,
        best: Some((0, route)),
    } = advance_real_route_cursor(
        SearchRequest::Many {
            from: gate.start,
            targets: Box::new([goal, gate.landing]),
            options: FindOptions::default(),
            avoid: Box::new([]),
            max_settles: BUDGET,
            reconstruct_best: true,
        },
        &gate.lease,
        &gate.state(),
    )
    else {
        panic!("ordinary walk should reach the destination-only target");
    };
    assert_eq!(results[0].unwrap().ticks, 0.5);
    assert_eq!(results[1], Err(TargetError::NoPath));
    assert_eq!(
        route.to_route(&gate.world.graph),
        Route {
            dest: goal,
            ticks: 0.5,
            legs: vec![Leg::Walk {
                tiles: vec![gate.start, goal]
            }]
        }
    );
}

#[test]
fn sequence_requirement_passes_skip_action_and_choose_crossing_variant() {
    use crate::router::{find_missing_item_reqs, missing_item_reqs, MissingReqView};

    let gate = GateRoute::configured(0, 3, false, |direct, sequence| {
        direct.item_req = vec![(70, 1), (71, 1)];
        sequence.item_req = direct.item_req.clone();
        let mut alternative = direct.clone();
        alternative.item_req = vec![(55, 1)];
        // Both the direct crossing and the sequence debit a toll. Its one
        // real use in the finished route must not be counted twice.
        direct.consumed_req = vec![(42, 1)];
        sequence.consumed_req = direct.consumed_req.clone();
        alternative.consumed_req = direct.consumed_req.clone();
        Some(alternative)
    });
    let mut state = gate.state();
    state.inv.insert(42, 1);
    let world = &gate.world;
    let options = FindOptions::default();
    let missing = find_missing_item_reqs(
        &world.collision,
        &world.graph,
        gate.start,
        gate.landing,
        options,
        &state,
    )
    .unwrap();
    assert_eq!(
        missing,
        [
            MissingReq::Carry { id: 42, count: 1 },
            MissingReq::Carry { id: 55, count: 1 }
        ]
    );

    let SearchOutcome::MissingItemReqs(Some(missing)) = advance_real_route_cursor(
        SearchRequest::MissingItemReqs {
            from: gate.start,
            targets: Box::new([gate.landing]),
            fallback: Box::new([]),
            options,
            avoid: Box::new([]),
            max_settles: BUDGET,
        },
        &gate.lease,
        &state,
    ) else {
        panic!("cooperative diagnosis must report the crossing requirements");
    };
    assert_eq!(missing.len(), 2);
    assert!(matches!(
        missing.requirement_at(0),
        Some(MissingReqView::Carry { id: 42, count: 1 })
    ));
    assert!(matches!(
        missing.requirement_at(1),
        Some(MissingReqView::Carry { id: 55, count: 1 })
    ));

    state.inv.extend([(70, 1), (71, 1)]);
    let SearchOutcome::Single { route: Ok(route) } = advance_real_route_cursor(
        SearchRequest::Single {
            from: gate.start,
            to: gate.landing,
            options,
            avoid: Box::new([]),
            max_settles: BUDGET,
        },
        &gate.lease,
        &state,
    ) else {
        panic!("the player holds the crossing requirements");
    };
    assert!(missing_item_reqs(&route.to_route(&world.graph), &state).is_empty());
    let SearchOutcome::MissingItemReqsForRoute { missing: exact, .. } = advance_real_route_cursor(
        SearchRequest::MissingItemReqsForRoute { route },
        &gate.lease,
        &state,
    ) else {
        panic!("the retained compact route must be assessed");
    };
    assert!(exact.is_empty(), "the operate is not a second toll");
}

#[test]
fn sequence_passes_keep_crossing_gate_ordinal_and_only_real_zone_blockers() {
    use crate::router::{find_blocking_zones, route_establishable_quest_gates};
    use api::selected::Truth;

    let gate = gate_window("tbwt", "tbwt_main", Some(3), Some(3));
    let QuestGate::Window(window) = gate.clone() else {
        unreachable!()
    };
    let route = GateRoute::configured(0, 3, true, |direct, sequence| {
        let gates = crate::quest_gates::QuestGates::new([gate.clone()]).unwrap();
        direct.quest_gates = Some(gates.clone());
        sequence.quest_gates = Some(gates);
        None
    });
    let mut state = route.state();
    state.quest_evidence = evidenced(tbwt_evidence(gate_range(Some(3), Some(3)))).quest_evidence;
    state = state.with_establishable(Arc::from([window]));
    let (world, start, to) = (&route.world, route.start, route.landing);
    let options = FindOptions::default();
    assert_eq!(
        find_blocking_zones(
            &world.collision,
            &world.graph,
            start,
            to,
            options,
            &state,
            &[]
        ),
        Some(vec![ZoneKey::Zone(0)])
    );
    let zones = world.graph.zones.as_ref().unwrap();
    let zone_filter = ZoneFilterOwned::new(
        zones.zones().len(),
        state.combat_level,
        &[start, to],
        options.zones,
    )
    .unwrap();
    let SearchOutcome::BlockingZones(Some(blockers)) = advance_real_route_cursor(
        SearchRequest::BlockingZones {
            from: start,
            targets: Box::new([to]),
            options,
            avoid: Box::new([]),
            max_settles: BUDGET,
            diagnosis: crate::router::BlockerDiagnosis::SingleTarget,
            zone_filter,
        },
        &route.lease,
        &state,
    ) else {
        panic!("the zone on the baked walk must be reported");
    };
    assert_eq!(
        blockers,
        crate::router::ZoneCause::Proven(Box::new([ZoneKey::Zone(0)]))
    );

    let options = FindOptions {
        zones: ZoneExempt::all(),
        ..options
    };
    let SearchOutcome::Single { route: Ok(compact) } = advance_real_route_cursor(
        SearchRequest::Single {
            from: start,
            to,
            options,
            avoid: Box::new([]),
            max_settles: BUDGET,
        },
        &route.lease,
        &state,
    ) else {
        panic!("the zone exemption permits the complete sequence");
    };
    let legacy = compact.to_route(&world.graph);
    let plan = route.publish(compact);
    for view in [
        producer::route_view(world.as_ref(), &legacy).unwrap(),
        plan.view(&route.lease).unwrap(),
    ] {
        let records = route_establishable_quest_gates(view, &state).unwrap();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.leg, 3);
        assert_eq!(record.gate, gate);
        assert_eq!(record.truth, Truth::True);
        assert_eq!(record.crossing.loc_id, WALL);
    }
}

#[test]
fn state_is_truth_admission_and_pack_binding_are_exact() {
    let gate = GateRoute::new(0, 3, false);
    let direct = gate.world.graph.edge(0).expect("direct crossing");
    let empty = WorldState::empty();
    assert!(!empty.conditions_hold(direct.conditions()));
    assert_eq!(
        empty.admission(direct),
        EdgeAdmission::Unknown(MissingRequirement::LocStateObservation { var: VAR })
    );

    let closed = gate.state();
    assert!(!closed.conditions_hold(direct.conditions()));
    assert_eq!(closed.admission(direct), EdgeAdmission::Denied);

    let mut open = gate.state();
    open.loc_state.as_mut().expect("open observation").observed[0].1 = OPEN;
    assert!(open.conditions_hold(direct.conditions()));
    assert_eq!(open.admission(direct), EdgeAdmission::Allowed);

    let other = GateRoute::new(1, 3, false);
    assert_ne!(
        gate.lease.identity().pack(),
        other.lease.identity().pack(),
        "the route requests must name distinct packs"
    );
    let state = Arc::new(gate.state());
    let foreign_request = SearchRequest::Single {
        from: other.start,
        to: other.landing,
        options: FindOptions::default(),
        avoid: Box::new([]),
        max_settles: BUDGET,
    };
    let shape = SearchRequestShape::from_request(&foreign_request).expect("single request shape");
    assert!(SearchCursor::preflight(shape, &other.lease, &state).is_none());
    assert!(matches!(
        SearchCursor::new(foreign_request, other.lease, Arc::clone(&state)),
        Err(SearchCursorError::Contract(ContractError::PackMismatch))
    ));

    let matching_request = SearchRequest::Single {
        from: gate.start,
        to: gate.landing,
        options: FindOptions::default(),
        avoid: Box::new([]),
        max_settles: BUDGET,
    };
    assert!(SearchCursor::new(matching_request, gate.lease.clone(), state).is_ok());
}

#[test]
fn no_relax_mode_admits_a_closed_state_is_row() {
    use super::super::{edge_allowed, Relax};
    use crate::router::GateRelaxation;

    let gate = GateRoute::new(0, 3, false);
    let direct = gate.world.graph.edge(0).expect("direct crossing");
    let closed = gate.state();
    for relax in [
        Relax::Strict,
        Relax::CarryWorn,
        Relax::UnknownQuest,
        Relax::ActionableQuest(GateRelaxation::EstablishableFalse),
        Relax::ActionableQuest(GateRelaxation::UnknownOnly),
        Relax::EntranceExclusions,
        Relax::CarryWornUnknownQuest,
    ] {
        assert!(!edge_allowed(&closed, direct, relax));
    }
}

#[test]
fn sequence_is_usable_for_closed_and_unknown_but_open_uses_direct() {
    let gate = GateRoute::new(0, 3, false);
    let route = gate.legacy(gate.start, gate.landing);
    assert!(route
        .legs
        .iter()
        .any(|leg| matches!(leg, Leg::Operate { .. })));

    let empty = WorldState::empty();
    let route = find_with(
        &gate.world.collision,
        &gate.world.graph,
        gate.start,
        gate.landing,
        FindOptions::default(),
        &empty,
    )
    .expect("unknown keeps the sequence usable");
    assert!(route
        .legs
        .iter()
        .any(|leg| matches!(leg, Leg::Operate { .. })));

    let mut open = gate.state();
    open.loc_state.as_mut().expect("open observation").observed[0].1 = OPEN;
    let route = find_with(
        &gate.world.collision,
        &gate.world.graph,
        gate.start,
        gate.landing,
        FindOptions::default(),
        &open,
    )
    .expect("open uses the direct crossing");
    assert!(!route
        .legs
        .iter()
        .any(|leg| matches!(leg, Leg::Operate { .. })));
}

#[test]
fn sequence_takeoff_is_the_exact_stand_only() {
    let gate = GateRoute::new(0, 3, false);
    let graph = &gate.world.graph;
    assert!(graph.admissible_from(
        &gate.world.collision,
        gate.sequence_row as usize,
        gate.stand
    ));
    assert!(!graph.admissible_from(
        &gate.world.collision,
        gate.sequence_row as usize,
        tile(gate.stand.x + 1, 0, 0)
    ));
}

#[test]
fn sequence_price_is_action_path_steps_and_crossing_ticks() {
    use crate::router::PER_STEP_RUN;

    let gate = GateRoute::new(0, 3, false);
    let path_steps = 3.0;
    let ordinary = path_steps * PER_STEP_RUN + f64::from(CROSS_TICKS);
    let with_sequence = f64::from(ACTION_TICKS) + ordinary;

    let closed = gate.legacy(gate.start, gate.landing);
    assert_eq!(closed.ticks, with_sequence);

    let mut open = gate.state();
    open.loc_state.as_mut().expect("open observation").observed[0].1 = OPEN;
    let direct = find_with(
        &gate.world.collision,
        &gate.world.graph,
        gate.start,
        gate.landing,
        FindOptions::default(),
        &open,
    )
    .expect("open direct row");
    assert_eq!(direct.ticks, ordinary);
    assert_eq!(closed.ticks, direct.ticks + f64::from(ACTION_TICKS));
}

#[test]
fn sequence_avoid_rectangles_reject_an_interior_path_tile() {
    let gate = GateRoute::new(0, 3, false);
    let state = gate.state();
    let avoid = [AvoidRect {
        min_x: gate.stand.x + 2,
        max_x: gate.stand.x + 2,
        min_z: 0,
        max_z: 0,
        level: Some(0),
    }];
    assert_eq!(
        find_with_avoid(
            &gate.world.collision,
            &gate.world.graph,
            gate.start,
            gate.landing,
            FindOptions::default(),
            &state,
            &avoid,
        ),
        Err(RouteError::NoPath)
    );
    assert_eq!(
        find_with_avoid(
            &gate.world.collision,
            &gate.world.graph,
            gate.start,
            gate.landing,
            FindOptions {
                allow_wilderness: true,
                ..FindOptions::default()
            },
            &state,
            &avoid,
        ),
        Err(RouteError::NoPath)
    );
}

#[test]
fn sequence_path_wilderness_entry_needs_allow_wilderness() {
    let rules = WildernessRules {
        zones: vec![WildernessZone {
            x1: 2,
            z1: 0,
            x2: 2,
            z2: 0,
            level1: 0,
            level2: 0,
            origin_z: 0,
        }],
        divisor: 8,
        offset: 1,
    };
    let gate = GateRoute::configured_with_wilderness(0, 3, false, |_, _| None, Some(rules));
    let state = gate.state();
    assert_eq!(
        find_with(
            &gate.world.collision,
            &gate.world.graph,
            gate.start,
            gate.landing,
            FindOptions::default(),
            &state,
        ),
        Err(RouteError::NoPath)
    );
    let route = find_with(
        &gate.world.collision,
        &gate.world.graph,
        gate.start,
        gate.landing,
        FindOptions {
            allow_wilderness: true,
            ..FindOptions::default()
        },
        &state,
    )
    .expect("allow_wilderness re-admits the sequence path");
    assert!(route
        .legs
        .iter()
        .any(|leg| matches!(leg, Leg::Operate { .. })));
}

#[test]
fn closed_early_mid_walk_replan_contains_the_lever_step() {
    let gate = GateRoute::new(0, 3, false);
    let mut open = gate.state();
    open.loc_state.as_mut().expect("open observation").observed[0].1 = OPEN;
    let initial = find_with(
        &gate.world.collision,
        &gate.world.graph,
        gate.start,
        gate.landing,
        FindOptions::default(),
        &open,
    )
    .expect("open starts on the direct row");
    assert!(!initial
        .legs
        .iter()
        .any(|leg| matches!(leg, Leg::Operate { .. })));

    // The helper closes the gate while the walker is between the lever and
    // the crossing. A new plan from the current tile must operate the lever.
    let closed = gate.state();
    let replanned = find_with(
        &gate.world.collision,
        &gate.world.graph,
        tile(1, 0, 0),
        gate.landing,
        FindOptions::default(),
        &closed,
    )
    .expect("closed state re-plans through the sequence");
    assert!(replanned
        .legs
        .iter()
        .any(|leg| matches!(leg, Leg::Operate { .. })));
    let direct_from_current = find_with(
        &gate.world.collision,
        &gate.world.graph,
        tile(1, 0, 0),
        gate.landing,
        FindOptions::default(),
        &open,
    )
    .expect("open can still use the direct crossing");
    assert!(!direct_from_current
        .legs
        .iter()
        .any(|leg| matches!(leg, Leg::Operate { .. })));
}
