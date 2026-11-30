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
        assert!(Target::flood_known(t.cx.snapshot()));
        let mut neighbour = cow(1, 0, tile(player.x, player.z + 1), player);
        neighbour.size = 1;
        neighbour.distance = 100;
        assert!(Target::npc(&neighbour).operable(t.cx.snapshot()));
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
                    crate::reach_rules::Target::loc(&snapshot.locs()[0])
                        .steps(tick.cx.snapshot())
                        .unwrap()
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
        approach: Default::default(),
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

/// The slot's retained cell outlives a tick; the test helpers build a new one
/// per tick. Carry the Quester's NPC pin across the ticks of one test.
fn with_pin<'a, R>(
    pin: &'a mut crate::quester::npc_pin::NpcPin,
    run: impl FnOnce(&mut NativeTick<'_>) -> R + 'a,
) -> impl FnOnce(&mut NativeTick<'_>) -> R + 'a {
    move |tick| {
        tick.cx.retained().quester().npc_pin = *pin;
        let result = run(tick);
        *pin = tick.cx.retained().quester().npc_pin;
        result
    }
}

/// The pinned NPC's slot index. These frames carry the default scope (no
/// Quester tick), so the pins below are set and read in it.
fn pinned_index(pin: &crate::quester::npc_pin::NpcPin) -> Option<usize> {
    pin.sighting(crate::quester::npc_pin::NpcScope::default())
        .map(|sighting| sighting.index())
}

/// A pin on `npc` as the Quester's last click left it.
fn pin_on(npc: &api::snapshot::NpcView) -> crate::quester::npc_pin::NpcPin {
    let mut pin = crate::quester::npc_pin::NpcPin::default();
    pin.set(
        crate::quester::npc_pin::NpcScope::default(),
        crate::quester::npc_pin::NpcSighting::of(npc),
    );
    pin
}

/// A Sheep Herder sheep (`plaguesheep_4`, op Prod) standing at `at`.
fn plague_sheep(
    cx: &CompileContext<'_>,
    index: usize,
    at: WorldTile,
    from: WorldTile,
) -> api::snapshot::NpcView {
    let mut sheep = cow(resolve_npc(cx, "plaguesheep_4").unwrap(), index, at, from);
    sheep.name = Some("Diseased sheep".into());
    sheep.actions = vec![Some("Prod".into())];
    sheep.size = 1;
    sheep
}

fn prod_plan(cx: &CompileContext<'_>, player: WorldTile) -> Arc<dyn StepPlan> {
    compile_interact(
        test_args::<InteractArgs>(serde_json::json!({
            "target": {"npc": "plaguesheep_4"},
            "op": "Prod",
            "anchor": {"tile": [player.x, player.z, 0], "source": "unit fixture"},
            "radius": 4
        })),
        cx,
    )
    .unwrap()
}

/// Begin `plan` and poll it once: the step's first effect, and the pin after it.
fn first_effect(
    plan: &Arc<dyn StepPlan>,
    snapshot: &GameSnapshot,
    view: &api::query::ReachQueryView,
    pin: &mut crate::quester::npc_pin::NpcPin,
) -> String {
    let mut ledger = None;
    let mut run = with_tick_reach(
        snapshot,
        view,
        &mut ledger,
        1,
        with_pin(pin, |tick| with_step(tick, |cx| plan.begin(cx).unwrap())),
    );
    let polled = with_tick_reach(
        snapshot,
        view,
        &mut ledger,
        2,
        with_pin(pin, |tick| with_step(tick, |cx| run.poll(cx))),
    );
    assert!(polled.is_pending());
    describe(&ledger)
}

/// No NPC pinned yet: the first click of a loop, or an unpinned control.
fn no_pin() -> crate::quester::npc_pin::NpcPin {
    crate::quester::npc_pin::NpcPin::default()
}

/// Two sheep of one kind stand beside the player; the nearer one is `1`.
/// After a Prod the first sheep walked a tile away, so the second is nearer
/// (`diseased_sheep.rs2:88`). A fresh Prod step then belongs to the first.
#[test]
fn repeated_interact_keeps_the_sheep_it_prodded() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let plan = prod_plan(cx, player);
        let view = flood_view(tile(3238, 3268), 24, &[], player);
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(player));
        snapshot.seed_npcs(vec![
            plague_sheep(cx, 1, tile(3251, 3280), player),
            plague_sheep(cx, 2, tile(3248, 3282), player),
        ]);
        let mut pin = no_pin();
        let first = first_effect(&plan, &snapshot, &view, &mut pin);
        assert!(
            first.contains("index: Some(1)") && first.contains("Prod"),
            "the nearest sheep is prodded first: {first}"
        );
        assert_eq!(
            pinned_index(&pin),
            Some(1),
            "the click pins the sheep it chose"
        );

        // Sheep 1 was pushed one tile away: sheep 2 is now nearer.
        snapshot.seed_npcs(vec![
            plague_sheep(cx, 1, tile(3253, 3280), player),
            plague_sheep(cx, 2, tile(3249, 3281), player),
        ]);
        let second = first_effect(&plan, &snapshot, &view, &mut pin);
        assert!(
            second.contains("index: Some(1)") && second.contains("Prod"),
            "the next Prod clicks sheep 1 again, not the nearer sheep 2: {second}"
        );
        // The same scene without the pin picks the nearest sheep: the old behavior.
        let unpinned = first_effect(&plan, &snapshot, &view, &mut no_pin());
        assert!(
            unpinned.contains("index: Some(2)"),
            "without a pin the nearest sheep is picked: {unpinned}"
        );
    });
}

#[test]
fn pin_yields_to_the_nearest_when_the_pinned_sheep_cannot_be_used() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let plan = prod_plan(cx, player);
        let view = flood_view(tile(3238, 3268), 24, &[], player);
        let near = plague_sheep(cx, 2, tile(3251, 3280), player);
        // The pinned sheep 1 stood at (3258, 3280), inside the area (anchor
        // 3250, radius 4 -> 10 tiles).
        let pinned_sheep = plague_sheep(cx, 1, tile(3258, 3280), player);
        let scenes: [(&str, Vec<api::snapshot::NpcView>); 3] = [
            // Gone from the scene.
            ("gone", vec![near.clone()]),
            // Stepped out of the area (3261 is 11 tiles from the anchor).
            (
                "outside the area",
                vec![near.clone(), plague_sheep(cx, 1, tile(3261, 3280), player)],
            ),
            // No longer offers the operation.
            (
                "no Prod",
                vec![near.clone(), {
                    let mut sheep = plague_sheep(cx, 1, tile(3258, 3280), player);
                    sheep.actions = vec![None];
                    sheep
                }],
            ),
        ];
        for (why, npcs) in scenes {
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player(player));
            snapshot.seed_npcs(npcs);
            let mut pin = pin_on(&pinned_sheep);
            let effect = first_effect(&plan, &snapshot, &view, &mut pin);
            assert!(
                effect.contains("index: Some(2)"),
                "a pinned sheep that is {why} must not hold the choice: {effect}"
            );
            assert_eq!(pinned_index(&pin), Some(2), "the new click re-pins ({why})");
        }
    });
}

/// The engine reuses a freed NPC slot index for a later NPC
/// (`EntityList.ts:21-30`). A new sheep that took the pinned sheep's index
/// elsewhere in the scene, or on another level, is not the pinned sheep.
#[test]
fn pin_does_not_follow_a_new_npc_that_reused_the_index() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let plan = prod_plan(cx, player);
        let view = flood_view(tile(3238, 3268), 24, &[], player);
        let pinned_sheep = plague_sheep(cx, 1, tile(3253, 3280), player);
        let nearest = plague_sheep(cx, 2, tile(3251, 3280), player);
        // Sheep index 1 again, the same type with the Prod op, but spawned
        // ten tiles from where the pinned sheep was last seen.
        let reused_far = plague_sheep(cx, 1, tile(3253, 3290), player);
        let mut reused_level = plague_sheep(cx, 1, tile(3253, 3280), player);
        reused_level.tile.level = 1;
        reused_level.network.level = 1;
        // The rendered tile is stale (unchanged) while the packet-time network
        // tile jumped ten tiles: a new sheep, not the pinned one.
        let mut reused_network = plague_sheep(cx, 1, tile(3253, 3280), player);
        reused_network.network = tile(3253, 3290);
        for (why, reused) in [
            ("far away", reused_far),
            ("on another level", reused_level),
            ("with a stale rendered tile", reused_network),
        ] {
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player(player));
            snapshot.seed_npcs(vec![reused, nearest.clone()]);
            let mut pin = pin_on(&pinned_sheep);
            let effect = first_effect(&plan, &snapshot, &view, &mut pin);
            assert!(
                effect.contains("index: Some(2)"),
                "a new sheep with the pinned index, {why}, must not inherit the pin: {effect}"
            );
        }
        // Control: the pinned sheep itself, one tile on, still holds the pin.
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(player));
        snapshot.seed_npcs(vec![plague_sheep(cx, 1, tile(3254, 3280), player), nearest]);
        let mut pin = pin_on(&pinned_sheep);
        let effect = first_effect(&plan, &snapshot, &view, &mut pin);
        assert!(effect.contains("index: Some(1)"), "{effect}");
    });
}

#[test]
fn pin_to_a_sheep_behind_a_fence_yields_to_a_reachable_one() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let plan = prod_plan(cx, player);
        // The fence runs between the player and sheep 1 along the whole scene.
        let view = flood_view(
            tile(3238, 3268),
            24,
            &fence_west_of(3252, 3268..3292),
            player,
        );
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(player));
        snapshot.seed_npcs(vec![
            plague_sheep(cx, 1, tile(3253, 3280), player),
            plague_sheep(cx, 2, tile(3249, 3280), player),
        ]);
        let mut pin = pin_on(&plague_sheep(cx, 1, tile(3253, 3280), player));
        let effect = first_effect(&plan, &snapshot, &view, &mut pin);
        assert!(
            effect.contains("index: Some(2)"),
            "an unreachable pin must not trap the step: {effect}"
        );
    });
}

#[test]
fn repeated_use_on_keeps_the_cow_it_used_the_item_on() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(3250, 3280);
        let cow_id = resolve_npc(cx, "cow").unwrap();
        let (mut snapshot, plan) = milk_fixture(cx, player);
        let view = flood_view(tile(3238, 3268), 24, &[], player);
        snapshot.seed_npcs(vec![
            cow(cow_id, 1, tile(3251, 3280), player),
            cow(cow_id, 2, tile(3248, 3282), player),
        ]);
        let mut pin = no_pin();
        let first = first_effect(&plan, &snapshot, &view, &mut pin);
        assert!(first.contains("index: Some(1)"), "{first}");
        assert_eq!(pinned_index(&pin), Some(1));
        snapshot.seed_npcs(vec![
            cow(cow_id, 1, tile(3253, 3280), player),
            cow(cow_id, 2, tile(3249, 3281), player),
        ]);
        let second = first_effect(&plan, &snapshot, &view, &mut pin);
        assert!(
            second.contains("index: Some(1)"),
            "the next use keeps cow 1 within its item-use approach range: {second}"
        );
        let unpinned = first_effect(&plan, &snapshot, &view, &mut no_pin());
        assert!(unpinned.contains("index: Some(2)"), "{unpinned}");
    });
}

// An approach-trigger loc (`[aploc…]` with no `[oploc…]`) is served from the
// engine's approach range, not from a stand beside it. The waterfall rock lies
// across the river from Hudon's island (`quest_waterfall.rs2:187-211`).

/// Hudon's island (`quest_waterfall.rs2:193`, inzone 2510-2514,3476-3481) in a
/// mapsquare of blocked ground, as the river is in `m39_54.jm2`.
fn lake_scene() -> api::snapshot::SceneView {
    let (base_x, base_z, size) = (2496, 3456, 64);
    let mut flags = vec![client::dash3d::CollisionFlag::WR_GRND; (size * size) as usize];
    for x in 2510..=2514 {
        for z in 3476..=3481 {
            flags[((x - base_x) * size + z - base_z) as usize] = 0;
        }
    }
    api::snapshot::SceneView {
        available: true,
        base_x,
        base_z,
        level: 0,
        width: size,
        height: size,
        collision_flags: flags,
    }
}

/// A loc of the named config standing at `at`, seen from `player`.
fn lake_loc(
    cx: &CompileContext<'_>,
    config: &str,
    op: &str,
    at: WorldTile,
    player: WorldTile,
) -> LocView {
    let mut placed = loc(resolve_loc(cx, config).unwrap(), "Rock", op);
    placed.tile = at;
    placed.shape = 10;
    placed.distance = (at.x - player.x).abs().max((at.z - player.z).abs());
    placed
}

fn lake_snapshot(player: WorldTile, locs: Vec<LocView>) -> GameSnapshot {
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(player));
    snapshot.seed_scene(lake_scene());
    snapshot.seed_locs(locs);
    snapshot
}

/// Begin the plan and poll it for three more ticks on the scene's own flood.
fn lake_run(plan: &Arc<dyn StepPlan>, snapshot: &GameSnapshot) -> Option<Box<ledger::Ledger>> {
    let mut ledger = None;
    let mut run = with_tick_scene_reach(snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });
    for tick in 2..=4 {
        let _ = with_tick_scene_reach(snapshot, &mut ledger, tick, |tick| {
            with_step(tick, |cx| run.poll(cx))
        });
    }
    ledger
}

fn lake_interact(config: &str, op: &str, extra: serde_json::Value) -> serde_json::Value {
    let mut args = serde_json::json!({
        "target": {"loc": config},
        "op": op,
    });
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    args
}

fn island_anchor() -> serde_json::Value {
    serde_json::json!({"tile": [2512, 3479, 0], "source": "unit fixture: Hudon's island"})
}

/// The southern shore of the island: an `interact` step's loc area is the anchor
/// plus 10 tiles, so the rock (8 tiles south of this tile) is inside it.
fn shore_anchor() -> serde_json::Value {
    serde_json::json!({"tile": [2512, 3476, 0], "source": "unit fixture: Hudon's island shore"})
}

fn rock_step(extra: serde_json::Value) -> serde_json::Value {
    let mut args = lake_interact("crossing_rock_waterfall_quest", "Swim to", extra);
    args["target"]["tile"] = serde_json::json!([2512, 3468, 0]);
    args["target"]["source"] = "unit fixture: rock tile".into();
    args
}

#[test]
fn generated_data_marks_the_content_approach_triggers() {
    if !api::test_support::game_data_available() {
        return;
    }
    use reach::ApproachMode::{Always, Never, Unreachable};
    compile_context_test(|cx| {
        let loc = |config: &str| cx.selected.loc_by_config(config).unwrap();
        // `[aploc1]` and `[aplocu]` with no op script (`quest_waterfall.rs2:187,213`).
        assert_eq!(
            loc("crossing_rock_waterfall_quest").approach_op("swim to"),
            Always(10)
        );
        assert_eq!(
            loc("crossing_rock_waterfall_quest").approach_use(),
            Always(10)
        );
        // `[aploc2]` rocks (`quest_desertrescue.rs2:231-247`) and the guide rope.
        assert_eq!(loc("ttcellclimbrock1").approach_op("Climb-to"), Always(10));
        assert_eq!(
            loc("oldbridge_guiderope").approach_op("Fire-at"),
            Always(10)
        );
        // The tree has an `[oploc1]` and an `[oplocu]` script: the player stands at it.
        assert_eq!(
            loc("overhanging_tree1_waterfall_quest").approach_use(),
            Never
        );
        assert_eq!(
            loc("overhanging_tree1_waterfall_quest").approach_op("Climb"),
            Never
        );
        // A plain op loc.
        assert_eq!(loc("bookcase_waterfall_quest").approach_op("Search"), Never);
        // NPCs: Charlie has only `[apnpc1]` (`charlie.rs2:1`); Wormbrain has `[opnpc1]` and
        // `[apnpc1]` (`wormbrain.rs2:13-14`), so the approach script serves him only when
        // no stand is reachable.
        let npc = |config: &str| cx.selected.npc_by_config(config).unwrap();
        assert_eq!(npc("grandtree_charlie").approach_op("Talk-to"), Always(10));
        // His `p_aprange(3)` runs only when sight fails (`wormbrain.rs2:15-18`), so the range is 10.
        assert_eq!(npc("wormbrain").approach_op("talk-to"), Unreachable(10));
        // `death_barman.rs2:1-4` serves the click inside 3 tiles.
        assert_eq!(npc("death_barman").approach_op("Talk-to"), Always(3));
        // The Ardougne zoo minder serves the talk inside 5 tiles (`mm_monkey_minder.rs2:1-4`).
        assert_eq!(npc("mm_monkey_minder").approach_op("Talk-to"), Always(5));
        assert_eq!(npc("cook").approach_op("Talk-to"), Never);
    });
}

#[test]
fn approach_loc_in_range_is_clicked_with_no_walk_even_when_unreachable() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(2512, 3478);
        let rock = lake_loc(
            cx,
            "crossing_rock_waterfall_quest",
            "Swim to",
            tile(2512, 3468),
            player,
        );
        let snapshot = lake_snapshot(player, vec![rock]);
        // The rock is across water: the flood from the island never reaches it, and
        // `reachable_only` forbids a click on an unreachable loc, but an approach
        // trigger is served from range.
        let mut ledger = None;
        with_tick_scene_reach(&snapshot, &mut ledger, 1, |tick| {
            assert!(Target::flood_known(tick.cx.snapshot()));
            let rock = snapshot.locs()[0].clone();
            assert_eq!(Target::loc(&rock).steps(tick.cx.snapshot()), None);
        });
        for extra in [
            serde_json::json!({}),
            serde_json::json!({"reachable_only": true}),
            serde_json::json!({"anchor": shore_anchor(), "radius": 14}),
        ] {
            let plan =
                compile_interact(test_args::<InteractArgs>(rock_step(extra.clone())), cx).unwrap();
            let ledger = lake_run(&plan, &snapshot);
            assert_eq!(
                walk_request_count(&ledger),
                0,
                "{extra}: no walk across water"
            );
            assert!(
                matches!(
                    emitted(&ledger),
                    InteractReq::Loc { x: 2512, z: 3468, level: 0, action, .. } if action == "Swim to"
                ),
                "{extra}: sends the Swim to click from the island, got {:?}",
                describe(&ledger)
            );
        }
    });
}

#[test]
fn approach_loc_out_of_range_walks_into_range_not_to_a_stand() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        // The raft lands the player at 2512,3481 (`quest_waterfall.rs2:155`): 13 tiles
        // from the rock, outside the 10-tile approach range.
        let player = tile(2512, 3481);
        let rock = lake_loc(
            cx,
            "crossing_rock_waterfall_quest",
            "Swim to",
            tile(2512, 3468),
            player,
        );
        let snapshot = lake_snapshot(player, vec![rock]);
        let plan = compile_interact(
            test_args::<InteractArgs>(rock_step(serde_json::json!({}))),
            cx,
        )
        .unwrap();
        let ledger = lake_run(&plan, &snapshot);
        assert!(
            matches!(
                last_effect(&ledger),
                HostEffect::Walk(request)
                    if request.radius == 0
                        && request.loc_id.is_none()
                        && request.target != tile(2512, 3468)
                        && (request.target.z - 3468).abs() <= 10
                        && (2510..=2514).contains(&request.target.x)
                        && (3476..=3481).contains(&request.target.z)
            ),
            "the walk goes to an island tile within 10 of the rock with sight of it, got {:?}",
            describe(&ledger)
        );
        assert_eq!(walk_request_count(&ledger), 1);
    });
}

#[test]
fn op_trigger_loc_still_needs_its_stand() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(2512, 3478);
        let book = lake_loc(
            cx,
            "bookcase_waterfall_quest",
            "Search",
            tile(2512, 3468),
            player,
        );
        let snapshot = lake_snapshot(player, vec![book]);
        let step = lake_interact(
            "bookcase_waterfall_quest",
            "Search",
            serde_json::json!({"anchor": shore_anchor(), "radius": 14}),
        );
        let plan = compile_interact(test_args::<InteractArgs>(step), cx).unwrap();
        let ledger = lake_run(&plan, &snapshot);
        // The same loc place and anchor as the rock above, but its op is an operate
        // trigger: the player must stand beside it, so the step asks for that stand
        // (radius one on the loc) and sends no click.
        assert!(
            matches!(
                last_effect(&ledger),
                HostEffect::Walk(request)
                    if request.target == tile(2512, 3468) && request.radius == 1
            ),
            "an op-trigger loc is approached to its stand, got {:?}",
            describe(&ledger)
        );
        assert!(!ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .any(|action| matches!(action.effect, HostEffect::Interaction(_))));
    });
}

fn rope_snapshot(cx: &CompileContext<'_>, player: WorldTile, locs: Vec<LocView>) -> GameSnapshot {
    let mut snapshot = lake_snapshot(player, locs);
    snapshot.seed_inventory(
        vec![ItemView {
            def: def(resolve_obj(cx, "rope").unwrap(), "Rope"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    snapshot
}

#[test]
fn rope_on_an_approach_loc_is_used_from_range_with_no_walk() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(2512, 3478);
        let rock = lake_loc(
            cx,
            "crossing_rock_waterfall_quest",
            "Swim to",
            tile(2512, 3468),
            player,
        );
        let snapshot = rope_snapshot(cx, player, vec![rock]);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "rope",
                "target": {"loc": "crossing_rock_waterfall_quest"},
                "anchor": island_anchor(),
                "radius": 14
            })),
            cx,
        )
        .unwrap();
        let ledger = lake_run(&plan, &snapshot);
        assert_eq!(walk_request_count(&ledger), 0, "no walk across water");
        assert!(
            matches!(
                emitted(&ledger),
                InteractReq::UseOn { kind, x: 2512, z: 3468, .. } if kind == "loc"
            ),
            "rope is used on the rock from the island, got {:?}",
            describe(&ledger)
        );
    });
}

#[test]
fn rope_on_an_op_trigger_loc_still_needs_its_stand() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let player = tile(2512, 3478);
        let tree = lake_loc(
            cx,
            "overhanging_tree1_waterfall_quest",
            "Climb",
            tile(2512, 3468),
            player,
        );
        let snapshot = rope_snapshot(cx, player, vec![tree]);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "rope",
                "target": {"loc": "overhanging_tree1_waterfall_quest"},
                "anchor": island_anchor(),
                "radius": 14
            })),
            cx,
        )
        .unwrap();
        let ledger = lake_run(&plan, &snapshot);
        assert!(
            matches!(
                last_effect(&ledger),
                HostEffect::Walk(request)
                    if request.target == tile(2512, 3468) && request.radius == 1
            ),
            "the tree has an operate trigger, so the use waits for its stand, got {:?}",
            describe(&ledger)
        );
    });
}

// An NPC with an approach script: Wormbrain talks from outside his railed cell
// (`wormbrain.rs2:13-14`, line of sight then `p_aprange(3)`), and Charlie from
// beside his one-tile cell (`charlie.rs2:1`). The cell is a ring of blocked tiles
// that stops no sight line.

fn cell_scene(npc: WorldTile) -> api::snapshot::SceneView {
    let (base_x, base_z, size) = (npc.x - 32, npc.z - 32, 64);
    let mut flags = vec![0; (size * size) as usize];
    for dx in -1..=1 {
        for dz in -1..=1 {
            if (dx, dz) != (0, 0) {
                flags[((npc.x + dx - base_x) * size + npc.z + dz - base_z) as usize] =
                    client::dash3d::CollisionFlag::SQ_BLOCKED;
            }
        }
    }
    api::snapshot::SceneView {
        available: true,
        base_x,
        base_z,
        level: 0,
        width: size,
        height: size,
        collision_flags: flags,
    }
}

fn cell_npc(
    cx: &CompileContext<'_>,
    config: &str,
    at: WorldTile,
    player: WorldTile,
) -> api::snapshot::NpcView {
    let mut npc = cow(resolve_npc(cx, config).unwrap(), 7, at, player);
    npc.size = 1;
    npc.actions = vec![Some("Talk-to".into())];
    npc
}

fn cell_snapshot(npc: api::snapshot::NpcView, player: WorldTile) -> GameSnapshot {
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(player));
    snapshot.seed_scene(cell_scene(npc.tile));
    snapshot.seed_npcs(vec![npc]);
    snapshot
}

fn begin_talk(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    npc_id: i32,
) -> ActionHandle<dialogue::Dialogue> {
    with_tick_scene_reach(snapshot, ledger, 1, |tick| {
        tick.actions
            .begin::<dialogue::Dialogue>(
                dialogue::DialogueArgs {
                    target: dialogue::DialogueTarget::Npc {
                        id: npc_id,
                        name: Arc::from("Wormbrain"),
                    },
                    options: dialogue::DialogueOptions::continue_only(),
                },
                &mut tick.cx,
            )
            .unwrap()
    })
}

#[test]
fn talk_to_a_caged_npc_clicks_from_range_with_sight() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        // Wormbrain's cell and the walkway outside it (`m47_49.jm2:5195`).
        let cell = tile(3014, 3186);
        for (config, player) in [
            ("wormbrain", tile(3016, 3188)),
            ("grandtree_charlie", tile(3017, 3189)),
        ] {
            let npc = cell_npc(cx, config, cell, player);
            let id = npc.r#type.unwrap() as i32;
            let snapshot = cell_snapshot(npc, player);
            let mut ledger = None;
            let _handle = begin_talk(&snapshot, &mut ledger, id);
            assert_eq!(
                walk_request_count(&ledger),
                0,
                "{config}: no walk to the cage"
            );
            assert!(
                matches!(
                    last_effect(&ledger),
                    HostEffect::Interaction(InteractReq::Npc { action, index: Some(7), .. })
                        if action == "Talk-to"
                ),
                "{config}: the talk is clicked from outside the cell, got {:?}",
                describe(&ledger)
            );
        }
    });
}

#[test]
fn talk_to_a_caged_npc_out_of_range_walks_to_a_tile_with_sight_not_to_the_cage() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let cell = tile(3014, 3186);
        let player = tile(3024, 3198);
        let npc = cell_npc(cx, "wormbrain", cell, player);
        let id = npc.r#type.unwrap() as i32;
        let snapshot = cell_snapshot(npc, player);
        let mut ledger = None;
        let _handle = begin_talk(&snapshot, &mut ledger, id);
        // The route is assessed first (no flood depth to the stand yet), then walked.
        let (HostEffect::Walk(request) | HostEffect::AssessWalk(request)) = last_effect(&ledger)
        else {
            panic!("expected a walk, got {:?}", describe(&ledger));
        };
        assert_eq!(request.radius, 0, "an exact tile, not the cage");
        assert!(
            request.target != cell
                && (request.target.x - cell.x)
                    .abs()
                    .max((request.target.z - cell.z).abs())
                    <= 10,
            "a tile inside the approach range, got {:?}",
            request.target
        );
        assert_eq!(
            api::query::loc_approach::approach_line_of_sight(
                snapshot.scene(),
                cell,
                1,
                1,
                request.target
            ),
            Some(true)
        );
    });
}

#[test]
fn talk_to_a_reachable_npc_with_an_op_script_still_walks_to_it() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        // Wormbrain has an operate script too: with no cage the stand rule holds.
        let player = tile(3017, 3190);
        let mut npc = cell_npc(cx, "wormbrain", tile(3022, 3195), player);
        npc.distance = 5;
        let id = npc.r#type.unwrap() as i32;
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(player));
        snapshot.seed_scene(cell_scene(tile(3014, 3186)));
        snapshot.seed_npcs(vec![npc]);
        let mut ledger = None;
        let _handle = begin_talk(&snapshot, &mut ledger, id);
        let npc_tile = tile(3022, 3195);
        assert!(
            matches!(
                last_effect(&ledger),
                HostEffect::Walk(request)
                    if request.radius == 0
                        && (request.target.x - npc_tile.x).abs()
                            + (request.target.z - npc_tile.z).abs()
                            == 1
            ),
            "a reachable NPC is walked to a stand beside it, got {:?}",
            describe(&ledger)
        );
    });
}

#[test]
fn interact_with_a_caged_npc_clicks_from_range_and_walks_to_sight_when_far() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let cell = tile(3014, 3186);
        let step = serde_json::json!({
            "target": {"npc": "wormbrain"},
            "op": "Talk-to",
            "anchor": {"tile": [3014, 3186, 0], "source": "unit fixture: Wormbrain's cell"},
            "radius": 4
        });
        let plan = compile_interact(test_args::<InteractArgs>(step), cx).unwrap();

        let near = tile(3016, 3188);
        let snapshot = cell_snapshot(cell_npc(cx, "wormbrain", cell, near), near);
        let ledger = lake_run(&plan, &snapshot);
        assert_eq!(walk_request_count(&ledger), 0);
        assert!(
            matches!(emitted(&ledger), InteractReq::Npc { action, index: Some(7), .. } if action == "Talk-to"),
            "clicked from outside the cell, got {:?}",
            describe(&ledger)
        );

        let far = tile(3024, 3198);
        let snapshot = cell_snapshot(cell_npc(cx, "wormbrain", cell, far), far);
        let ledger = lake_run(&plan, &snapshot);
        assert!(
            matches!(
                last_effect(&ledger),
                HostEffect::Walk(request) if request.radius == 0 && request.target != cell
            ),
            "far away it walks to a tile with sight first, got {:?}",
            describe(&ledger)
        );
    });
}

#[test]
fn use_on_a_caged_npc_with_an_approach_script_is_used_from_range() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let cell = tile(3014, 3186);
        let plan: Arc<dyn StepPlan> = Arc::new(UseOnPlan {
            cast: None,
            item: Arc::from("Rope"),
            item_id: resolve_obj(cx, "rope").unwrap(),
            target_id: resolve_npc(cx, "wormbrain").unwrap(),
            npc_ids: None,
            product: None,
            until: None,
            no_product: None,
            kind: Arc::from("npc"),
            target_name: Some(Arc::from("Wormbrain")),
            tile: Some(cell),
            radius: 4,
            settle_ms: None,
            target_tile: None,
            default_dialogue: true,
            dialogue_options: None,
            approach: reach::ApproachMode::Always(3),
        });
        for (player, walks) in [(tile(3016, 3188), false), (tile(3024, 3198), true)] {
            let mut snapshot = cell_snapshot(cell_npc(cx, "wormbrain", cell, player), player);
            snapshot.seed_inventory(
                vec![ItemView {
                    def: def(resolve_obj(cx, "rope").unwrap(), "Rope"),
                    container: ItemContainer::Inventory,
                    action_family: ItemActionFamily::Held,
                    slot: 0,
                    count: 1,
                    actions: vec![],
                    component_id: 3214,
                }],
                28,
            );
            let ledger = lake_run(&plan, &snapshot);
            if walks {
                assert!(
                    matches!(
                        last_effect(&ledger),
                        HostEffect::Walk(request) if request.radius == 0 && request.target != cell
                    ),
                    "far away it walks to a tile with sight, got {:?}",
                    describe(&ledger)
                );
            } else {
                assert_eq!(walk_request_count(&ledger), 0);
                assert!(
                    matches!(
                        emitted(&ledger),
                        InteractReq::UseOn { kind, index: Some(7), .. } if kind == "npc"
                    ),
                    "the use is sent from outside the cell, got {:?}",
                    describe(&ledger)
                );
            }
        }
    });
}
