use api::snapshot::WorldTile;
use client::dash3d::CollisionFlag;
use nav_planner::collision::WorldCollision;
use nav_planner::tile::Tile;
use nav_planner::transport::TransportGraph;
use nav_planner::world::NavWorld;

use std::sync::Arc;

use super::{
    available_levels, cached_remaining_path, cached_remaining_path_view, click_to_tile,
    decode_sidecar_file, drop_flags_sidecar, ensure_flags_sidecar, flags_load_count,
    flags_sidecar_for, flags_sidecar_state, flood_cache_occupied, format_walkto_status,
    last_picker_layout, map_reach_bitset, pack, pan_by, picker_map_window, picker_nested_in_game,
    reach_binding_occupied, reach_bitset, reset_flags_load_count, reset_route_cache, right_align_x,
    route_flatten_count, set_navflags_binding, set_pack, set_reach_binding, sidecar_for_grid, snap,
    walkto_actions_enabled, walkto_canvas_flags, walkto_footer_labels, walkto_selection_caption,
    walkto_window_flags, zoom_toward, FlagSidecar, FlagsSidecarState, WalktoCaption,
    ROUTE_THROUGH_ZONES_TOOLTIP,
};
use crate::rail::{BASE_WINDOW_H, BASE_WINDOW_W};
use crate::session::Session;
use crate::test_support::{map_fixture, map_play_fixture, TestDir};
use crate::theme::PANEL_WIDTH;
use crate::walk_map::{overlay_colors, WalkMapRenderer};
use dear_imgui_rs::WindowFlags;
use frontend_core::test_support::IsolatedStores;
use frontend_core::walk_map::{WalkMap, WalkRouteSource};

// REACH/FLOOD/FLAGS/PACK/ROUTE_TILES share FLAGS_TEST_LOCK — one process-global
// lock for every test that mutates picker statics (incl. Session drop →
// set_pack(None)). Do not reintroduce separate REACH_TEST_LOCK /
// FLOOD_TEST_LOCK; they raced. Lock order: see `picker::lock_nav_statics`.

thread_local! {
    static MAP_ROUTE_BARRIER: std::cell::RefCell<Option<Arc<std::sync::Barrier>>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn before_map_route() {
    MAP_ROUTE_BARRIER.with(|barrier| {
        if let Some(barrier) = barrier.borrow().as_ref() {
            barrier.wait();
        }
    });
}

#[test]
fn route_cache_bind_does_not_deadlock_slot_tick() {
    const CHILD: &str = "PANEL_ROUTE_BIND_DEADLOCK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // Isolate the watchdog: an old-code lock cycle must fail this test,
        // not leave blocked threads holding the suite's picker statics.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "picker::tests::route_cache_bind_does_not_deadlock_slot_tick",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "route bind child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        return;
    }

    let (done, finished) = std::sync::mpsc::channel();
    let watchdog = std::thread::spawn(move || {
        if finished
            .recv_timeout(std::time::Duration::from_secs(60))
            .is_err()
        {
            eprintln!("route bind watchdog: navs -> WalkArm / WalkArm -> navs deadlock");
            std::process::exit(1);
        }
    });
    let _nav = super::lock_nav_statics();
    let mut session = Session::new();
    session.set_focus_for_test("alice");
    let arms = host_play::WalkArms::default();
    let mut arm = host_play::WalkArm::default();
    arm.route = Some(Arc::new(test_route()));
    arm.route_generation = 42;
    let arm = Arc::new(host_play::SharedMutex::new(arm));
    arms.lock()
        .unwrap()
        .insert("alice".into(), Arc::clone(&arm));
    session.core.set_walk_arms(arms);
    session
        .core
        .set_play(Some(frontend_core::test_support::empty_play(
            &host_play::PlayOptions {
                host: "127.0.0.1".into(),
                transport: client::Transport::Tcp,
                port: 43594,
                cache_dir: std::env::temp_dir().to_string_lossy().into_owned(),
                lowmem: true,
                mainland: false,
            },
        )));
    let paint = session.core.play_for_test().unwrap().script_nav_paint();
    let runner = session.core.live_runner().share();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    MAP_ROUTE_BARRIER.with(|hook| *hook.borrow_mut() = Some(Arc::clone(&barrier)));
    let (ready, navs_locked) = std::sync::mpsc::channel();
    let slot = std::thread::spawn(move || {
        // This handle owns exactly Play::navs. The real slot tick holds it
        // across ordinary_movement_owned -> slot_escape -> manual_arm.lock.
        paint.with_map_route("alice", |_| {
            ready.send(()).unwrap();
            barrier.wait();
            let _manual = arm.lock().unwrap();
            // The frame must also release the runner before waiting on navs.
            let _runner_lock = runner.lock_for_test();
        });
    });
    navs_locked
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    super::bind_focused_route_cache(&session, Some(wt(2, 0)));
    MAP_ROUTE_BARRIER.with(|hook| *hook.borrow_mut() = None);
    slot.join().unwrap();
    assert_eq!(
        super::lock_route_path().as_slice(),
        &[(wt(3, 0), true), (wt(4, 0), true), (wt(5, 0), false)],
    );
    assert_eq!(route_flatten_count(), 1);
    super::bind_focused_route_cache(&session, Some(wt(2, 0)));
    assert_eq!(route_flatten_count(), 1, "cache hit must not flatten again");
    done.send(()).unwrap();
    watchdog.join().unwrap();
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("")
}

#[test]
fn inverted_test_lock_order_panics_instead_of_deadlocking() {
    static INVERTED: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static ORDERED: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // Data mutex then nav lock: the canvas route-path hold that deadlocked
    // against Session drop (nav lock, then ROUTE_TILES).
    let data_then_nav = std::thread::spawn(|| {
        let _data = super::lock_data(&INVERTED);
        let _nav = super::lock_nav_statics();
    })
    .join();
    // Nav lock then the ImGui context guard.
    let nav_then_imgui = std::thread::spawn(|| {
        let _nav = super::lock_nav_statics();
        let _imgui = crate::test_support::imgui_context_guard();
    })
    .join();
    for result in [data_then_nav, nav_then_imgui] {
        let payload = result.expect_err("an inverted lock order must panic");
        let text = panic_text(payload.as_ref());
        assert!(text.starts_with("lock order:"), "{text}");
    }
    // The documented order nests, and a nav holder may re-enter the nav lock
    // under a data mutex (the canvas draw floods while holding the path).
    let _imgui = crate::test_support::imgui_context_guard();
    let _nav = super::lock_nav_statics();
    let _data = super::lock_data(&ORDERED);
    let _again = super::lock_nav_statics();
}

/// A `w`×`h` all-walkable level-0 world at `origin`.
fn open_world_at(origin: (i32, i32), w: usize, h: usize) -> NavWorld {
    NavWorld::from_parts(
        WorldCollision {
            origin: WorldTile {
                x: origin.0,
                z: origin.1,
                level: 0,
            },
            width: w,
            height: h,
            walk: vec![0u8; w * h],
            blocked: vec![0u64; (w * h).div_ceil(64)],
            flags: None,
        },
        TransportGraph::default(),
        Vec::new(),
    )
}

/// A `w`×`h` all-walkable level-0 world at (0,0).
fn open_world(w: usize, h: usize) -> NavWorld {
    open_world_at((0, 0), w, h)
}

#[test]
fn snap_click_to_nearest_walkable() {
    let w = open_world(3, 3);
    let t = snap(&w, 1.4, 1.4, 0).unwrap();
    assert_eq!(
        t,
        Tile {
            x: 1,
            z: 1,
            level: 0
        }
    );
}

#[test]
fn snap_wall_click_lands_on_nearest_walkable() {
    // The world's x=2 tile is a wall; (1,0) wins the Chebyshev/Manhattan
    // tie over (3,0) by iteration order.
    let mut flags = vec![0u32; 5];
    flags[2] = CollisionFlag::WALK_BLOCK_FLAGS as u32;
    let (walk, blocked) = nav_planner::collision::pack_walk(&flags);
    let w = NavWorld::from_parts(
        WorldCollision {
            origin: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            width: 5,
            height: 1,
            walk,
            blocked,
            flags: None,
        },
        TransportGraph::default(),
        Vec::new(),
    );
    let t = snap(&w, 2.2, 0.1, 0).unwrap();
    assert_eq!(
        t,
        Tile {
            x: 1,
            z: 0,
            level: 0
        }
    );
}

#[test]
fn snap_returns_none_on_level_without_walkables() {
    let w = open_world(3, 3);
    assert_eq!(snap(&w, 1.4, 1.4, 1), None);
}

#[test]
fn snap_returns_none_when_walkable_is_outside_radius_16() {
    // 40-wide open row with a hole of blocked tiles except x=0. A click at
    // x=20 is Chebyshev 20 from the only walkable, so radius-16 snap misses
    // instead of scanning the whole plane.
    let mut flags = vec![CollisionFlag::WALK_BLOCK_FLAGS as u32; 40];
    flags[0] = 0;
    let (walk, blocked) = nav_planner::collision::pack_walk(&flags);
    let w = NavWorld::from_parts(
        WorldCollision {
            origin: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            width: 40,
            height: 1,
            walk,
            blocked,
            flags: None,
        },
        TransportGraph::default(),
        Vec::new(),
    );
    assert_eq!(snap(&w, 20.2, 0.1, 0), None);
    assert_eq!(
        snap(&w, 4.2, 0.1, 0).unwrap(),
        Tile {
            x: 0,
            z: 0,
            level: 0
        }
    );
}

#[test]
fn zoom_toward_keeps_the_world_point_under_the_cursor() {
    let size = [100.0, 100.0];
    let click = [50.0, 50.0];
    let (c, rem) = zoom_toward((3220, 3220), (0.0, 0.0), 2.0, 4.0, size, click);
    assert_eq!(c, (3220, 3220));
    assert!(rem.0.abs() < 1e-4 && rem.1.abs() < 1e-4);
    let click = [75.0, 50.0];
    let ((cx, cz), rem) = zoom_toward((3220, 3220), (0.0, 0.0), 2.0, 4.0, size, click);
    // World x under the cursor is 3220 + 25/2 = 3232.5; at 4px/tile the same
    // click is 6.25 tiles right of centre, so centre.x + rem.x = 3232.5 - 6.25.
    let world = cx as f32 + rem.0 + (75.0 - 50.0) / 4.0;
    assert!((world - 3232.5).abs() < 1e-3, "world={world} cz={cz}");
}

#[test]
fn available_levels_lists_planes_with_content() {
    let w = open_world(3, 3);
    // An all-walkable single-plane world lists the ground plane only.
    assert_eq!(available_levels(&w), vec![0]);
    // A 4-plane world with a stamped level-1 plane lists it too.
    let mut flags = vec![0u32; 4 * 9];
    flags[9 + 4] = CollisionFlag::WALK_SCENERY as u32;
    let (walk, blocked) = nav_planner::collision::pack_walk(&flags);
    let w2 = NavWorld::from_parts(
        WorldCollision {
            origin: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            width: 3,
            height: 3,
            walk,
            blocked,
            flags: None,
        },
        TransportGraph::default(),
        Vec::new(),
    );
    assert_eq!(available_levels(&w2), vec![0, 1]);
}

#[test]
fn click_to_tile_maps_canvas_click_through_centre_and_scale() {
    let w = open_world(3, 3);
    // Canvas centre is the centre tile.
    let t = click_to_tile(&w, (1, 1), 10.0, [50.0, 50.0], [100.0, 100.0], 0).unwrap();
    assert_eq!(
        t,
        Tile {
            x: 1,
            z: 1,
            level: 0
        }
    );
    // 14px right of centre at 10px/tile -> east (higher x).
    let t = click_to_tile(&w, (1, 1), 10.0, [64.0, 50.0], [100.0, 100.0], 0).unwrap();
    assert_eq!(
        t,
        Tile {
            x: 2,
            z: 1,
            level: 0
        }
    );
    // 20px below centre is south (lower z): north is up on the canvas.
    let t = click_to_tile(&w, (1, 1), 10.0, [50.0, 70.0], [100.0, 100.0], 0).unwrap();
    assert_eq!(
        t,
        Tile {
            x: 1,
            z: 0,
            level: 0
        }
    );
}

#[test]
fn pan_by_accumulates_sub_tile_remainder_at_fine_and_coarse_zoom() {
    // 2px/tile: a 3px drag is 1.5 tiles; the whole tile lands now and the
    // half tile stays in the remainder. Sign pins "content follows the
    // cursor": positive mouse dx pans west (smaller centre.x), matching
    // the existing `CENTRE_X -= delta/scale`.
    let ((cx, _cz), rem) = pan_by((3200, 3200), (0.0, 0.0), -3.0, 0.0, 2.0);
    assert_eq!(cx, 3201);
    assert!((rem.0 - 0.5).abs() < 1e-5);
    let ((cx, _), rem) = pan_by((3200, 3200), (0.0, 0.0), 3.0, 0.0, 2.0);
    assert_eq!(cx, 3199);
    assert!((rem.0 + 0.5).abs() < 1e-5);
    // The leftover half tile plus another 1px (0.5 tile) completes a
    // second tile.
    let ((cx2, _), rem2) = pan_by((cx, 3200), rem, 1.0, 0.0, 2.0);
    assert_eq!(cx2, 3198);
    assert!(rem2.0.abs() < 1e-5);
    // 16px/tile: an 8px drag is 0.5 tile — the centre must not stay stuck
    // waiting for a full tile.
    let (c, rem) = pan_by((3200, 3200), (0.0, 0.0), 8.0, 0.0, 16.0);
    assert_eq!(c.0, 3200);
    assert!(rem.0.abs() > 0.4);
}

#[test]
fn walkto_window_flags_capture_wheel_on_the_canvas() {
    let w = walkto_window_flags();
    assert!(
        w.contains(WindowFlags::NO_SCROLLBAR),
        "hide the imgui window scrollbar"
    );
    assert!(
        w.contains(WindowFlags::NO_SCROLL_WITH_MOUSE),
        "wheel over WalkTo must zoom the map, not scroll the window"
    );
    let c = walkto_canvas_flags();
    assert!(c.contains(WindowFlags::NO_SCROLLBAR));
    assert!(c.contains(WindowFlags::NO_SCROLL_WITH_MOUSE));
}

#[test]
fn right_align_x_sits_the_cluster_on_the_content_edge() {
    // cursor 12, 400px remaining, 80px cluster → 332.
    assert_eq!(right_align_x(12.0, 400.0, 80.0), 332.0);
}

#[test]
fn walkto_footer_adds_teleport_on_local_engine() {
    assert_eq!(walkto_footer_labels(false), &["recentre", "Walk", "Send"]);
    assert_eq!(
        walkto_footer_labels(true),
        &["recentre", "Walk", "Send", "Teleport"]
    );
}

#[test]
fn walkto_actions_enable_teleport_without_a_walk_target() {
    let world = open_world(3, 3);
    let mut model = WalkMap::new();
    let miss = Tile {
        x: 1000,
        z: 1001,
        level: 1,
    };
    let hit = Tile {
        x: 1,
        z: 1,
        level: 0,
    };
    assert_eq!(walkto_actions_enabled(None, true), (false, false));
    assert_eq!(walkto_selection_caption(None, true), WalktoCaption::None);
    assert_eq!(model.select_tile(&world, miss), None);
    assert_eq!(walkto_actions_enabled(model.pending(), true), (false, true));
    assert_eq!(
        format_walkto_status(walkto_selection_caption(model.pending(), true), "ok"),
        "blocked 1000 1001 1 (teleport only) · ok"
    );
    assert_eq!(
        format_walkto_status(walkto_selection_caption(model.pending(), false), "ok"),
        "blocked 1000 1001 1 · ok"
    );
    assert_eq!(model.select_tile(&world, hit), Some(hit));
    assert_eq!(walkto_actions_enabled(model.pending(), true), (true, true));
    assert_eq!(
        walkto_actions_enabled(model.pending(), false),
        (true, false)
    );
    assert_eq!(
        format_walkto_status(walkto_selection_caption(model.pending(), false), "ok"),
        "selected 1 1 0 (walk target 1 1) · ok"
    );
}

#[test]
fn picker_map_window_builds_headless() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = crate::test_support::imgui_context();
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0).renderer_has_textures(),
    );
    let ui = ctx.frame();
    let mut s = Session::new();
    s.walkto_open = true;
    let mut open = true;
    let mut map = WalkMapRenderer::new();
    picker_map_window(ui, &mut s, &open_world(3, 3), &mut open, None, &mut map);
    ctx.render();
    assert!(open, "the window must stay open until Walk is confirmed");
}
#[test]
fn route_through_zones_checkbox_toggles_and_resets_on_each_picker_open() {
    let _guard = crate::test_support::imgui_context_guard();
    assert_eq!(
        ROUTE_THROUGH_ZONES_TOOLTIP,
        "Allows routes past monsters that may kill your bot."
    );
    let mut ctx = crate::test_support::imgui_context();
    let world = open_world(3, 3);

    for marked in [false, true] {
        super::note_closed();
        let mut session = Session::new();
        // The per-WalkTo checkbox is shown only under a saved Never policy.
        peer_sets_danger_zones(&session.preferences, &session, false);
        session.route_through_zones = true;
        if marked {
            session.open_walkto_for_fleet();
        } else {
            session.walkto_open = true;
        }
        picker_click_frame(&mut ctx, &mut session, &world, [0.0, 0.0], false);
        assert!(
            !session.route_through_zones,
            "opening from {} starts with zones avoided",
            if marked { "marked Fleet" } else { "chrome" }
        );

        let rect = super::last_picker_layout().route_zones_rect;
        let checkbox = [
            (rect[0][0] + rect[1][0]) * 0.5,
            (rect[0][1] + rect[1][1]) * 0.5,
        ];
        picker_click_frame(&mut ctx, &mut session, &world, checkbox, true);
        picker_click_frame(&mut ctx, &mut session, &world, checkbox, false);
        assert!(
            session.route_through_zones,
            "clicking the checkbox opts this WalkTo into zone crossing"
        );
        picker_click_frame(&mut ctx, &mut session, &world, checkbox, false);
        assert!(
            session.route_through_zones,
            "the selection lasts for the current open picker"
        );

        super::note_closed();
        session.route_through_zones = true;
        session.walkto_open = true;
        picker_click_frame(&mut ctx, &mut session, &world, [0.0, 0.0], false);
        assert!(
            !session.route_through_zones,
            "the next open resets the per-WalkTo choice"
        );
    }
}

fn probability_picker_session(
    world: &NavWorld,
    origin: Tile,
) -> (map_fixture::MapFixture, Session) {
    use api::snapshot::{
        ActorView, GameSnapshot, HitmarkView, HitmarksView, LocalPlayerView, PlayerView, StatView,
        VarpView, WorldStateView,
    };

    let fixture = map_fixture::MapFixture::new(world, "local-289");
    let mut session = Session::new();
    session.preferences.reload().unwrap();
    session.poll_panel_preferences();
    session
        .launcher
        .install_template(frontend_core::launch::ProfileTemplate::from_host(
            Arc::clone(&fixture.template),
        ));
    session.set_focus_for_test("alice");
    session
        .core
        .set_play(Some(map_play_fixture::play(&fixture.template, origin)));
    session.statuses.refresh_from_play(&session.core);
    let at = WorldTile {
        x: origin.x,
        z: origin.z,
        level: origin.level,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tile(at);
    snapshot.seed_local_player(LocalPlayerView {
        player: PlayerView {
            index: 0,
            network: at,
            actor: ActorView {
                name: Some("alice".into()),
                actions: Vec::new(),
                tile: at,
                distance: 0,
                animation: -1,
                animation_frame: 0,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: 0,
                health: 1,
                total_health: 1,
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat: false,
            },
            combat_level: 3,
            skill_level: 1,
            headicons: 0,
            weapon: None,
        },
        energy: 100,
        weight: 0,
        animation_update: None,
    });
    snapshot.seed_stats(
        [1, 3, 5]
            .into_iter()
            .map(|index| StatView {
                index,
                name: api::snapshot::stat_name(index as usize).into(),
                effective: 1,
                base: 1,
                xp: 0,
                used: true,
            })
            .collect(),
    );
    snapshot.seed_varps(vec![VarpView {
        index: 173,
        value: 0,
    }]);
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_equipment(Vec::new());
    snapshot.seed_npcs(Vec::new());
    snapshot.seed_players(Vec::new());
    snapshot.seed_projectiles(Vec::new());
    snapshot.seed_world(WorldStateView {
        level: at.level,
        player_count: 1,
        ..WorldStateView::default()
    });
    snapshot.seed_hitmarks(HitmarksView {
        marks: [HitmarkView {
            value: 0,
            kind: 0,
            cycle: 0,
        }; 4],
        loop_cycle: 0,
    });
    let input = host_play::admission::capture(&snapshot, false, None, false, None);
    assert_eq!(input.hp, 1);
    assert!(!input.missing_facts(), "{input:?}");
    let state = nav_planner::WorldState::from_snapshot(&snapshot);
    session.core.publish_test_snapshot("alice", snapshot, state);
    (fixture, session)
}

#[test]
fn probability_admission_checkbox_and_default_escape_use_the_real_picker() {
    if !api::test_support::game_data_available() {
        return;
    }
    let _guard = crate::test_support::imgui_context_guard();
    let _stores = IsolatedStores::enter("picker-probability-admission");
    let mut ctx = crate::test_support::imgui_context();
    let mut world = open_world(24, 3);
    let selected = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
    let ice = selected.npc_by_config("icewarrior").unwrap();
    world.graph.zones = Some(
        nav_planner::zones::ZoneTable::from_parts(
            vec![nav_planner::zones::Zone::npc(
                WorldTile {
                    x: 11,
                    z: 1,
                    level: 0,
                },
                1,
                nav_planner::zones::ZoneClass::Always,
                u16::MAX,
                0,
            )],
            vec![nav_planner::zones::ZoneKind::new(
                "ice",
                "Ice warrior",
                ice.id,
                57,
                false,
                false,
            )],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            world.collision.origin,
            24,
            3,
            &world.graph.wilderness,
        )
        .unwrap(),
    );
    let outside = Tile {
        x: 1,
        z: 1,
        level: 0,
    };
    let destination = Tile {
        x: 22,
        z: 1,
        level: 0,
    };
    let (_profile, mut session) = probability_picker_session(&world, outside);
    peer_sets_danger_zones(&session.preferences, &session, false);
    let world = session.core.nav_world().expect("the checked fixture world");
    super::note_closed();
    session.walkto_open = true;
    picker_click_frame(&mut ctx, &mut session, &world, [0.0, 0.0], false);
    assert!(!session.route_through_zones);
    session.select_picker_tile(&world, destination);
    assert!(!session.confirm_picker_walk(&world));
    assert!(!session.core.walk_route_armed("alice"));

    let rect = last_picker_layout().route_zones_rect;
    assert_ne!(rect, [[0.0, 0.0], [0.0, 0.0]]);
    let checkbox = [
        (rect[0][0] + rect[1][0]) * 0.5,
        (rect[0][1] + rect[1][1]) * 0.5,
    ];
    picker_click_frame(&mut ctx, &mut session, &world, checkbox, true);
    picker_click_frame(&mut ctx, &mut session, &world, checkbox, false);
    assert!(session.route_through_zones);
    session.select_picker_tile(&world, destination);
    assert!(session.confirm_picker_walk(&world));
    session
        .core
        .with_walk_arm("alice", |arm| {
            let assessment = arm.assessment.as_ref().unwrap();
            assert_eq!(format!("{:?}", assessment.verdict), "Unsurvivable");
            assert!(assessment.bound > 0.0);
            assert!(!assessment.plan.crossings.is_empty());
            assert!(arm.admission.as_ref().unwrap().grants.is_all());
            assert!(
                arm.route.is_some(),
                "explicit UI opt-in retains the honest bound"
            );
        })
        .expect("confirmed picker walk retains its arm");

    // The footer closes a successful WalkTo; a fresh open resets its choice.
    session.walkto_open = false;
    session.map_model.close();
    super::note_closed();
    session.walkto_open = true;
    picker_click_frame(&mut ctx, &mut session, &world, [0.0, 0.0], false);
    assert!(
        !session.route_through_zones,
        "a fresh picker cannot retain the previous WalkTo choice"
    );
    session.select_picker_tile(&world, destination);
    assert!(
        !session.confirm_picker_walk(&world),
        "a later strict walk cannot reuse the previous grant"
    );

    let inside = Tile {
        x: 11,
        z: 1,
        level: 0,
    };
    let (_escape_profile, mut escape) = probability_picker_session(&world, inside);
    peer_sets_danger_zones(&escape.preferences, &escape, false);
    let world = escape.core.nav_world().expect("the checked fixture world");
    super::note_closed();
    escape.walkto_open = true;
    picker_click_frame(&mut ctx, &mut escape, &world, [0.0, 0.0], false);
    assert!(!escape.route_through_zones);
    escape.select_picker_tile(&world, outside);
    assert!(escape.confirm_picker_walk(&world));
    escape
        .core
        .with_walk_arm("alice", |arm| {
            let assessment = arm.assessment.as_ref().unwrap();
            assert!(assessment.plan.complete);
            assert!(assessment.plan.crossings.is_empty());
            assert!(assessment.plan.intervals.iter().any(|row| row.escaping()));
            assert!(!format!("{:?}", assessment.verdict).starts_with("Unknown"));
            assert_eq!(
                arm.admission.as_ref().unwrap().grants,
                nav_planner::zones::ZoneExempt::NONE
            );
            assert!(
                arm.route.is_some(),
                "default UI escape needs no checkbox grant"
            );
        })
        .expect("default escape retains its walk arm");
}

/// A peer frontend sets the durable global danger-zone grant, through a
/// second service on the session's files; the session sees it once its own
/// preferences re-read.
fn peer_sets_danger_zones(peer: &frontend_core::UiPreferences, session: &Session, enabled: bool) {
    crate::test_support::patiently(|| {
        frontend_core::nav_prefs::write_nav_preference_for_test(
            peer,
            frontend_core::NavPreference::AllowDangerZones,
            enabled,
        )
        .map(|()| enabled)
        .map(|_| ())
        .map_err(|error| error.to_string())
    })
    .unwrap();
    session.preferences.reload().unwrap();
}

#[test]
fn durable_peer_changes_refresh_picker_danger_and_clear_one_shot() {
    let _guard = crate::test_support::imgui_context_guard();
    assert_eq!(
        super::GLOBAL_DANGER_WARNING,
        frontend_core::walk_permissions::GLOBAL_DANGER_WARNING
    );
    let _isolated = IsolatedStores::enter("picker-durable-danger");
    let mut ctx = crate::test_support::imgui_context();
    let world = open_world(3, 3);

    super::note_closed();
    {
        let mut session = Session::new();
        session.ui.nav.allow_danger_zones = false;
        session.walkto_open = true;
        let peer = crate::test_support::thread_preferences();
        peer_sets_danger_zones(&peer, &session, false);
        picker_click_frame(&mut ctx, &mut session, &world, [0.0, 0.0], false);
        let checkbox = super::last_picker_layout().route_zones_rect;
        assert_ne!(checkbox, [[0.0, 0.0], [0.0, 0.0]]);
        let checkbox = [
            (checkbox[0][0] + checkbox[1][0]) * 0.5,
            (checkbox[0][1] + checkbox[1][1]) * 0.5,
        ];

        session.route_through_zones = true;
        peer_sets_danger_zones(&peer, &session, true);
        picker_click_frame(&mut ctx, &mut session, &world, [0.0, 0.0], false);
        assert_eq!(
            super::last_picker_layout().route_zones_rect,
            [[0.0, 0.0], [0.0, 0.0]],
            "the latest durable global replaces the one-shot checkbox"
        );
        assert!(
            !session.route_through_zones,
            "global-on consumes the one-shot"
        );
        picker_click_frame(&mut ctx, &mut session, &world, checkbox, true);
        picker_click_frame(&mut ctx, &mut session, &world, checkbox, false);
        assert!(
            !session.route_through_zones,
            "the hidden checkbox cannot grant danger"
        );

        peer_sets_danger_zones(&peer, &session, false);
        picker_click_frame(&mut ctx, &mut session, &world, [0.0, 0.0], false);
        assert_ne!(
            super::last_picker_layout().route_zones_rect,
            [[0.0, 0.0], [0.0, 0.0]],
            "a peer turning the global off restores the one-shot control"
        );
        assert!(!session.ui.nav.allow_danger_zones);
    }

    // A damaged state database is refused when the next session opens it.
    let database = crate::test_support::thread_state_root().database_file();
    for suffix in ["-wal", "-shm"] {
        let mut side = database.clone().into_os_string();
        side.push(suffix);
        let _ = std::fs::remove_file(side);
    }
    std::fs::write(&database, b"this is not an SQLite database").unwrap();
    let mut session = Session::new();
    session.walkto_open = true;
    session
        .preferences
        .reload()
        .expect_err("a damaged database is refused");
    picker_click_frame(&mut ctx, &mut session, &world, [0.0, 0.0], false);
    assert_ne!(
        super::last_picker_layout().route_zones_rect,
        [[0.0, 0.0], [0.0, 0.0]],
        "refused preferences fail closed and show the guarded one-shot control"
    );
    assert!(!session.ui.nav.allow_danger_zones);
}

fn picker_click_frame(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut Session,
    world: &NavWorld,
    mouse: [f32; 2],
    left_down: bool,
) {
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0).renderer_has_textures(),
    );
    ctx.io_mut().add_mouse_pos_event(mouse);
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, left_down);
    {
        let ui = ctx.frame();
        let mut open = true;
        let mut map = WalkMapRenderer::new();
        picker_map_window(ui, session, world, &mut open, None, &mut map);
    }
    ctx.render();
}

#[test]
fn picker_click_selects_a_walkable_tile() {
    let _guard = crate::test_support::imgui_context_guard();
    super::note_closed();
    let mut ctx = crate::test_support::imgui_context();
    // Default open recentres on Lumbridge (3220,3220); the bake must cover
    // that so radius-16 snap can succeed (it no longer scans the whole plane).
    let world = open_world_at((3219, 3219), 3, 3);
    let mut s = Session::new();
    s.walkto_open = true;
    // FirstUseEver WalkTo is 720×560 at the default imgui origin; the
    // canvas sits under the toolbar. A click in the window interior
    // must select through the frontend map model — not pan or miss the hit target.
    assert!(
        click_to_tile(&world, (3220, 3220), 2.0, [100.0, 100.0], [200.0, 200.0], 0).is_some(),
        "lumbridge-centred 3x3 must be snappable"
    );
    picker_click_frame(&mut ctx, &mut s, &world, [0.0, 0.0], false);
    let layout = last_picker_layout();
    let mouse = [
        (layout.canvas_inner_min[0] + layout.canvas_inner_max[0]) * 0.5,
        (layout.canvas_inner_min[1] + layout.canvas_inner_max[1]) * 0.5,
    ];
    picker_click_frame(&mut ctx, &mut s, &world, mouse, false);
    picker_click_frame(&mut ctx, &mut s, &world, mouse, true);
    picker_click_frame(&mut ctx, &mut s, &world, mouse, false);
    let pending = s
        .map_model
        .pending()
        .and_then(|sel| sel.walk_target())
        .expect("click on the WalkTo canvas must snap a tile");
    assert_eq!(pending.level, 0);
    assert!(
        !s.confirm_picker_walk(&world),
        "no observed origin must refuse Walk"
    );
    assert!(
        s.map_model.pending().is_none(),
        "refused Walk must consume the pending selection"
    );
}

/// A `w`×`h` level-0 bake at (0,0) with the given per-tile flags OR'd in.
fn bake_world(w: usize, h: usize, extras: &[(i32, i32, u32)]) -> NavWorld {
    let mut flags = vec![0u32; w * h];
    for &(x, z, f) in extras {
        flags[z as usize * w + x as usize] |= f;
    }
    let (walk, blocked) = nav_planner::collision::pack_walk(&flags);
    NavWorld::from_parts(
        WorldCollision {
            origin: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            width: w,
            height: h,
            walk,
            blocked,
            flags: None,
        },
        TransportGraph::default(),
        Vec::new(),
    )
}

/// A 7×7 bake: a 3×3 open corner plus an isolated open tile moated by
/// WR_GRND; everything else blocked ground.
fn disconnected_world() -> NavWorld {
    let mut extras = Vec::new();
    for z in 0..7 {
        for x in 0..7 {
            let open = (x < 3 && z < 3) || (x == 5 && z == 5);
            if !open {
                extras.push((x, z, CollisionFlag::WR_GRND as u32));
            }
        }
    }
    bake_world(7, 7, &extras)
}

#[test]
fn pack_map_flood_report_line_reports_each_arm() {
    let player = WorldTile {
        x: 0,
        z: 0,
        level: 0,
    };
    let dest = WorldTile {
        x: 5,
        z: 5,
        level: 0,
    };
    let first = super::flood_report_line(None, 1, player, dest, 9, 1).unwrap();
    assert_eq!(first, "nav-flood: player 9 dest 1");
    // A second arm with the same tiles still reports: the arm
    // generation is part of the report key.
    let second =
        super::flood_report_line(Some((1, player, dest, 9, 1)), 2, player, dest, 9, 1).unwrap();
    assert_eq!(second, first);
    // The same arm and sizes do not re-report; a size change does.
    assert!(
        super::flood_report_line(Some((2, player, dest, 9, 1)), 2, player, dest, 9, 1).is_none()
    );
    assert!(
        super::flood_report_line(Some((2, player, dest, 9, 1)), 2, player, dest, 9, 9).is_some()
    );
}

#[test]
fn pack_map_flood_report_sizes_from_cached_sets() {
    let _guard = super::lock_nav_statics();
    let world = Arc::new(disconnected_world());
    let player = WorldTile {
        x: 0,
        z: 0,
        level: 0,
    };
    let dest = WorldTile {
        x: 5,
        z: 5,
        level: 0,
    };
    let comps = super::flood_sets_for(&world, &[player, dest]);
    assert_eq!(
        super::flood_report_sizes(&comps, dest),
        (9, 1),
        "the 3x3 corner and the isolated dest tile"
    );
    // Connected seeds (the dest inside the player's flood) share one size.
    let inside = WorldTile {
        x: 1,
        z: 1,
        level: 0,
    };
    let comps = super::flood_sets_for(&world, &[player, inside]);
    assert_eq!(super::flood_report_sizes(&comps, inside), (9, 9));
}

#[test]
fn sidecar_file_roundtrips_and_rejects_garbage() {
    let dir = TestDir::new("sidecar");
    let path = dir.join("flags.navflags");
    let flags = vec![
        CollisionFlag::W_N as u32 | CollisionFlag::WR_GRND as u32,
        CollisionFlag::W_E as u32,
        0,
        CollisionFlag::WALK_SCENERY as u32,
    ];
    let bytes = nav_bake::pack::encode_flags_sidecar(
        WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        },
        1,
        1,
        &flags,
    );
    std::fs::write(&path, &bytes).unwrap();
    let s = decode_sidecar_file(&path).expect("valid sidecar decodes");
    assert_eq!(
        s.origin,
        WorldTile {
            x: 3200,
            z: 3200,
            level: 0
        }
    );
    assert_eq!((s.width, s.height), (1, 1));
    assert_eq!(s.flags.as_slice(), &flags[..]);
    // Garbage and missing files fall back to the walk word, never panic.
    std::fs::write(&path, b"not a sidecar").unwrap();
    assert!(decode_sidecar_file(&path).is_none());
    std::fs::remove_file(&path).ok();
    assert!(decode_sidecar_file(&path).is_none());
}

#[test]
fn sidecar_flags_only_apply_to_the_matching_grid() {
    let s = FlagSidecar {
        origin: WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        },
        width: 64,
        height: 64,
        flags: Arc::new(vec![0u32; 4 * 64 * 64]),
    };
    assert!(
        sidecar_for_grid(
            &s,
            WorldTile {
                x: 3200,
                z: 3200,
                level: 0
            },
            64,
            64
        )
        .is_some(),
        "a matching grid header applies the sidecar"
    );
    assert!(
        sidecar_for_grid(
            &s,
            WorldTile {
                x: 0,
                z: 0,
                level: 0
            },
            64,
            64
        )
        .is_none(),
        "a foreign origin must not paint from a stale sidecar"
    );
    assert!(sidecar_for_grid(
        &s,
        WorldTile {
            x: 3200,
            z: 3200,
            level: 0
        },
        64,
        65
    )
    .is_none());
}

#[test]
fn picker_pack_uses_injected_arc_not_a_second_decode() {
    let _guard = super::lock_nav_statics();
    let world = Arc::new(bake_world(1, 1, &[]));
    set_pack(Some(Arc::clone(&world)));
    let p = pack().expect("injected");
    assert!(
        Arc::ptr_eq(&p, &world),
        "pack() must hand back the injected Arc, not a re-decode"
    );
    // Leave the global detached so parallel tests cannot observe it.
    set_pack(None);
    assert!(pack().is_none(), "set_pack(None) must detach the world");
}

#[test]
fn flags_sidecar_preserves_geometry_and_drops_on_toggle_off() {
    let _guard = super::lock_nav_statics();
    let dir = TestDir::new("flags-geometry");
    let path = dir.join("flags.navflags");
    let origin = WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    let flags = vec![CollisionFlag::W_N as u32, 0, 0, 0];
    let bytes = nav_bake::pack::encode_flags_sidecar(origin, 1, 1, &flags);
    std::fs::write(&path, &bytes).unwrap();

    set_navflags_binding(path);
    ensure_flags_sidecar();
    assert_eq!(flags_sidecar_state(), FlagsSidecarState::Applied);
    let first = flags_sidecar_for(origin, 1, 1).unwrap();
    assert_eq!(first.as_slice(), flags.as_slice());
    ensure_flags_sidecar();
    let second = flags_sidecar_for(origin, 1, 1).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert!(flags_sidecar_for(origin, 2, 1).is_none());
    drop_flags_sidecar();
    assert_eq!(flags_sidecar_state(), FlagsSidecarState::Unloaded);
    assert!(flags_sidecar_for(origin, 1, 1).is_none());
}

#[test]
fn missing_and_malformed_flags_sidecars_remain_unavailable() {
    let _guard = super::lock_nav_statics();
    let dir = TestDir::new("flags-unavailable");
    let path = dir.join("flags.navflags");
    set_navflags_binding(path.clone());
    ensure_flags_sidecar();
    assert_eq!(flags_sidecar_state(), FlagsSidecarState::Missing);

    std::fs::write(&path, b"not-a-flags-sidecar").unwrap();
    set_navflags_binding(path);
    ensure_flags_sidecar();
    assert_eq!(
        flags_sidecar_state(),
        FlagsSidecarState::Refused("flags sidecar is unreadable")
    );
}

#[test]
fn unbound_reach_is_unavailable_and_does_not_bake() {
    let _guard = super::lock_nav_statics();
    set_reach_binding(
        None,
        WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        0,
        0,
        false,
    );
    let world = bake_world(3, 3, &[]);
    nav_planner::paint::reset_bake_reach_calls();
    assert!(map_reach_bitset(&world).is_none());
    set_pack(None);
    assert!(map_reach_bitset(&world).is_none());
    assert_eq!(nav_planner::paint::bake_reach_calls(), 0);
}

#[test]
fn map_owned_collision_does_not_load_flags_sidecar() {
    // Lock order everywhere: imgui context guard, then nav statics (imgui
    // tests reach the nav lock through note_closed / Session drop).
    let _imgui = crate::test_support::imgui_context_guard();
    let _guard = super::lock_nav_statics();
    drop_flags_sidecar();
    let mut ctx = crate::test_support::imgui_context();
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0).renderer_has_textures(),
    );
    let ui = ctx.frame();
    let mut s = Session::new();
    s.walkto_open = true;
    let mut open = true;
    let mut map = WalkMapRenderer::new();
    map.show_collision = true;
    map.show_nsew = true;
    map.show_flood = true;
    picker_map_window(ui, &mut s, &open_world(3, 3), &mut open, None, &mut map);
    ctx.render();
    assert_eq!(
        flags_sidecar_state(),
        FlagsSidecarState::Unloaded,
        "map diagnostic toggles must not decode the 260 MB flags sidecar"
    );
}

#[test]
fn external_reach_floods_once_and_reuses_the_arc() {
    let _guard = super::lock_nav_statics();
    set_reach_binding(
        None,
        WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        0,
        0,
        false,
    );
    let world = bake_world(3, 3, &[]);
    nav_planner::paint::reset_bake_reach_calls();
    let first = reach_bitset(&world).expect("external bake");
    let second = reach_bitset(&world).expect("cached");
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(nav_planner::paint::bake_reach_calls(), 1);
    set_pack(None);
    let _ = reach_bitset(&world);
    assert_eq!(
        nav_planner::paint::bake_reach_calls(),
        2,
        "set_pack drops the computed cache"
    );
}

fn default_game_pane_size() -> [f32; 2] {
    [BASE_WINDOW_W - PANEL_WIDTH, BASE_WINDOW_H]
}

fn assert_walkto_layout_fits(label: &str, layout: super::PickerLayout) {
    assert!(
        layout.header_max_x <= layout.content_max[0] + 0.5,
        "{label}: header widgets overflow WalkTo inner width (max_x={} content_max={})",
        layout.header_max_x,
        layout.content_max[0]
    );
    assert!(
        layout.search_max_x <= layout.content_max[0] + 0.5,
        "{label}: search box overflow WalkTo inner width (max_x={} content_max={})",
        layout.search_max_x,
        layout.content_max[0]
    );
    let slack = layout.content_max[1] - layout.footer_max[1];
    assert!(
        (-1.0..2.5).contains(&slack),
        "{label}: footer must sit on the last content row (slack={slack}, reserve={})",
        layout.footer_reserve
    );
    let drawn = layout.footer_max[1] - layout.canvas_item_max[1];
    assert!(
        (drawn - layout.footer_reserve).abs() < 2.5,
        "{label}: footer reserve {res} must match drawn footer {drawn}",
        res = layout.footer_reserve,
        drawn = drawn
    );
}

fn measure_nested_walkto(game_size: [f32; 2], display: [f32; 2]) -> super::PickerLayout {
    super::note_closed();
    let mut ctx = crate::test_support::imgui_context();
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new(display, 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        let mut s = Session::new();
        s.walkto_open = true;
        let mut map = WalkMapRenderer::new();
        picker_nested_in_game(ui, &mut s, &open_world(3, 3), &mut map, game_size);
    }
    ctx.render();
    last_picker_layout()
}

#[test]
fn walkto_header_and_footer_fit_default_and_narrow_game_pane() {
    let _guard = crate::test_support::imgui_context_guard();
    let default = measure_nested_walkto(default_game_pane_size(), [BASE_WINDOW_W, BASE_WINDOW_H]);
    assert_walkto_layout_fits("default 1120x580 game pane", default);
    let narrow = measure_nested_walkto([520.0, 480.0], [BASE_WINDOW_W, BASE_WINDOW_H]);
    assert_walkto_layout_fits("narrow 520x480 game pane", narrow);
}

#[test]
fn flags_load_once_on_ensure_and_drop_releases() {
    let _guard = super::lock_nav_statics();
    let dir = TestDir::new("flags-load-once");
    let path = dir.join("flags.navflags");
    let origin = WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    let flags = vec![CollisionFlag::W_N as u32, 0, 0, 0];
    let bytes = nav_bake::pack::encode_flags_sidecar(origin, 1, 1, &flags);
    std::fs::write(&path, &bytes).unwrap();

    drop_flags_sidecar();
    reset_flags_load_count();
    set_navflags_binding(path);
    assert_eq!(flags_load_count(), 0);
    assert_eq!(flags_sidecar_state(), FlagsSidecarState::Unloaded);

    // First demand loads exactly once.
    ensure_flags_sidecar();
    assert_eq!(flags_load_count(), 1);
    assert_eq!(flags_sidecar_state(), FlagsSidecarState::Applied);
    assert_eq!(
        flags_sidecar_for(origin, 1, 1)
            .as_ref()
            .map(|v| v.as_slice()),
        Some(flags.as_slice())
    );

    // Re-ensure does not touch disk again.
    ensure_flags_sidecar();
    assert_eq!(flags_load_count(), 1);

    // Last drawer / toggle-off releases ownership.
    drop_flags_sidecar();
    assert_eq!(flags_sidecar_state(), FlagsSidecarState::Unloaded);
    assert!(flags_sidecar_for(origin, 1, 1).is_none());
}

#[test]
fn flood_cache_clears_on_empty_demand_and_rejects_foreign_same_geometry() {
    // One lock for every process-static nav debug binding (flags/reach/flood/pack).
    let _guard = super::lock_nav_statics();
    let world_a = Arc::new(bake_world(3, 3, &[]));
    let seed = WorldTile {
        x: 0,
        z: 0,
        level: 0,
    };
    let first = super::flood_sets_for(&world_a, &[seed]);
    assert_eq!(first.len(), 1);
    assert!(flood_cache_occupied(), "first flood populates the cache");

    // Same world + seeds reuses the Arc set.
    let again = super::flood_sets_for(&world_a, &[seed]);
    assert!(Arc::ptr_eq(&first[0], &again[0]));

    // A different world with identical geometry must not reuse stale results.
    let world_b = Arc::new(bake_world(3, 3, &[]));
    assert!(!Arc::ptr_eq(&world_a, &world_b));
    let other = super::flood_sets_for(&world_b, &[seed]);
    assert!(
        !Arc::ptr_eq(&first[0], &other[0]),
        "same-geometry foreign world must not share flood Arc"
    );

    // Last demand off releases ownership.
    let empty = super::flood_sets_for(&world_b, &[]);
    assert!(empty.is_empty());
    assert!(
        !flood_cache_occupied(),
        "empty demand must drop the process-static flood cache"
    );
}

#[test]
fn session_pack_detach_clears_flood_and_reach_binding() {
    let _guard = super::lock_nav_statics();
    let world = Arc::new(bake_world(3, 3, &[]));
    let origin = world.collision.origin;
    let width = world.collision.width;
    let height = world.collision.height;
    set_reach_binding(None, origin, width, height, true);
    assert!(reach_binding_occupied());

    let seed = WorldTile {
        x: 0,
        z: 0,
        level: 0,
    };
    let _ = super::flood_sets_for(&world, &[seed]);
    assert!(flood_cache_occupied());

    set_pack(Some(Arc::new(bake_world(1, 1, &[]))));
    assert!(!flood_cache_occupied(), "set_pack always drops flood state");
    assert!(
        reach_binding_occupied(),
        "attaching a pack must not clear the bundled reach binding"
    );

    // Re-seed flood and detach: session teardown path.
    let _ = super::flood_sets_for(&world, &[seed]);
    assert!(flood_cache_occupied());
    set_pack(None);
    assert!(!flood_cache_occupied());
    assert!(
        !reach_binding_occupied(),
        "set_pack(None) must detach the bundled reach binding"
    );
}

fn wt(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn test_route() -> nav_planner::router::Route {
    use nav_planner::router::{Leg, Route};
    use nav_planner::transport::{TransportEdge, TransportKind};
    Route {
        legs: vec![
            Leg::Walk {
                tiles: vec![wt(0, 0), wt(1, 0), wt(2, 0)],
            },
            Leg::Transport {
                edge: Box::new(TransportEdge {
                    takeoff: None,
                    kind: TransportKind::Door,
                    player_delta: None,
                    at: wt(3, 0),
                    to: wt(4, 0),
                    loc_id: 1530,
                    option: 1,
                    ticks: 1,
                    dir: None,
                    open_loc_id: None,
                    skill_req: vec![],
                    item_req: vec![],
                    consumed_req: vec![],
                    item_returns: vec![],
                    quest_req: vec![],
                    varp_req: vec![],
                    worn_req: vec![],
                    worn_all_req: vec![],
                    forbidden_held: vec![],
                    forbidden_worn: vec![],
                    members_req: false,
                    wildy_cap: None,
                    quest_gates: None,
                }),
            },
            Leg::Walk {
                tiles: vec![wt(4, 0), wt(5, 0)],
            },
        ],
        dest: wt(5, 0),
        ticks: 1.0,
    }
}

#[test]
fn compact_route_view_uses_the_same_clipped_leg_cache() {
    let _guard = super::lock_nav_statics();
    reset_route_cache();
    let route = test_route();
    let world = open_world_at((0, 0), 6, 1);
    let view = nav_planner::producer::route_view(&world, &route).expect("route view");
    let tiles = cached_remaining_path_view(view, WalkRouteSource::Script, 2, Some(wt(2, 0)));
    assert_eq!(
        tiles.iter().map(|(tile, _)| *tile).collect::<Vec<_>>(),
        vec![wt(3, 0), wt(4, 0), wt(5, 0)],
        "RouteView legs preserve completed-leg clipping"
    );
    assert_eq!(route_flatten_count(), 1);
}

#[test]
fn route_cache_skips_completed_legs_and_stays_allocation_free_on_hit() {
    // Draws and Session drops rewrite the shared route cache under this lock.
    let _guard = super::lock_nav_statics();
    reset_route_cache();
    let route = test_route();
    let tiles = cached_remaining_path(&route, WalkRouteSource::Manual, 1, Some(wt(2, 0)));
    assert_eq!(
        tiles.iter().map(|(t, _)| *t).collect::<Vec<_>>(),
        vec![wt(3, 0), wt(4, 0), wt(5, 0)],
        "here at a completed walk end must skip that leg"
    );
    assert_eq!(route_flatten_count(), 1);
    let again = cached_remaining_path(&route, WalkRouteSource::Manual, 1, Some(wt(2, 0)));
    assert_eq!(again, tiles);
    assert_eq!(route_flatten_count(), 1, "cache hit must not flatten again");
    let off_route = cached_remaining_path(&route, WalkRouteSource::Manual, 1, Some(wt(80, 80)));
    assert_eq!(
        off_route, tiles,
        "off-route here must not re-show walked legs"
    );
    assert_eq!(route_flatten_count(), 1);
}

/// One full WalkTo window frame; returns every vertex colour it drew.
fn picker_frame_colours(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut Session,
    world: &NavWorld,
) -> Vec<u32> {
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        let mut open = true;
        let mut map = WalkMapRenderer::new();
        picker_map_window(ui, session, world, &mut open, None, &mut map);
    }
    ctx.render()
        .draw_lists()
        .flat_map(|list| list.vtx_buffer().iter().map(|vertex| vertex.col))
        .collect()
}

#[test]
fn pending_selection_draws_no_dest_marker_until_a_walk_is_armed() {
    let _guard = crate::test_support::imgui_context_guard();
    super::note_closed();
    let mut ctx = crate::test_support::imgui_context();
    let world = open_world_at((3219, 3219), 3, 3);
    let mut s = Session::new();
    s.walkto_open = true;
    // The dest cross is the only geometry in the route colour while no
    // route is drawn (ImGui packs RGBA little-endian).
    let dest_colour = u32::from_le_bytes(overlay_colors(&s.effective_nav()).path);
    picker_frame_colours(&mut ctx, &mut s, &world);
    let hit = Tile {
        x: 3220,
        z: 3220,
        level: 0,
    };
    assert_eq!(s.map_model.select_tile(&world, hit), Some(hit));
    assert!(
        !picker_frame_colours(&mut ctx, &mut s, &world).contains(&dest_colour),
        "a pending selection must not draw the armed dest marker"
    );
    s.map_desk.set_walk_dest_for_test(Some(hit));
    assert!(
        picker_frame_colours(&mut ctx, &mut s, &world).contains(&dest_colour),
        "the armed walk destination draws its marker"
    );
}

#[test]
fn search_hit_caption_uses_display_name() {
    let mut caption = String::new();
    super::search_hit_caption_into(&mut caption, "Port/Sarim", 3023, 3217, 0);
    assert_eq!(caption, "Port Sarim  3023 3217 0");
    super::search_hit_caption_into(&mut caption, "Lumbridge", 3220, 3220, 0);
    assert_eq!(
        caption, "Lumbridge  3220 3220 0",
        "the reused buffer is cleared per row"
    );
}

fn rect_centre(rect: [f32; 4]) -> [f32; 2] {
    [(rect[0] + rect[2]) * 0.5, (rect[1] + rect[3]) * 0.5]
}

fn picker_click(ctx: &mut dear_imgui_rs::Context, s: &mut Session, w: &NavWorld, at: [f32; 2]) {
    picker_click_frame(ctx, s, w, at, false);
    picker_click_frame(ctx, s, w, at, true);
    picker_click_frame(ctx, s, w, at, false);
}

// Failure modes: the Towns control lists a fixed roster, or other rows or
// another order than the shared catalogue town list the TUI's `/` shows;
// a row click does not select the town through the shared map model (wrong
// tile, view not moved, a blocked label armed for Walk); the control is
// clickable before the catalogue loads, or gives no reason.
#[test]
fn towns_popup_lists_the_catalogue_towns_and_selects_through_the_map_model() {
    use frontend_core::test_support::walk_map::{town_catalogue, TOWN_BLOCKED};
    use frontend_core::walk_map::walk_towns_unavailable;

    let _guard = crate::test_support::imgui_context_guard();
    super::note_closed();
    let mut ctx = crate::test_support::imgui_context();
    let catalogue = town_catalogue();
    let world = Arc::clone(catalogue.world());
    let mut s = Session::new();
    s.walkto_open = true;

    picker_click_frame(&mut ctx, &mut s, &world, [0.0, 0.0], false);
    let unloaded = super::last_towns_frame();
    assert_eq!(unloaded.block, walk_towns_unavailable(None));
    assert!(
        unloaded.block.is_some(),
        "disabled with a reason before load"
    );

    s.map_catalogue = Some(Arc::clone(&catalogue));
    picker_click_frame(&mut ctx, &mut s, &world, [0.0, 0.0], false);
    let ready = super::last_towns_frame();
    assert_eq!(ready.block, None);
    assert!(ready.rows.is_empty(), "the list opens on click");
    picker_click(&mut ctx, &mut s, &world, rect_centre(ready.button));
    picker_click_frame(&mut ctx, &mut s, &world, [0.0, 0.0], false);
    let open = super::last_towns_frame();
    let mut expected = Vec::new();
    let mut caption = String::new();
    for town in catalogue.towns() {
        let anchor = town.anchor();
        super::search_hit_caption_into(&mut caption, town.name(), anchor.x, anchor.z, 0);
        expected.push(caption.clone());
    }
    let shown: Vec<String> = open.rows.iter().map(|(text, _)| text.clone()).collect();
    assert_eq!(
        shown, expected,
        "the panel rows are the shared town list, in its order"
    );
    assert_eq!(shown[3], "Lumbridge  3222 3218 0");

    picker_click(&mut ctx, &mut s, &world, rect_centre(open.rows[3].1));
    let lumbridge = catalogue.towns().nth(3).unwrap();
    let pending = s.map_model.pending().expect("the town is selected");
    assert_eq!(pending.poi_index(), Some(lumbridge.index()));
    assert_eq!(pending.requested(), lumbridge.anchor());
    assert_eq!(pending.walk_target(), Some(lumbridge.anchor()));
    let centre = s.map_model.center();
    assert_eq!(
        (centre[0].floor() as i32, centre[1].floor() as i32),
        (3222, 3218),
        "the view moves to the town"
    );
    picker_click_frame(&mut ctx, &mut s, &world, [0.0, 0.0], false);
    assert!(
        super::last_towns_frame().rows.is_empty(),
        "picking a town closes the list"
    );

    let ready = super::last_towns_frame();
    picker_click(&mut ctx, &mut s, &world, rect_centre(ready.button));
    picker_click_frame(&mut ctx, &mut s, &world, [0.0, 0.0], false);
    let open = super::last_towns_frame();
    assert_eq!(open.rows[1].0, "Jail  3205 3205 0");
    picker_click(&mut ctx, &mut s, &world, rect_centre(open.rows[1].1));
    let pending = s.map_model.pending().expect("the blocked town is selected");
    assert_eq!(pending.requested(), TOWN_BLOCKED);
    assert_eq!(
        pending.walk_target(),
        None,
        "a blocked label is a view jump"
    );
}
