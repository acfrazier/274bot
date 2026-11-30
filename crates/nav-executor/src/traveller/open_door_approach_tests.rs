use super::*;
use crate::TransportRefusal;

fn fixture(open: bool) -> (Client, GameSnapshot, FollowRec, Route) {
    let mut client = scene_client();
    plant_door_at(&mut client, open, 1, 2);
    let snapshot = snap_at(&mut client, 0, 2);
    let edge = TransportEdge {
        at: WorldTile {
            x: 3202,
            z: 3202,
            level: 0,
        },
        to: WorldTile {
            x: 3203,
            z: 3202,
            level: 0,
        },
        open_loc_id: Some(1531),
        ..door_edge()
    };
    let route = Route {
        dest: edge.to,
        ticks: 2.0,
        legs: vec![
            walk_leg(&[(3200, 3202), (3201, 3202)]),
            Leg::Transport {
                edge: Box::new(edge),
            },
        ],
    };
    let driver = FollowRec {
        route: Some((0, 2)),
        reject_to: Some((1, 2)),
        ..FollowRec::default()
    };
    (client, snapshot, driver, route)
}

#[test]
fn open_leaf_on_packed_approach_walks_through_without_waiting_for_door_reset() {
    // Wizards Tower: a prior Open moves the diagonal leaf onto the route's
    // final approach tile. The live path to the far side remains clear.
    let (mut client, mut snapshot, mut driver, route) = fixture(true);
    let mut traveller = Traveller::new();
    let mut options = TravelOptions::default();
    assert!(traveller
        .follow(&mut driver, &snapshot, route.clone(), &mut options)
        .is_none());
    assert_eq!(
        driver.walked,
        vec![(3, 2)],
        "use the next door leg on the first observed tick"
    );
    assert_eq!(driver.loc_ops, 0, "never Close the open leaf");

    plant_player(&mut client, 3, 2);
    bump_rebuild(&mut client, &mut snapshot);
    assert_eq!(
        traveller.follow(&mut driver, &snapshot, route, &mut options),
        Some(TravelOutcome::Arrived {
            at: WorldTile {
                x: 3203,
                z: 3202,
                level: 0
            }
        }),
    );
}

#[test]
fn blocked_approach_requires_the_matching_open_leaf_and_next_door_leg() {
    for case in [
        "closed",
        "unrelated leaf",
        "exact takeoff",
        "ladder",
        "later door",
    ] {
        let (_, snapshot, mut driver, mut route) = fixture(case != "closed");
        let Leg::Transport { edge } = &mut route.legs[1] else {
            unreachable!()
        };
        match case {
            "closed" => {}
            "unrelated leaf" => edge.open_loc_id = Some(999),
            "exact takeoff" => {
                edge.takeoff = Some(WorldTile {
                    x: 3201,
                    z: 3202,
                    level: 0,
                })
            }
            "ladder" => edge.kind = TransportKind::Ladder,
            "later door" => route
                .legs
                .insert(1, walk_leg(&[(3201, 3202), (3202, 3202)])),
            _ => unreachable!(),
        }
        let mut traveller = Traveller::new();
        let mut options = TravelOptions::default();
        for _ in 0..3 {
            assert!(traveller
                .follow(&mut driver, &snapshot, route.clone(), &mut options)
                .is_none());
        }
        assert!(
            driver.walked.is_empty(),
            "{case}: keep the required approach"
        );
        assert_eq!(
            driver.loc_ops, 0,
            "{case}: do not bypass or operate the door"
        );
    }
}

#[test]
fn an_open_leaf_does_not_skip_the_remaining_walk_distance() {
    let (mut client, _, mut driver, mut route) = fixture(true);
    let snapshot = snap_at(&mut client, 0, 2);
    route.legs[0] = walk_leg(&[(3200, 3202), (3201, 3202), (3202, 3202)]);
    client.world.del_wall(0, 1, 2);
    plant_door_at(&mut client, true, 2, 2);
    let mut snapshot = snapshot;
    bump_rebuild(&mut client, &mut snapshot);
    driver.reject_to = Some((2, 2));
    let mut traveller = Traveller::new();
    let mut options = TravelOptions::default();
    assert!(traveller
        .follow(&mut driver, &snapshot, route, &mut options)
        .is_none());
    assert_eq!(
        driver.walked,
        vec![(1, 2)],
        "walk toward the door before its blocked stand"
    );
    assert_eq!(driver.loc_ops, 0);
}

#[test]
fn open_leaf_with_unreachable_far_side_keeps_the_approach_until_it_clears() {
    let (mut client, mut snapshot, mut driver, route) = fixture(true);
    client.collision[0].flags[3][2] |= client::dash3d::CollisionFlag::SQ_BLOCKED;
    bump_rebuild(&mut client, &mut snapshot);
    let mut traveller = Traveller::new();
    let mut options = TravelOptions::default();
    for _ in 0..3 {
        bump_rebuild(&mut client, &mut snapshot);
        assert!(traveller
            .follow(&mut driver, &snapshot, route.clone(), &mut options)
            .is_none());
        assert_eq!(traveller.follow.as_ref().unwrap().leg_index, 0);
    }
    assert!(driver.walked.is_empty(), "do not commit the next door leg");
    assert_eq!(driver.loc_ops, 0, "never Close the leaf to clear a path");

    client.collision[0].flags[3][2] &= !client::dash3d::CollisionFlag::SQ_BLOCKED;
    bump_rebuild(&mut client, &mut snapshot);
    assert!(traveller
        .follow(&mut driver, &snapshot, route, &mut options)
        .is_none());
    assert_eq!(driver.walked, vec![(3, 2)]);
}
fn blocked_leaf_fixture(angle: i32) -> (Client, GameSnapshot, FollowRec, Route) {
    let mut client = scene_client();
    plant_door_at(&mut client, true, 2, 2);
    let typecode = 0x4000_0000 + (1531 << 14) + 2 + (2 << 7);
    client
        .world
        .set_wall(0, 2, 2, 0, 0, 0, typecode, angle << 6, 0, 0, 0, 0);
    let (dx, dz) = [(-1, 0), (0, 1), (1, 0), (0, -1)][angle as usize];
    let next = (2 + dx, 2 + dz);
    for column in &mut client.collision[0].flags {
        column.fill(client::dash3d::CollisionFlag::SQ_BLOCKED);
    }
    client.collision[0].flags[2][2] = 0;
    client.collision[0].flags[next.0 as usize][next.1 as usize] = 0;
    client.collision[0].add_wall(2, 2, 0, angle, false);
    let snapshot = snap_at(&mut client, 2, 2);
    let route = Route {
        dest: WorldTile {
            x: 3200 + next.0,
            z: 3200 + next.1,
            level: 0,
        },
        ticks: 1.0,
        legs: vec![walk_leg(&[(3202, 3202), (3200 + next.0, 3200 + next.1)])],
    };
    let driver = FollowRec {
        route: Some((2, 2)),
        reject_to: Some(next),
        ..FollowRec::default()
    };
    (client, snapshot, driver, route)
}

#[test]
fn a_swung_leaf_blocking_the_departure_step_is_closed_once_then_walked() {
    for angle in 0..4 {
        let (mut client, mut snapshot, mut driver, route) = blocked_leaf_fixture(angle);
        let mut traveller = Traveller::new();
        let mut options = TravelOptions::default();
        for _ in 0..3 {
            assert!(traveller
                .follow(&mut driver, &snapshot, route.clone(), &mut options)
                .is_none());
        }
        assert_eq!(driver.loc_ops, 1, "angle {angle}: Close the blocking face");
        assert!(driver.walked.is_empty(), "wait for the live wall change");
        bump_rebuild(&mut client, &mut snapshot);
        assert!(traveller
            .follow(&mut driver, &snapshot, route.clone(), &mut options)
            .is_none());
        assert_eq!(driver.loc_ops, 1, "an unanswered Close is not repeated");

        client.world.del_wall(0, 2, 2);
        client.collision[0].flags[2][2] = 0;
        let next = driver.reject_to.take().expect("blocked step");
        client.collision[0].flags[next.0 as usize][next.1 as usize] = 0;
        bump_rebuild(&mut client, &mut snapshot);
        assert!(traveller
            .follow(&mut driver, &snapshot, route.clone(), &mut options)
            .is_none());
        assert_eq!(driver.walked, vec![next]);
        plant_player(&mut client, next.0, next.1);
        bump_rebuild(&mut client, &mut snapshot);
        assert_eq!(
            traveller.follow(&mut driver, &snapshot, route, &mut options),
            Some(TravelOutcome::Arrived {
                at: WorldTile {
                    x: 3200 + next.0,
                    z: 3200 + next.1,
                    level: 0,
                },
            })
        );
    }
}

#[test]
fn a_non_door_blocking_the_same_departure_step_is_not_operated() {
    let (mut client, _, mut driver, route) = blocked_leaf_fixture(3);
    let cache = Arc::get_mut(&mut client.cache).expect("sole cache owner");
    cache.locs[1531].name = "Wall".into();
    cache.locs[1531].op.clear();
    let mut snapshot = snap_at(&mut client, 2, 2);
    bump_rebuild(&mut client, &mut snapshot);
    let mut traveller = Traveller::new();
    let mut options = TravelOptions::default();
    for _ in 0..3 {
        assert!(traveller
            .follow(&mut driver, &snapshot, route.clone(), &mut options)
            .is_none());
    }
    assert_eq!(driver.loc_ops, 0);
    assert!(driver.walked.is_empty());
}

#[test]
fn an_unanswered_leaf_close_expires_without_repeating_the_operation() {
    let (mut client, mut snapshot, mut driver, route) = blocked_leaf_fixture(3);
    let mut traveller = Traveller::new();
    let mut options = TravelOptions::default();
    assert!(traveller
        .follow(&mut driver, &snapshot, route.clone(), &mut options)
        .is_none());
    for loc_id in [1532, 1531, 1532] {
        bump_rebuild(&mut client, &mut snapshot);
        let mut locs = snapshot.locs().to_vec();
        locs.iter_mut().find(|loc| loc.id == 1531).unwrap().id = loc_id;
        snapshot.seed_locs(locs);
        assert!(traveller
            .follow(&mut driver, &snapshot, route.clone(), &mut options)
            .is_none());
    }
    bump_rebuild(&mut client, &mut snapshot);
    assert_eq!(
        traveller.follow(&mut driver, &snapshot, route.clone(), &mut options),
        Some(TravelOutcome::Stalled {
            at: WorldTile {
                x: 3202,
                z: 3202,
                level: 0,
            },
            aiming: route.dest,
            why: HopFailure::EndBlocked,
            tries: 0,
            last_refusal: Some(TransportRefusal::DoorLeafCloseDidNotClear {
                loc_id: 1531,
                tile: WorldTile {
                    x: 3202,
                    z: 3202,
                    level: 0,
                },
            }),
        })
    );
    assert_eq!(driver.loc_ops, 1);
}

#[test]
fn leaf_close_requires_a_blocked_departure_across_its_exact_live_face() {
    for case in ["clear collision", "other face", "ground loc", "other tile"] {
        let (mut client, mut snapshot, mut driver, route) = blocked_leaf_fixture(3);
        let mut locs = snapshot.locs().to_vec();
        let leaf = locs.iter_mut().find(|loc| loc.id == 1531).unwrap();
        match case {
            "clear collision" => {
                client.collision[0].flags[2][2] = 0;
                client.collision[0].flags[2][1] = 0;
                bump_rebuild(&mut client, &mut snapshot);
            }
            "other face" => leaf.angle = 1,
            "ground loc" => leaf.layer = api::snapshot::LocLayer::Ground,
            "other tile" => leaf.tile.x += 1,
            _ => unreachable!(),
        }
        snapshot.seed_locs(locs);
        let mut traveller = Traveller::new();
        let mut options = TravelOptions::default();
        assert!(traveller
            .follow(&mut driver, &snapshot, route, &mut options)
            .is_none());
        assert_eq!(driver.loc_ops, 0, "{case}: leave the loc alone");
    }
}

#[test]
fn an_unanswered_leaf_close_after_earlier_hops_ends_through_the_budget_with_detail() {
    let (mut client, _, mut driver, _) = blocked_leaf_fixture(3);
    let mut snapshot = snap_at(&mut client, 2, 3);
    driver.reject_far = true;
    let route = Route {
        dest: WorldTile {
            x: 3202,
            z: 3200,
            level: 0,
        },
        ticks: 3.0,
        legs: vec![
            walk_leg(&[(3202, 3203), (3202, 3202)]),
            walk_leg(&[(3202, 3202), (3202, 3201), (3202, 3200)]),
        ],
    };
    let mut traveller = Traveller::new();
    let mut options = TravelOptions {
        budget_ticks_per_hop: 4,
        ..TravelOptions::default()
    };
    assert!(traveller
        .follow(&mut driver, &snapshot, route.clone(), &mut options)
        .is_none());
    assert_eq!(driver.walked, vec![(2, 2)]);
    plant_player(&mut client, 2, 2);
    let mut outcome = None;
    for _ in 0..12 {
        bump_rebuild(&mut client, &mut snapshot);
        outcome = traveller.follow(&mut driver, &snapshot, route.clone(), &mut options);
        if outcome.is_some() {
            break;
        }
    }
    assert_eq!(
        outcome,
        Some(TravelOutcome::Stalled {
            at: WorldTile {
                x: 3202,
                z: 3202,
                level: 0,
            },
            aiming: WorldTile {
                x: 3202,
                z: 3201,
                level: 0,
            },
            why: HopFailure::Dropped,
            tries: 0,
            last_refusal: Some(TransportRefusal::DoorLeafCloseDidNotClear {
                loc_id: 1531,
                tile: WorldTile {
                    x: 3202,
                    z: 3202,
                    level: 0,
                },
            }),
        })
    );
    assert_eq!(driver.loc_ops, 1);
}
