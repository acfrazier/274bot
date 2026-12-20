use super::*;

fn tile(x: i32, z: i32, level: i32) -> WorldTile {
    WorldTile { x, z, level }
}

fn edge(kind: TransportKind, at: WorldTile, to: WorldTile) -> TransportEdge {
    TransportEdge {
        kind,
        at,
        to,
        loc_id: 7,
        option: 1,
        ticks: 1,
        ..cart_shape()
    }
}

fn cart_shape() -> TransportEdge {
    TransportEdge {
        kind: TransportKind::Npc,
        at: tile(3201, 3201, 0),
        to: tile(3300, 3200, 0),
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

fn snapshot_at(tile: WorldTile) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_attached(true);
    snapshot.seed_tick(10);
    snapshot.seed_tile(tile);
    snapshot
}

fn eval_at(arm: &ArrivedArm, here: WorldTile) -> bool {
    arm.eval(&ReadContext::new(&snapshot_at(here)))
}

#[test]
fn radius_arm_requires_level_and_chebyshev() {
    let arm = ArrivedArm::Radius {
        to: tile(100, 100, 1),
        radius: 2,
    };
    assert!(eval_at(&arm, tile(102, 98, 1)));
    assert!(!eval_at(&arm, tile(103, 100, 1)));
    assert!(!eval_at(&arm, tile(100, 100, 0)));
}

#[test]
fn door_dir_arm_requires_crossed_side_and_radius() {
    let arm = ArrivedArm::DoorDir {
        at: tile(100, 100, 0),
        to: tile(100, 101, 0),
        dir: Some(DoorDir::N),
        close_enough: 1,
    };
    assert!(eval_at(&arm, tile(100, 101, 0)));
    assert!(!eval_at(&arm, tile(100, 100, 0)));
    assert!(!eval_at(&arm, tile(100, 103, 0)));
}

#[test]
fn door_dir_none_short_hop_requires_exact_landing() {
    let arm = ArrivedArm::DoorDirNone {
        at: tile(100, 100, 0),
        to: tile(100, 101, 0),
        close_enough: 2,
    };
    assert!(eval_at(&arm, tile(100, 101, 0)));
    assert!(!eval_at(&arm, tile(100, 100, 0)));
}

#[test]
fn door_dir_none_far_hop_keeps_radius() {
    let arm = ArrivedArm::DoorDirNone {
        at: tile(100, 100, 0),
        to: tile(100, 110, 0),
        close_enough: 2,
    };
    assert!(eval_at(&arm, tile(100, 109, 0)));
    assert!(!eval_at(&arm, tile(100, 107, 0)));
}

#[test]
fn player_delta_arm_requires_moved_and_radius() {
    let arm = ArrivedArm::PlayerDelta {
        landing: Some((tile(100, 100, 0), tile(105, 100, 0))),
        close_enough: 1,
    };
    assert!(eval_at(&arm, tile(105, 100, 0)));
    assert!(!eval_at(&arm, tile(100, 100, 0)));
}

#[test]
fn vertical_arm_requires_dest_level_and_footprint() {
    let arm = ArrivedArm::Vertical {
        footprint: (tile(100, 100, 0), 2, 1),
        radius: 1,
        dest_level: 1,
    };
    assert!(eval_at(&arm, tile(102, 100, 1)));
    assert!(!eval_at(&arm, tile(100, 100, 0)));
    assert!(!eval_at(&arm, tile(103, 100, 1)));
}

#[test]
fn essence_entry_and_exit_branches() {
    assert!(eval_at(&ArrivedArm::EssenceEntry, tile(2900, 4800, 0)));
    assert!(!eval_at(&ArrivedArm::EssenceEntry, tile(100, 100, 0)));
    let exit = ArrivedArm::EssenceExit {
        to: tile(100, 100, 0),
    };
    assert!(eval_at(&exit, tile(100, 100, 0)));
    assert!(!eval_at(&exit, tile(103, 100, 0)));
}

#[test]
fn build_arrived_arm_preserves_branch_priority() {
    let mut hop_edge = edge(TransportKind::Door, tile(100, 100, 0), tile(100, 101, 0));
    hop_edge.dir = Some(DoorDir::N);
    hop_edge.takeoff = Some(tile(100, 100, 0));
    let mut hop = TransportHop::new(
        Leg::Transport {
            edge: std::sync::Arc::new(hop_edge.clone()),
        },
        tile(100, 101, 0),
        tile(100, 100, 0),
        &snapshot_at(tile(100, 100, 0)),
    );
    hop.sent_tile = Some(tile(100, 100, 0));
    let options = TravelOptions::default();
    let arm = build_arrived_arm(
        &snapshot_at(tile(100, 100, 0)),
        &hop,
        &hop_edge,
        1,
        &options,
    );
    assert!(matches!(
        arm,
        ArrivedArm::Radius {
            to,
            radius: 0,
        } if to == tile(100, 101, 0)
    ));
    assert!(eval_at(&arm, tile(100, 101, 0)));
    assert!(!eval_at(&arm, tile(100, 100, 0)));

    let teleport = edge(TransportKind::Teleport, tile(0, 0, 0), tile(100, 100, 0));
    let arm = build_arrived_arm(&snapshot_at(tile(0, 0, 0)), &hop, &teleport, 1, &options);
    assert!(matches!(arm, ArrivedArm::Radius { radius: 2, .. }));
}
