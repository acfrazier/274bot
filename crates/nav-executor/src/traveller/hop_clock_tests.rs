//! Hop-budget clock pins: the unsent walk precheck spends its full budget
//! before lapsing like every transport poll, and an NPC hop's approach and
//! crossing phases keep separate clocks.
use super::*;

/// A driver the clock paths never need to act through: the prechecks under
/// test return before any interaction is sent.
struct ClockDriver;

impl Driver for ClockDriver {
    fn set_menu(&mut self, _slot: i32, _action: i32, _a: i32, _b: i32, _c: i32) {}
    fn do_action(&mut self, _slot: i32) -> bool {
        false
    }
    fn try_move(&mut self, _request: api::interact::TryMoveRequest) -> bool {
        false
    }
    fn local_route(&self) -> Option<(i32, i32)> {
        None
    }
    fn build_base(&self) -> (i32, i32) {
        (0, 0)
    }
    fn loc_typecode(&self, _scene_x: i32, _scene_z: i32) -> Option<i32> {
        None
    }
    fn send_packet(&mut self, _packet: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        Ok(())
    }
    fn login(&mut self, _username: &str, _password: &str, _reconnect: bool) -> bool {
        false
    }
}

fn seeded_snapshot(tick: u32) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(tick);
    snapshot
}

fn walk_run(budget: u32, tiles: &[WorldTile]) -> (FollowRun, TravelOptions<'static>) {
    let options = TravelOptions {
        budget_ticks_per_hop: budget,
        ..TravelOptions::default()
    };
    let run = FollowRun::start(
        Route {
            legs: vec![Leg::Walk {
                tiles: tiles.to_vec(),
            }],
            dest: tiles[1],
            ticks: 1.0,
        },
        &options,
    );
    (run, options)
}

fn unsent_hop(tiles: &[WorldTile], tick: u32) -> WalkHop {
    WalkHop {
        leg: FollowLeg::Legacy(Leg::Walk {
            tiles: tiles.to_vec(),
        }),
        cursor: 0,
        aim: tiles[1],
        aim_index: 1,
        sent: false,
        send_refusal: None,
        closed_leaf: None,
        sent_tick: tick,
        start_tile: tiles[0],
        first_sent_tick: tick,
        ticks_waited: TickCount::sent_at(tick),
        budget_ticks: 3,
        sent_tile: None,
        tries: 0,
        stall_idle_ticks: 0,
        stall_idle_last_tick: None,
        stall_idle_at: None,
        end_refused_ticks: 0,
        end_refused_last_tick: None,
    }
}

/// The unsent walk precheck lapses only past the budget, on the same
/// convention as the transport hop polls (`> budget`), so a hop whose clock
/// counts exactly its budget still gets its send attempted.
#[test]
fn unsent_walk_precheck_spends_the_whole_budget_before_it_lapses() {
    const BUDGET: u32 = 3;
    let tiles = &[
        WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        },
        WorldTile {
            x: 3200,
            z: 3201,
            level: 0,
        },
    ];
    let (mut run, mut options) = walk_run(BUDGET, tiles);
    let mut hop = unsent_hop(tiles, 1);
    for tick in 2..=(1 + BUDGET) {
        let snapshot = seeded_snapshot(tick);
        assert!(
            run.walk_hop_precheck(&mut options, &mut hop, &snapshot, tiles[0], tiles[1])
                .is_none(),
            "tick {tick}: the hop still owns its full budget"
        );
        assert_eq!(hop.ticks_waited.get(), tick - 1);
    }
    let snapshot = seeded_snapshot(2 + BUDGET);
    match run.walk_hop_precheck(&mut options, &mut hop, &snapshot, tiles[0], tiles[1]) {
        Some(Poll::Terminal(TravelOutcome::Stalled {
            why: HopFailure::Dropped,
            ..
        })) => {}
        other => panic!("the clock past the budget must stall: {other:?}"),
    }
    assert_eq!(hop.ticks_waited.get(), BUDGET + 1);
}

fn npc_edge() -> TransportEdge {
    TransportEdge {
        kind: TransportKind::Npc,
        at: WorldTile {
            x: 3201,
            z: 3201,
            level: 0,
        },
        to: WorldTile {
            x: 3300,
            z: 3200,
            level: 0,
        },
        loc_id: 7,
        option: 1,
        ticks: 1,
        members_req: false,
        ..cart_shape()
    }
}

fn cart_shape() -> TransportEdge {
    TransportEdge {
        kind: TransportKind::Npc,
        at: WorldTile {
            x: 3201,
            z: 3201,
            level: 0,
        },
        to: WorldTile {
            x: 3300,
            z: 3200,
            level: 0,
        },
        loc_id: 7,
        option: 1,
        ticks: 1,
        takeoff: None,
        player_delta: None,
        dir: None,
        open_loc_id: None,
        skill_req: Vec::new(),
        item_req: Vec::new(),
        consumed_req: Vec::new(),
        item_returns: Vec::new(),
        quest_req: Vec::new(),
        varp_req: Vec::new(),
        worn_req: Vec::new(),
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
        extra: None,
    }
}

fn npc_hop(edge: &TransportEdge, tick: u32) -> TransportHop {
    let mut hop = TransportHop::new(
        Leg::Transport {
            edge: Box::new(edge.clone()),
        },
        edge.to,
        WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        },
        &seeded_snapshot(tick),
    );
    hop.npc_recovery.last_tick = Some(tick);
    hop.approach = Some(ApproachHop {
        tile: WorldTile {
            x: 3201,
            z: 3201,
            level: 0,
        },
        at: edge.at,
        sent_tick: tick,
        ticks_waited: TickCount::sent_at(tick),
        retry_pending: false,
    });
    hop
}

fn npc_run(budget: u32, edge: &TransportEdge) -> (FollowRun, TravelOptions<'static>) {
    let options = TravelOptions {
        budget_ticks_per_hop: budget,
        ..TravelOptions::default()
    };
    let run = FollowRun::start(
        Route {
            legs: vec![Leg::Transport {
                edge: Box::new(edge.clone()),
            }],
            dest: edge.to,
            ticks: 1.0,
        },
        &options,
    );
    (run, options)
}

/// The armed approach accrues its own clock and expires past the budget;
/// after the interaction send the approach clock freezes and the crossing
/// runs on the hop clock reset at the send, exactly like a loc-backed hop.
#[test]
fn npc_approach_budget_freezes_once_the_interaction_is_sent() {
    const BUDGET: u32 = 3;
    let edge = npc_edge();
    let (mut run, mut options) = npc_run(BUDGET, &edge);
    let mut driver = ClockDriver;
    let mut hop = npc_hop(&edge, 1);

    for tick in 2..=4 {
        let snapshot = seeded_snapshot(tick);
        assert!(matches!(
            run.poll_npc_hop_precheck(&mut driver, &snapshot, &mut hop, &mut options),
            Some(Poll::Watching)
        ));
        assert_eq!(hop.npc_recovery.waited, tick - 1, "armed tick {tick}");
    }

    record_npc_sent(&mut hop, edge.at, 0, 4);
    assert_eq!(
        hop.ticks_waited.get(),
        0,
        "the crossing clock starts at the send"
    );

    for tick in 5..=9 {
        let snapshot = seeded_snapshot(tick);
        assert!(
            run.poll_npc_hop_precheck(&mut driver, &snapshot, &mut hop, &mut options)
                .is_none(),
            "tick {tick}: an unarmed hop has no approach to drive"
        );
        assert_eq!(
            hop.npc_recovery.waited, 3,
            "tick {tick}: unarmed polls must not accrue the approach clock"
        );
    }

    for tick in 5..=7 {
        let snapshot = seeded_snapshot(tick);
        assert!(matches!(
            run.handle_hop_still_watching(&snapshot, &mut hop, edge.at, true, &mut options),
            Poll::Watching
        ));
    }
    let snapshot = seeded_snapshot(8);
    match run.handle_hop_still_watching(&snapshot, &mut hop, edge.at, true, &mut options) {
        Poll::Terminal(TravelOutcome::Blocked {
            why: BlockedWhy::NpcHopExpired { .. },
            ..
        }) => {}
        other => panic!("the crossing clock past its budget must expire: {other:?}"),
    }
    assert_eq!(hop.ticks_waited.get(), BUDGET + 1);
    assert_eq!(
        hop.npc_recovery.waited, 3,
        "the approach clock stayed frozen"
    );
}

#[derive(Default)]
struct RecordingDriver {
    menu_actions: Vec<(i32, i32, i32, i32)>,
    native_dispatches: Vec<i32>,
}

impl Driver for RecordingDriver {
    fn set_menu(&mut self, _slot: i32, action: i32, a: i32, b: i32, c: i32) {
        self.menu_actions.push((action, a, b, c));
    }
    fn do_action(&mut self, _slot: i32) -> bool {
        true
    }
    fn dispatch_native_menu(
        &mut self,
        _snapshot: &GameSnapshot,
        target: api::interact::NativeMenuTarget<'_>,
    ) -> Result<(), SendReason> {
        if let api::interact::NativeMenuTarget::Component { widget, .. } = target {
            self.native_dispatches.push(widget.component_id);
        }
        Ok(())
    }
    fn try_move(&mut self, _request: api::interact::TryMoveRequest) -> bool {
        true
    }
    fn local_route(&self) -> Option<(i32, i32)> {
        None
    }
    fn build_base(&self) -> (i32, i32) {
        (3264, 9376)
    }
    fn loc_typecode(&self, _scene_x: i32, _scene_z: i32) -> Option<i32> {
        Some(1)
    }
    fn send_packet(&mut self, _packet: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        Ok(())
    }
    fn login(&mut self, _username: &str, _password: &str, _reconnect: bool) -> bool {
        false
    }
}

fn chat_widget(root_id: i32, component_id: i32, button_type: i32) -> api::snapshot::WidgetView {
    api::snapshot::WidgetView {
        kind: api::snapshot::WidgetKind::Widget,
        component_id,
        layer_id: root_id,
        parent_id: -1,
        root_component_id: root_id,
        root: api::snapshot::WidgetRoot::Chat,
        type_: 4,
        button_type,
        client_code: 0,
        x: 0,
        y: 0,
        width: 100,
        height: 20,
        scroll_height: 0,
        scroll_position: 0,
        inventory_ready: false,
        hidden: false,
        text: None,
        alternate_text: None,
        button_text: None,
        target_verb: None,
        target_base: None,
        target_mask: 0,
        model_type: 0,
        model_id: 0,
        alternate_model_type: 0,
        alternate_model_id: 0,
        scripts: None,
        script_comparators: None,
        script_operands: None,
        varp_bindings: Vec::new(),
        colour: 0,
        actions: Vec::new(),
        items: Vec::new(),
    }
}

fn chance_dialogue_edge() -> TransportEdge {
    let at = WorldTile {
        x: 3303,
        z: 9417,
        level: 0,
    };
    let takeoff = WorldTile {
        x: 3302,
        z: 9417,
        level: 0,
    };
    let to = WorldTile {
        x: 3319,
        z: 9431,
        level: 0,
    };
    TransportEdge {
        kind: TransportKind::Ladder,
        at,
        to,
        loc_id: 2684,
        option: 2,
        ticks: 4,
        takeoff: Some(takeoff),
        ..cart_shape()
    }
}

fn choices(labels: &[&str]) -> Vec<api::snapshot::ChatOptionView> {
    labels
        .iter()
        .enumerate()
        .map(|(i, text)| api::snapshot::ChatOptionView {
            component_id: i as i32 + 1,
            text: (*text).to_owned(),
        })
        .collect()
}

#[test]
fn fallback_doors_select_only_unique_safe_answers() {
    for (loc_id, safe) in [
        (2882, "Yes, ok."),
        (2883, "Yes, ok."),
        (4031, "Yeah, that poster doesn't scare me!"),
        (1814, "Yes I'm brave."),
    ] {
        let leg = Leg::Transport {
            edge: Box::new(TransportEdge {
                kind: TransportKind::Door,
                loc_id,
                ..npc_edge()
            }),
        };
        let choose = |labels: &[&str]| hop_dialog_choice(&leg, None, None, &choices(labels));
        assert_eq!(
            choose(&["No.", safe, "Yes please, don't show this message again."]),
            Some(2)
        );
        assert_eq!(choose(&[safe, safe]), None);
        assert_eq!(choose(&["Yes please."]), None);
    }
}

#[test]
fn shanks_needs_both_destinations_and_gliders_need_a_known_pad() {
    let mut edge = TransportEdge {
        kind: TransportKind::Boat,
        loc_id: 518,
        to: WorldTile::new(3047, 3235, 0),
        ..npc_edge()
    };
    let routes = [
        TransportEdge {
            to: WorldTile::new(2680, 3150, 0),
            ..edge.clone()
        },
        edge.clone(),
    ];
    let leg = Leg::Transport {
        edge: Box::new(edge.clone()),
    };
    let page = choices(&[
        "Khazard Port please.",
        "Port Sarim please.",
        "Nowhere just at the moment thanks.",
    ]);
    let choose = |routes: &[TransportEdge]| {
        hop_dialog_choice(&leg, None, Some(GraphView::owned(routes)), &page)
    };
    assert_eq!(choose(&routes), Some(2));
    assert_eq!(choose(&routes[1..]), None);
    edge.kind = TransportKind::Glider;
    assert_eq!(dest_map_component(&edge), None);
    edge.to = WorldTile::new(2465, 3501, 3);
    assert_eq!(dest_map_component(&edge), Some(825));
}

#[test]
fn guidor_continues_only_catalog_pages_on_both_leaves() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(api::ClientRevision::R289).expect("289 data");
    for loc_id in [2050, 2051] {
        let edge = TransportEdge {
            loc_id,
            option: 1,
            ..chance_dialogue_edge()
        };
        let (mut run, mut options) = npc_run(20, &edge);
        options.crossing_dialogues = data.crossing_dialogues();
        let mut driver = RecordingDriver::default();
        let mut hop = npc_hop(&edge, 1);
        for (component, text) in [(101, "Unrelated dialogue."), (102, "You may now pass.")] {
            let mut snapshot = ready_snapshot(2, edge.at);
            snapshot.seed_main_modal(-1, vec![chat_widget(100, component, 6)]);
            snapshot.seed_chat_modal(100, vec![text.to_owned()]);
            snapshot.seed_chat_options(Vec::new(), component);
            assert!(run
                .drive_hop_dialogue(&mut driver, &snapshot, &mut hop, &edge, &mut options)
                .is_none());
        }
        assert_eq!(driver.native_dispatches, [102]);
    }
}

#[test]
fn generated_door_choice_precedes_toll_fallback_without_matching_npc_ids() {
    let mut edge = TransportEdge {
        kind: TransportKind::Door,
        loc_id: 2882,
        option: 1,
        ..chance_dialogue_edge()
    };
    let (mut run, mut options) = npc_run(20, &edge);
    let mut rows = chance_dialogue_rows();
    let row = &mut Arc::make_mut(&mut rows)[0];
    row.loc_id = edge.loc_id;
    row.op = 1;
    options.crossing_dialogues = Some(rows);
    let mut driver = RecordingDriver::default();
    let mut hop = npc_hop(&edge, 1);
    let mut snapshot = ready_snapshot(2, edge.at);
    snapshot.seed_main_modal(-1, vec![chat_widget(200, 201, 6), chat_widget(200, 202, 6)]);
    snapshot.seed_chat_modal(200, Vec::new());
    snapshot.seed_chat_options(
        vec![
            api::snapshot::ChatOptionView {
                component_id: 201,
                text: "Yes, board.".to_owned(),
            },
            api::snapshot::ChatOptionView {
                component_id: 202,
                text: "No thanks.".to_owned(),
            },
        ],
        -1,
    );
    assert!(run
        .drive_hop_dialogue(&mut driver, &snapshot, &mut hop, &edge, &mut options)
        .is_none());
    assert_eq!(driver.native_dispatches, [201]);
    edge.kind = TransportKind::Boat;
    assert!(crossing_dialogue(&edge, &options).is_none());
}

fn chance_dialogue_rows() -> Arc<[api::crossing_dialogue::CrossingDialogue]> {
    use api::crossing_dialogue::*;
    Arc::from([CrossingDialogue {
        loc: Arc::from("chance_cart"),
        loc_id: 2684,
        op: 2,
        source: Arc::from("scripts/fixture.rs2:1-20"),
        when: Arc::from([]),
        unless: Arc::from([]),
        answers: Arc::from([Answer {
            steps: Arc::from([
                Step::Page {
                    speaker: Speaker::Box,
                    lines: Arc::from([Arc::from("Inspecting cart.")]),
                    source: Arc::from("scripts/fixture.rs2:2"),
                },
                Step::Choice {
                    options: Arc::from([Arc::from("Yes, board."), Arc::from("No thanks.")]),
                    pick: 0,
                    source: Arc::from("scripts/fixture.rs2:3"),
                },
            ]),
            writes: Arc::from([]),
            when: Arc::from([]),
            unless: Arc::from([]),
            then: Then::Crosses,
            retry: Some(ChanceRetry {
                failure_messages: Arc::from([Arc::from("You slip back off the cart.")]),
                failure_damage: 2,
                source: Arc::from("scripts/fixture.rs2:10"),
            }),
        }]),
    }])
}

fn ready_snapshot(tick: u32, tile: WorldTile) -> GameSnapshot {
    let mut snap = seeded_snapshot(tick);
    snap.seed_attached(true);
    snap.seed_tile(tile);
    snap.seed_scene(api::snapshot::SceneView {
        available: true,
        base_x: 3264,
        base_z: 9376,
        level: 0,
        width: 104,
        height: 104,
        collision_flags: vec![0; 104 * 104].into(),
    });
    snap
}

fn chance_snapshot(tick: u32, tile: WorldTile, hp_effective: i32) -> GameSnapshot {
    let mut snap = ready_snapshot(tick, tile);
    snap.seed_locs(vec![api::snapshot::LocView {
        typecode: 1,
        info: 10,
        id: 2684,
        name: Some("Cart".to_owned()),
        description: None,
        actions: vec![Some("Look".to_owned()), Some("Search".to_owned())],
        tile: WorldTile {
            x: 3303,
            z: 9417,
            level: 0,
        },
        distance: 1,
        layer: api::snapshot::LocLayer::Ground,
        shape: 10,
        angle: 0,
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: true,
        block_range: false,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }]);
    snap.seed_stats(vec![api::snapshot::StatView {
        index: 3,
        name: "Hitpoints".to_owned(),
        effective: hp_effective,
        base: 10,
        xp: 1154,
        used: true,
    }]);
    snap
}

#[test]
fn chance_dialogue_retries_after_failure_line_and_succeeds_on_second_attempt() {
    let edge = chance_dialogue_edge();
    let takeoff = edge.takeoff.expect("takeoff");
    let mut options = TravelOptions {
        budget_ticks_per_hop: 20,
        crossing_dialogues: Some(chance_dialogue_rows()),
        ..TravelOptions::default()
    };
    let mut run = FollowRun::start(
        Route {
            legs: vec![Leg::Transport {
                edge: Box::new(edge.clone()),
            }],
            dest: edge.to,
            ticks: 4.0,
        },
        &options,
    );
    let mut driver = RecordingDriver::default();
    let mut essence = None;

    let s1 = chance_snapshot(1, takeoff, 10);
    assert!(run
        .step(&mut driver, &s1, &mut options, &mut essence)
        .is_none());
    assert_eq!(driver.menu_actions.len(), 1, "initial cart op2 sent");

    let mut s2 = chance_snapshot(2, takeoff, 10);
    s2.seed_main_modal(-1, vec![chat_widget(100, 101, 6)]);
    s2.seed_chat_modal(100, vec!["Inspecting cart.".to_owned()]);
    s2.seed_chat_options(Vec::new(), 101);
    assert!(run
        .step(&mut driver, &s2, &mut options, &mut essence)
        .is_none());
    assert_eq!(driver.native_dispatches, vec![101], "mesbox continued");

    let mut s3 = chance_snapshot(3, takeoff, 10);
    s3.seed_main_modal(-1, vec![chat_widget(200, 201, 6), chat_widget(200, 202, 6)]);
    s3.seed_chat_modal(200, Vec::new());
    s3.seed_chat_options(
        vec![
            api::snapshot::ChatOptionView {
                component_id: 201,
                text: "Yes, board.".to_owned(),
            },
            api::snapshot::ChatOptionView {
                component_id: 202,
                text: "No thanks.".to_owned(),
            },
        ],
        -1,
    );
    assert!(run
        .step(&mut driver, &s3, &mut options, &mut essence)
        .is_none());
    assert_eq!(driver.native_dispatches, vec![101, 201], "choice answered");

    let mut s4 = chance_snapshot(4, takeoff, 8);
    s4.seed_chat_lines(vec![api::snapshot::ChatLineView {
        type_: 0,
        username: None,
        text: "You slip back off the cart.".to_owned(),
        sequence: 1,
    }]);
    assert!(run
        .step(&mut driver, &s4, &mut options, &mut essence)
        .is_none());
    assert_eq!(
        driver.menu_actions.len(),
        2,
        "cart op2 resent after chance failure"
    );

    let mut s5 = chance_snapshot(5, takeoff, 8);
    s5.seed_main_modal(-1, vec![chat_widget(200, 201, 6), chat_widget(200, 202, 6)]);
    s5.seed_chat_modal(200, Vec::new());
    s5.seed_chat_options(
        vec![
            api::snapshot::ChatOptionView {
                component_id: 201,
                text: "Yes, board.".to_owned(),
            },
            api::snapshot::ChatOptionView {
                component_id: 202,
                text: "No thanks.".to_owned(),
            },
        ],
        -1,
    );
    s5.seed_chat_lines(vec![api::snapshot::ChatLineView {
        type_: 0,
        username: None,
        text: "You slip back off the cart.".to_owned(),
        sequence: 1,
    }]);
    assert!(run
        .step(&mut driver, &s5, &mut options, &mut essence)
        .is_none());
    assert_eq!(
        driver.native_dispatches,
        vec![101, 201, 201],
        "choice re-answered on retry"
    );

    let s6 = chance_snapshot(6, edge.to, 8);
    match run.step(&mut driver, &s6, &mut options, &mut essence) {
        Some(TravelOutcome::Arrived { at }) => assert_eq!(at, edge.to),
        other => panic!("expected Arrived after successful retry, got {other:?}"),
    }
}

#[test]
fn chance_dialogue_stops_retrying_when_hitpoints_would_not_survive_failure_damage() {
    let edge = chance_dialogue_edge();
    let takeoff = edge.takeoff.expect("takeoff");
    let mut options = TravelOptions {
        budget_ticks_per_hop: 20,
        crossing_dialogues: Some(chance_dialogue_rows()),
        ..TravelOptions::default()
    };
    let mut run = FollowRun::start(
        Route {
            legs: vec![Leg::Transport {
                edge: Box::new(edge.clone()),
            }],
            dest: edge.to,
            ticks: 4.0,
        },
        &options,
    );
    let mut driver = RecordingDriver::default();
    let mut essence = None;

    let s1 = chance_snapshot(1, takeoff, 4);
    assert!(run
        .step(&mut driver, &s1, &mut options, &mut essence)
        .is_none());
    assert_eq!(driver.menu_actions.len(), 1);

    let mut s2 = chance_snapshot(2, takeoff, 2);
    s2.seed_chat_lines(vec![api::snapshot::ChatLineView {
        type_: 0,
        username: None,
        text: "You slip back off the cart.".to_owned(),
        sequence: 1,
    }]);
    match run.step(&mut driver, &s2, &mut options, &mut essence) {
        Some(TravelOutcome::Stalled { .. }) => {}
        other => panic!("expected Stalled on low HP, got {other:?}"),
    }
    assert_eq!(
        driver.menu_actions.len(),
        1,
        "must not resend when HP <= damage"
    );
}
