//! Regressions for the shared Quester target chooser (DIAG-COOK-HEADED):
//! reachable in-area targets ranked by walking distance, live re-resolution
//! while chasing, "I can't reach that!" re-picks, and opportunistic retargets.

use super::*;

/// A live reach view flooded from `player` over a `size`-square open scene at
/// `base`, with collision `flags` OR-ed onto tiles (pens, fence walls).
fn flood_view(
    base: WorldTile,
    size: i32,
    flags: &[(WorldTile, i32)],
    player: WorldTile,
) -> api::query::ReachQueryView {
    let mut scene = api::snapshot::SceneView {
        available: true,
        base_x: base.x,
        base_z: base.z,
        level: 0,
        width: size,
        height: size,
        collision_flags: vec![0; (size * size) as usize],
    };
    for (tile, flag) in flags {
        let index = ((tile.x - base.x) * size + tile.z - base.z) as usize;
        scene.collision_flags[index] |= flag;
    }
    let flood = api::query::SceneQuery::new(&scene, Some(player)).flood_reach();
    api::query::pack_reach_query(&scene, flood.as_ref())
}

/// The eight tiles around `center` blocked: a closed pen.
fn pen(center: WorldTile) -> Vec<(WorldTile, i32)> {
    (-1..=1)
        .flat_map(|dx| (-1..=1).map(move |dz| (dx, dz)))
        .filter(|&(dx, dz)| dx != 0 || dz != 0)
        .map(|(dx, dz)| {
            (
                tile(center.x + dx, center.z + dz),
                client::dash3d::CollisionFlag::SQ_BLOCKED,
            )
        })
        .collect()
}

/// A fence along the whole scene between columns `x - 1` and `x`.
fn fence_west_of(x: i32, z_range: std::ops::Range<i32>) -> Vec<(WorldTile, i32)> {
    use client::dash3d::CollisionFlag;
    z_range
        .flat_map(|z| {
            [
                (tile(x - 1, z), CollisionFlag::W_E),
                (tile(x, z), CollisionFlag::W_W),
            ]
        })
        .collect()
}

fn cow(id: i32, index: usize, at: WorldTile, from: WorldTile) -> api::snapshot::NpcView {
    api::snapshot::NpcView {
        index,
        r#type: Some(id as usize),
        name: Some("Cow".into()),
        actions: vec![Some("Attack".into())],
        tile: at,
        distance: (at.x - from.x).abs().max((at.z - from.z).abs()),
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: -1,
        health: 8,
        total_health: 8,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 2,
        size: 2,
        network: at,
        x: 0,
        z: 0,
        yaw: 0,
    }
}

fn last_effect(ledger: &Option<Box<ledger::Ledger>>) -> &HostEffect {
    &ledger.as_ref().unwrap().outbox.last().unwrap().effect
}

fn describe(ledger: &Option<Box<ledger::Ledger>>) -> String {
    match last_effect(ledger) {
        HostEffect::Walk(request) => format!("walk to {:?} r{}", request.target, request.radius),
        HostEffect::Interaction(request) => format!("{request:?}"),
        HostEffect::BankPick(_) => "bank pick".into(),
        HostEffect::ServicePick(_) => "service pick".into(),
        HostEffect::AssessWalk(request) => format!("assess walk to {:?}", request.target),
        HostEffect::ServerOrdered(_) => "server-ordered request".into(),
    }
}

/// Cook's milk step: an empty bucket used on any cow near the field anchor.
fn milk_fixture(cx: &CompileContext<'_>, player: WorldTile) -> (GameSnapshot, Arc<dyn StepPlan>) {
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(player));
    snapshot.seed_inventory(
        vec![ItemView {
            def: def(resolve_obj(cx, "bucket_empty").unwrap(), "Bucket"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    let plan = compile_use_on(
        test_args::<UseOnArgs>(serde_json::json!({
            "item": "bucket_empty",
            "target": {"npc": "cow"},
            "anchor": {"tile": [player.x, player.z, 0], "source": "unit fixture"},
            "radius": 4,
            "product": "bucket_milk"
        })),
        cx,
    )
    .unwrap();
    (snapshot, plan)
}

#[test]
fn reachable_egg_wins_over_a_nearer_egg_behind_the_coop_fence() {
    if !api::test_support::game_data_available() {
        return;
    }
    let player = tile(3222, 3300);
    let decoy_at = tile(3224, 3300);
    let reachable_at = tile(3222, 3305);
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player_with_network(tile(3200, 3300), player));
    let mut decoy = ground();
    decoy.tile = decoy_at;
    decoy.distance = 2;
    let mut reachable = ground();
    reachable.tile = reachable_at;
    reachable.distance = 5;
    snapshot.seed_ground_items(vec![decoy, reachable]);
    let view = flood_view(tile(3212, 3290), 24, &pen(decoy_at), player);
    let mut trace = None;
    let _handle = with_tick_reach(&snapshot, &view, &mut trace, 1, |t| {
        assert!(reach::reach_known(&t.cx));
        let mut neighbour = cow(1, 0, tile(player.x, player.z + 1), player);
        neighbour.size = 1;
        neighbour.distance = 100;
        assert!(reach::npc_adjacent(&t.cx, &neighbour));
        t.actions
            .begin::<reach::Reach>(egg(true), &mut t.cx)
            .unwrap()
    });
    assert!(
        matches!(
            last_effect(&trace),
            HostEffect::Interaction(InteractReq::Obj {
                x: 3222,
                z: 3305,
                id: Some(1944),
                ..
            })
        ),
        "the egg inside the closed pen must not be clicked while a reachable egg exists, got {:?}",
        describe(&trace)
    );
}

#[test]
fn cant_reach_egg_repicks_the_other_egg_instead_of_hunting_doors() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    let mut first = ground();
    first.tile = tile(3226, 3301);
    first.distance = 2;
    let mut second = ground();
    second.tile = tile(3229, 3299);
    second.distance = 4;
    snapshot.seed_ground_items(vec![first, second]);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 1, |t| {
        t.actions
            .begin::<reach::Reach>(egg(true), &mut t.cx)
            .unwrap()
    });
    assert!(matches!(
        last_effect(&ledger),
        HostEffect::Interaction(InteractReq::Obj {
            x: 3226,
            z: 3301,
            ..
        })
    ));
    snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);
    assert!(with_tick(&snapshot, &mut ledger, 2, |t| t
        .actions
        .poll(&handle, &mut t.cx))
    .is_pending());
    assert!(
        matches!(
            last_effect(&ledger),
            HostEffect::Interaction(InteractReq::Obj {
                x: 3229,
                z: 3299,
                ..
            })
        ),
        "the unreachable egg is a failed attempt: take the other egg at once, got {:?}",
        describe(&ledger)
    );
}

#[test]
fn reachable_npc_uses_directly_without_nav_walk() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let (mut snapshot, plan) = milk_fixture(cx, player);
        snapshot.seed_npcs(vec![cow(cow_id, 1, tile(3254, 3280), player)]);
        let view = flood_view(tile(3238, 3268), 24, &[], player);
        let mut ledger = None;
        let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                last_effect(&ledger),
                HostEffect::Interaction(InteractReq::UseOn {
                    index: Some(1),
                    x: 3254,
                    z: 3280,
                    ..
                })
            ),
            "a reachable cow four tiles away must receive UseOn directly without a nav walk, got {:?}",
            describe(&ledger)
        );
    });
}

#[test]
fn anchored_loc_operations_dispatch_reachable_targets_and_walk_to_fenced_targets() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(5, 5);
        let target_tile = tile(10, 5);
        let loc_id = resolve_loc(cx, "spinningwheel").unwrap();
        for kind in ["interact", "use_on", "make"] {
            for fenced in [false, true] {
                let anchor = serde_json::json!({
                    "tile": [10, 5, 0], "source": "local reach fixture"
                });
                let plan = match kind {
                    "interact" => compile_interact(
                        test_args::<InteractArgs>(serde_json::json!({
                            "target": {"loc": "spinningwheel"}, "op": "Spin", "anchor": anchor
                        })),
                        cx,
                    ),
                    "use_on" => compile_use_on(
                        test_args::<UseOnArgs>(serde_json::json!({
                            "item": "wool", "target": {"loc": "spinningwheel"}, "anchor": anchor
                        })),
                        cx,
                    ),
                    _ => s2::compile_make(
                        test_args::<s2::MakeArgs>(serde_json::json!({
                            "loc": {"name": "spinningwheel", "op": "Spin"},
                            "anchor": anchor, "product": "ball_of_wool",
                            "menu": {"obj": "wool", "source": "local reach fixture"}, "qty": 1
                        })),
                        cx,
                    ),
                }
                .unwrap();
                let mut snapshot = ready();
                snapshot.seed_local_player(local_player(player));
                snapshot.seed_inventory(
                    vec![ItemView {
                        def: def(resolve_obj(cx, "wool").unwrap(), "Wool"),
                        container: ItemContainer::Inventory,
                        action_family: ItemActionFamily::Held,
                        slot: 0,
                        count: 1,
                        actions: vec![],
                        component_id: 3214,
                    }],
                    28,
                );
                let mut target = loc(loc_id, "Spinning wheel", "Spin");
                target.tile = target_tile;
                target.distance = 5;
                target.shape = 10;
                snapshot.seed_locs(vec![target]);
                let flags = if fenced {
                    fence_west_of(8, 0..20)
                } else {
                    vec![]
                };
                let view = flood_view(tile(0, 0), 20, &flags, player);
                let mut ledger = None;
                let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
                    with_step(tick, |cx| plan.begin(cx).unwrap())
                });
                assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
                    with_step(tick, |cx| run.poll(cx))
                })
                .is_pending());
                if fenced {
                    assert!(
                        matches!(last_effect(&ledger), HostEffect::Walk(_)),
                        "{kind}"
                    );
                } else {
                    assert!(
                        matches!(last_effect(&ledger), HostEffect::Interaction(
                            InteractReq::Loc { id: Some(id), .. }
                        ) if *id == loc_id)
                            || matches!(last_effect(&ledger),
                            HostEffect::Interaction(InteractReq::UseOn {
                                target_item_id: Some(id), ..
                            }) if *id == loc_id),
                        "{kind}: a live reachable loc needs no router admission: {}",
                        describe(&ledger)
                    );
                }
            }
        }
    });
}

#[test]
fn distant_reachable_locs_walk_before_spending_the_settle_window() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let player = tile(5, 5);
        let loc_id = resolve_loc(compile, "spinningwheel").unwrap();
        for (kind, distance, settle_ms) in [
            ("interact", 30, 10_000),
            ("use_on", 30, 10_000),
            ("make", 30, 120_000),
            ("interact", 5, 2_000),
            ("use_on", 5, 2_000),
        ] {
            let target_tile = tile(player.x + distance, player.z);
            let anchor = serde_json::json!({
                "tile": [target_tile.x, target_tile.z, 0],
                "source": "bounded local approach fixture"
            });
            let plan = match kind {
                "interact" => compile_interact(
                    test_args::<InteractArgs>(serde_json::json!({
                        "target": {"loc": "spinningwheel"}, "op": "Spin",
                        "anchor": anchor, "settle_ms": settle_ms
                    })),
                    compile,
                ),
                "use_on" => compile_use_on(
                    test_args::<UseOnArgs>(serde_json::json!({
                        "item": "wool", "target": {"loc": "spinningwheel"},
                        "anchor": anchor, "settle_ms": settle_ms
                    })),
                    compile,
                ),
                _ => s2::compile_make(
                    test_args::<s2::MakeArgs>(serde_json::json!({
                        "loc": {"name": "spinningwheel", "op": "Spin"},
                        "anchor": anchor, "product": "ball_of_wool",
                        "menu": {"obj": "wool", "source": "bounded local approach fixture"},
                        "qty": 1
                    })),
                    compile,
                ),
            }
            .unwrap();
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player(player));
            snapshot.seed_inventory(
                vec![ItemView {
                    def: def(resolve_obj(compile, "wool").unwrap(), "Wool"),
                    container: ItemContainer::Inventory,
                    action_family: ItemActionFamily::Held,
                    slot: 0,
                    count: 1,
                    actions: vec![],
                    component_id: 3214,
                }],
                28,
            );
            let mut target = loc(loc_id, "Spinning wheel", "Spin");
            target.tile = target_tile;
            target.distance = distance;
            target.shape = 10;
            snapshot.seed_locs(vec![target]);
            let view = flood_view(tile(0, 0), 48, &[], player);
            let mut ledger = None;
            let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
                assert!(
                    reach::loc_route_steps(&tick.cx, &snapshot.locs()[0]).unwrap()
                        >= u32::try_from(distance - 1).unwrap()
                );
                with_step(tick, |cx| plan.begin(cx).unwrap())
            });
            assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert!(
                matches!(last_effect(&ledger), HostEffect::Walk(_)),
                "{kind}: a route outside the local settle budget must walk first: {}",
                describe(&ledger)
            );
            assert!(with_tick_reach(&snapshot, &view, &mut ledger, 20, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert!(ledger
                .as_ref()
                .unwrap()
                .outbox
                .iter()
                .all(|entry| !matches!(entry.effect, HostEffect::Interaction(_))));
            let stand = tile(target_tile.x - 1, target_tile.z);
            snapshot.seed_local_player(local_player(stand));
            let arrived = flood_view(tile(0, 0), 48, &[], stand);
            post_walk_receipt(&mut ledger, 30, WalkEnd::Arrived, None);
            assert!(
                with_tick_reach(&snapshot, &arrived, &mut ledger, 30, |tick| {
                    with_step(tick, |cx| run.poll(cx))
                })
                .is_pending()
            );
            assert!(
                matches!(last_effect(&ledger), HostEffect::Interaction(_)),
                "{kind}: arrival after the original settle window must still dispatch: {}",
                describe(&ledger)
            );
        }
    });
}

#[test]
fn reachable_distant_talk_dispatches_without_a_route_and_waits_for_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        for anchored in [false, true] {
            for fenced in [false, true] {
                let mut args = serde_json::json!({"npc": "fred_the_farmer"});
                if anchored {
                    args["anchor"] = serde_json::json!({
                        "tile": [11, 5, 0], "source": "local Talk approach fixture"
                    });
                }
                let plan = compile_talk(test_args::<TalkArgs>(args), compile).unwrap();
                let mut snapshot = ready();
                let player = tile(5, 5);
                snapshot.seed_local_player(local_player(player));
                snapshot.seed_npcs(vec![fred_npc(6, tile(11, 5))]);
                let walls = if fenced {
                    fence_west_of(8, 0..20)
                } else {
                    Vec::new()
                };
                let view = flood_view(tile(0, 0), 20, &walls, player);
                let mut ledger = None;
                let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
                    let mut run = with_step(tick, |cx| plan.begin(cx).unwrap());
                    assert!(with_step(tick, |cx| run.poll(cx)).is_pending());
                    run
                });
                if fenced {
                    assert!(
                        matches!(
                            last_effect(&ledger),
                            HostEffect::Walk(_) | HostEffect::AssessWalk(_)
                        ),
                        "a fenced NPC still needs a route: {}",
                        describe(&ledger)
                    );
                    continue;
                }
                assert!(matches!(
                    emitted(&ledger),
                    InteractReq::Npc { index: Some(7), .. }
                ));
                accept_last(&mut ledger, 1, true);
                assert!(
                    with_tick_reach(&snapshot, &view, &mut ledger, 5, |tick| {
                        with_step(tick, |cx| run.poll(cx))
                    })
                    .is_pending(),
                    "the page deadline must allow the local approach"
                );
                snapshot.seed_local_player(local_player(tile(10, 5)));
                snapshot.seed_chat_modal(4893, vec!["Fred the Farmer".into(), "Hello.".into()]);
                snapshot.seed_chat_options(vec![], 4899);
                let arrived = flood_view(tile(0, 0), 20, &[], tile(10, 5));
                assert!(
                    with_tick_reach(&snapshot, &arrived, &mut ledger, 6, |tick| {
                        with_step(tick, |cx| run.poll(cx))
                    })
                    .is_pending()
                );
                assert!(matches!(
                    emitted(&ledger),
                    InteractReq::ContinueDialog { .. }
                ));
                assert!(
                    !ledger.as_ref().unwrap().outbox.iter().any(|entry| matches!(
                        entry.effect,
                        HostEffect::Walk(_) | HostEffect::AssessWalk(_)
                    ))
                );
            }
        }
    });
}

#[test]
fn stale_cow_chase_repicks_the_live_reachable_cow() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let (mut snapshot, plan) = milk_fixture(cx, player);
        let view = flood_view(
            tile(3238, 3268),
            24,
            &fence_west_of(3251, 3268..3292),
            player,
        );
        // Cow 1 is behind the fence (unreachable) and must be approached by nav.
        snapshot.seed_npcs(vec![cow(cow_id, 1, tile(3254, 3280), player)]);
        let mut ledger = None;
        let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(last_effect(&ledger), HostEffect::Walk(request) if request.target == tile(3254, 3280)),
            "an unreachable cow behind the fence is approached by nav, got {:?}",
            describe(&ledger)
        );

        // Another cow becomes reachable on our side of the fence; the chase ends
        // immediately and uses the reachable cow directly.
        snapshot.seed_npcs(vec![cow(cow_id, 2, tile(3247, 3280), player)]);
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                last_effect(&ledger),
                HostEffect::Interaction(InteractReq::UseOn { index: Some(2), .. })
            ),
            "the stale unreachable chase must end and use the live reachable cow directly, got {:?}",
            describe(&ledger)
        );
    });
}

#[test]
fn cow_behind_the_field_fence_is_not_milked_across_it() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let (mut snapshot, plan) = milk_fixture(cx, player);
        // One tile east (the old straight-line gate passes), but the field
        // fence runs between the player and the cow along the whole scene.
        snapshot.seed_npcs(vec![cow(cow_id, 1, tile(3251, 3280), player)]);
        let view = flood_view(
            tile(3238, 3268),
            24,
            &fence_west_of(3251, 3268..3292),
            player,
        );
        let mut ledger = None;
        let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(last_effect(&ledger), HostEffect::Walk(_)),
            "a cow across the fence needs a nav approach, not a use, got {:?}",
            describe(&ledger)
        );
    });
}

#[test]
fn cant_reach_message_repicks_another_cow_immediately() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let (mut snapshot, plan) = milk_fixture(cx, player);
        snapshot.seed_npcs(vec![
            cow(cow_id, 1, tile(3251, 3280), player),
            cow(cow_id, 2, tile(3248, 3280), player),
        ]);
        let view = flood_view(tile(3238, 3268), 24, &[], player);
        let mut ledger = None;
        let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(
            last_effect(&ledger),
            HostEffect::Interaction(InteractReq::UseOn { index: Some(1), .. })
        ));
        accept_last(&mut ledger, 3, true);
        snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
            sequence: 1,
            text: "I can't reach that!".into(),
            type_: 0,
            username: None,
        }]);
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                last_effect(&ledger),
                HostEffect::Interaction(InteractReq::UseOn { index: Some(2), .. })
            ),
            "\"I can't reach that!\" must re-pick on the same tick, not wait out the settle, got {:?}",
            describe(&ledger)
        );
    });
}

#[test]
fn wheat_met_on_the_way_replaces_the_anchor_wheat_walk() {
    if !api::test_support::game_data_available() {
        return;
    }
    let anchor = tile(3155, 3300);
    let far = {
        let mut wheat = loc(313, "Wheat", "Pick");
        wheat.tile = anchor;
        wheat
    };
    let plan = InteractPlan {
        kind: reach::ReachKind::Loc {
            id: Some(313),
            name: Some(Arc::from("wheat")),
        },
        op: Arc::from("Pick"),
        tile: Some(anchor),
        radius: 1,
        wait_if_missing: false,
        settle_ms: None,
        ambiguous: false,
        default_dialogue: false,
        dialogue_options: None,
        until: None,
        target_tile: None,
        reachable_only: false,
        wait_until: None,
    };
    // Approaching from the gate, only the anchor wheat is observed yet.
    let start = tile(3170, 3290);
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(start));
    let mut far_seen = far.clone();
    far_seen.distance = 15;
    snapshot.seed_locs(vec![far_seen]);
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert!(
        matches!(last_effect(&ledger), HostEffect::Walk(request) if request.target == anchor),
        "the walk heads for the anchor wheat, got {:?}",
        describe(&ledger)
    );

    // Inside the gate, wheat beside the path is reachable and much nearer.
    let here = tile(3158, 3290);
    let mut near = far.clone();
    near.tile = tile(3158, 3291);
    near.distance = 1;
    let mut far_now = far;
    far_now.distance = 10;
    snapshot.seed_local_player(local_player(here));
    snapshot.seed_locs(vec![far_now, near]);
    let view = flood_view(tile(3140, 3280), 32, &[], here);
    assert!(with_tick_reach(&snapshot, &view, &mut ledger, 3, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert!(
        matches!(
            last_effect(&ledger),
            HostEffect::Interaction(InteractReq::Loc {
                x: 3158,
                z: 3291,
                ..
            })
        ),
        "the wheat passed on the way must be picked, got {:?}",
        describe(&ledger)
    );
}

#[test]
fn alternating_reachability_stops_after_the_bound_not_the_settle() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let (mut snapshot, plan) = milk_fixture(cx, player);
        let view = flood_view(
            tile(3238, 3268),
            24,
            &fence_west_of(3251, 3268..3292),
            player,
        );
        let east_a = tile(3252, 3280);
        let east_b = tile(3255, 3280);
        snapshot.seed_npcs(vec![cow(cow_id, 1, east_a, player)]);
        let mut ledger = None;
        let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(last_effect(&ledger), HostEffect::Walk(_)),
            "an unreachable cow behind the fence is approached, got {:?}",
            describe(&ledger)
        );
        // The unreachable cow alternates between two tiles behind the fence.
        // Every move would restart the walk; the bound must stop that long before
        // the 20 s settle. `NativeActions::begin` clears the outbox, so collect
        // each tick's walk request ids instead of counting the final outbox.
        let mut walk_requests = std::collections::BTreeSet::new();
        let mut note_walks = |ledger: &Option<Box<crate::native::ledger::Ledger>>| {
            for action in &ledger.as_ref().unwrap().outbox {
                if matches!(&action.effect, HostEffect::Walk(_)) {
                    walk_requests.insert(action.request_id);
                }
            }
        };
        note_walks(&ledger);
        for tick in 3..=14 {
            let pos = if tick % 2 == 0 { east_a } else { east_b };
            snapshot.seed_npcs(vec![cow(cow_id, 1, pos, player)]);
            assert!(
                with_tick_reach(&snapshot, &view, &mut ledger, tick, |tick| {
                    with_step(tick, |cx| run.poll(cx))
                })
                .is_pending()
            );
            note_walks(&ledger);
        }
        let walks = walk_requests.len();
        assert!(
            walks <= 7,
            "repeated unreachable repicks must stop after the 6 re-picks, not run to the settle, got {walks} distinct walks: {:?}",
            describe(&ledger)
        );
    });
}

#[test]
fn use_on_npc_alternatives_rank_all_placed_types_and_keep_exact_identity() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let sheep_id = resolve_npc(cx, "sheepunsheered").unwrap();
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "bucket_empty",
                "target": {"npc": ["cow", "sheepunsheered"]},
                "anchor": {"tile": [player.x, player.z, 0], "source": "unit fixture"},
                "radius": 4,
                "product": "bucket_milk"
            })),
            cx,
        )
        .unwrap();
        for (id, name) in [(cow_id, "Cow"), (sheep_id, "Sheep")] {
            let (mut snapshot, _) = milk_fixture(cx, player);
            let mut selected = cow(id, 2, tile(3251, 3280), player);
            selected.name = Some(name.into());
            selected.size = 1;
            let mut decoy = selected.clone();
            decoy.index = 1;
            decoy.r#type = Some(usize::MAX);
            snapshot.seed_npcs(vec![decoy, selected]);
            let view = flood_view(tile(3238, 3268), 24, &[], player);
            let mut ledger = None;
            let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
                with_step(tick, |cx| plan.begin(cx).unwrap())
            });
            assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert!(
                matches!(
                    last_effect(&ledger),
                    HostEffect::Interaction(InteractReq::UseOn {
                        index: Some(2), target_name: Some(target), ..
                    }) if target == name
                ),
                "every authored type is eligible, but a same-name decoy is not: {}",
                describe(&ledger)
            );
        }
        for targets in [
            serde_json::json!([]),
            serde_json::json!(["cow", "unknown_npc"]),
        ] {
            assert!(compile_use_on(
                test_args::<UseOnArgs>(serde_json::json!({
                    "item": "bucket_empty", "target": {"npc": targets}
                })),
                cx,
            )
            .is_err());
        }
    });
}

#[test]
fn network_coords_use_on_walks_to_the_npc_network_target() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let (mut snapshot, plan) = milk_fixture(cx, player);
        // Rendered tile is on our side of the fence, but the network tile is
        // behind it: reachability must follow `npc.network`, not `npc.tile`.
        let mut selected = cow(cow_id, 1, tile(3251, 3280), player);
        selected.network = tile(3254, 3280);
        snapshot.seed_npcs(vec![selected]);
        let view = flood_view(
            tile(3238, 3268),
            24,
            &fence_west_of(3252, 3268..3292),
            player,
        );
        let mut ledger = None;
        let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(last_effect(&ledger), HostEffect::Walk(request) if request.target == tile(3254, 3280)),
            "a rendered neighbour is not the network interaction target: {}",
            describe(&ledger),
        );
    });
}

#[test]
fn network_coords_use_on_approach_uses_the_player_network_origin() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let (mut snapshot, plan) = milk_fixture(cx, player);
        snapshot.seed_local_player(local_player_with_network(tile(3240, 3280), player));
        snapshot.seed_npcs(vec![cow(cow_id, 1, tile(3254, 3280), player)]);
        let view = flood_view(tile(3238, 3268), 24, &[], player);
        let mut ledger = None;
        let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                last_effect(&ledger),
                HostEffect::Interaction(InteractReq::UseOn {
                    index: Some(1),
                    x: 3254,
                    z: 3280,
                    ..
                })
            ),
            "the network player is already inside the authored anchor and must use directly: {}",
            describe(&ledger),
        );
    });
}

#[test]
fn network_coords_use_on_chase_repicks_when_only_the_network_npc_moves() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let (mut snapshot, plan) = milk_fixture(cx, player);
        snapshot.seed_npcs(vec![cow(cow_id, 1, tile(3254, 3280), player)]);
        let view = flood_view(
            tile(3238, 3268),
            24,
            &fence_west_of(3251, 3268..3292),
            player,
        );
        let mut ledger = None;
        let mut run = with_tick_reach(&snapshot, &view, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(last_effect(&ledger), HostEffect::Walk(request) if request.target == tile(3254, 3280))
        );
        let mut moved = snapshot.npcs()[0].clone();
        moved.network = tile(3252, 3280);
        snapshot.seed_npcs(vec![moved]);
        assert!(with_tick_reach(&snapshot, &view, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(last_effect(&ledger), HostEffect::Walk(request) if request.target == tile(3252, 3280)),
            "a network-only move must replace the old chase: {}",
            describe(&ledger),
        );
    });
}
