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

    // Armed polls accrue the approach clock.
    for tick in 2..=4 {
        let snapshot = seeded_snapshot(tick);
        assert!(matches!(
            run.poll_npc_hop_precheck(&mut driver, &snapshot, &mut hop, &mut options),
            Some(Poll::Watching)
        ));
        assert_eq!(hop.npc_recovery.waited, tick - 1, "armed tick {tick}");
    }

    // The interaction is sent on tick 4: the approach disarms and the
    // crossing clock restarts from the send.
    record_npc_sent(&mut hop, edge.at, 0, 4);
    assert_eq!(
        hop.ticks_waited.get(),
        0,
        "the crossing clock starts at the send"
    );

    // Unarmed polls never burn the approach budget.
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

    // The crossing spends its own budget and expires past it.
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
