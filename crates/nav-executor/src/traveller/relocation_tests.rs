//! The follow ends with [`TravelOutcome::Relocated`] when the server moves the
//! player while the follow walks, and never for the follow's own hops.
use super::*;

fn long_walk() -> Route {
    let tiles: Vec<(i32, i32)> = (0..=60).map(|x| (3200 + x, 3200)).collect();
    Route {
        legs: vec![walk_leg(&tiles)],
        dest: WorldTile {
            x: 3260,
            z: 3200,
            level: 0,
        },
        ticks: 30.0,
    }
}

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

/// A walk with the player standing at scene (0, 0), the first walk sent and
/// the follow's first watch of the player's tile taken.
fn walking() -> (Client, GameSnapshot, FollowRec, Traveller, Route) {
    let mut c = scene_client();
    let snap = snap_at(&mut c, 0, 0);
    let mut rec = FollowRec {
        route: Some((0, 0)),
        ..FollowRec::default()
    };
    let mut t = Traveller::new();
    let route = long_walk();
    let mut options = TravelOptions::default();
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    assert_eq!(rec.walked.len(), 1, "the walk is in flight");
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    (c, snap, rec, t, route)
}

#[test]
fn a_jump_during_a_walk_ends_the_follow_as_relocated() {
    let (mut c, mut snap, mut rec, mut t, route) = walking();
    let mut options = TravelOptions::default();
    // The first poll after the send sees the player two tiles on: walking.
    plant_player(&mut c, 2, 0);
    bump_rebuild(&mut c, &mut snap);
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    // The Monkey Madness knock-out: the next observed tick shows the player
    // in the jail cell, far beyond what running covers in one tick.
    plant_player(&mut c, 70, 90);
    bump_rebuild(&mut c, &mut snap);
    let sends = rec.walked.len();
    assert_eq!(
        t.follow(&mut rec, &snap, route, &mut options),
        Some(TravelOutcome::Relocated {
            from: tile(3202, 3200),
            at: tile(3270, 3290),
        })
    );
    assert_eq!(
        rec.walked.len(),
        sends,
        "nothing is sent toward the old goal"
    );
    assert!(t.follow.is_none(), "the run is cleared with the outcome");
}

#[test]
fn a_plane_change_during_a_walk_ends_the_follow_as_relocated() {
    let (mut c, mut snap, mut rec, mut t, route) = walking();
    let mut options = TravelOptions::default();
    plant_player(&mut c, 1, 0);
    bump_rebuild(&mut c, &mut snap);
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    c.minusedlevel = 1;
    bump_rebuild(&mut c, &mut snap);
    assert_eq!(
        t.follow(&mut rec, &snap, route, &mut options),
        Some(TravelOutcome::Relocated {
            from: tile(3201, 3200),
            at: WorldTile {
                x: 3201,
                z: 3200,
                level: 1
            },
        })
    );
}

#[test]
fn running_speed_is_not_a_relocation() {
    let (mut c, mut snap, mut rec, mut t, route) = walking();
    let mut options = TravelOptions::default();
    // Two tiles per observed tick, from tick to tick, for twenty ticks.
    for step in 1..=20 {
        plant_player(&mut c, 2 * step, 0);
        bump_rebuild(&mut c, &mut snap);
        assert_eq!(
            t.follow(&mut rec, &snap, route.clone(), &mut options),
            None,
            "step {step}"
        );
    }
}

#[test]
fn a_gap_between_polls_widens_what_walking_covers() {
    let (mut c, mut snap, mut rec, mut t, route) = walking();
    let mut options = TravelOptions::default();
    // Four observed ticks pass without a poll: running covers 2 * (4 + 1)
    // tiles at most (one tick of slack), so ten tiles is a walk.
    for _ in 0..3 {
        bump_rebuild(&mut c, &mut snap);
    }
    plant_player(&mut c, 10, 0);
    bump_rebuild(&mut c, &mut snap);
    assert_eq!(t.follow(&mut rec, &snap, route, &mut options), None);
    // The same gap and eleven tiles is a jump.
    let (mut c, mut snap, mut rec, mut t, route) = walking();
    for _ in 0..3 {
        bump_rebuild(&mut c, &mut snap);
    }
    plant_player(&mut c, 11, 0);
    bump_rebuild(&mut c, &mut snap);
    assert!(matches!(
        t.follow(&mut rec, &snap, route, &mut options),
        Some(TravelOutcome::Relocated { .. })
    ));
}

#[test]
fn a_ladder_the_follow_climbs_is_not_a_relocation() {
    // A walk leg, then the ladder. The follow sends the Climb itself, so the
    // jump to the other plane is the hop's own landing.
    let mut c = scene_client();
    plant_loc(&mut c, 1748, "Ladder", "Climb-up", 2, 4);
    let mut snap = snap_at(&mut c, 0, 3);
    let mut loc = snap.locs()[0].clone();
    loc.tile.level = 0;
    snap.seed_locs(vec![loc]);
    let mut edge = ladder_edge();
    edge.at = tile(3202, 3204);
    edge.to = WorldTile {
        x: 3202,
        z: 3204,
        level: 1,
    };
    edge.loc_id = 1748;
    edge.open_loc_id = None;
    let landing = WorldTile {
        x: 3202,
        z: 3203,
        level: 1,
    };
    let route = Route {
        legs: vec![
            walk_leg(&[(3200, 3203), (3201, 3203), (3202, 3203)]),
            Leg::Transport {
                edge: Box::new(edge),
            },
        ],
        dest: landing,
        ticks: 5.0,
    };
    let mut rec = FollowRec {
        route: Some((0, 3)),
        ..FollowRec::default()
    };
    let mut t = Traveller::new();
    let mut options = TravelOptions {
        close_enough: 0,
        ..TravelOptions::default()
    };
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    // Walk the leg two tiles in a tick; the ladder is then sent.
    plant_player(&mut c, 2, 3);
    bump_rebuild(&mut c, &mut snap);
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    assert_eq!(rec.loc_ops, 1, "the follow sent the Climb");
    // The landing is one tick after the send, on the next plane, far from the
    // walk's last tile by the rule's measure.
    c.minusedlevel = 1;
    plant_player(&mut c, 2, 3);
    bump_rebuild(&mut c, &mut snap);
    assert_eq!(
        t.follow(&mut rec, &snap, route, &mut options),
        Some(TravelOutcome::Arrived { at: landing })
    );
}

#[test]
fn a_jump_during_a_transport_approach_ends_the_follow_as_relocated() {
    let mut c = scene_client();
    plant_ladder(&mut c, Some("Climb"));
    let mut snap = snap_at(&mut c, 0, 0);
    let mut rec = FollowRec {
        route: Some((0, 0)),
        ..FollowRec::default()
    };
    let mut t = Traveller::new();
    let route = Route {
        legs: vec![Leg::Transport {
            edge: Box::new(ladder_edge()),
        }],
        dest: tile(3202, 3205),
        ticks: 2.0,
    };
    let mut options = TravelOptions::default();
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    assert!(
        t.follow
            .as_ref()
            .and_then(|run| run.transport.as_ref())
            .is_some_and(|hop| hop.approach.is_some()),
        "the ladder's approach walk is in flight"
    );
    plant_player(&mut c, 1, 1);
    bump_rebuild(&mut c, &mut snap);
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    plant_player(&mut c, 70, 90);
    bump_rebuild(&mut c, &mut snap);
    assert_eq!(
        t.follow(&mut rec, &snap, route, &mut options),
        Some(TravelOutcome::Relocated {
            from: tile(3201, 3201),
            at: tile(3270, 3290),
        })
    );
    assert_eq!(rec.loc_ops, 0, "the ladder was never clicked");
}
