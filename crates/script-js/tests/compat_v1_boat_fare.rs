//! Regressions for Karamja boat-fare recovery (#27 and #28) through a real
//! compat isolate on revision 289 content:
//! - #28 (`boat-fare-brimhaven-start`): starting near the Brimhaven cart short
//!   of the 30-coin fare transitions cleanly into Luthas fare recovery once
//!   missing-carry reports the 30-coin fare.
//! - #27 (`boat-fare-post-payout-unreachable`): approaching Luthas while he
//!   wanders across his house walls re-selects a live operable stand without
//!   clicking Talk-to across a wall or burning the retry budget, and payout
//!   waits through `luthas.rs2`'s `if_close` + `p_delay(3)` to answer
//!   `"Thank you, I'll be on my way"` before starting the dock re-walk.

use std::sync::Arc;

use api::game_data::SelectedGameData;
use api::query::{pack_reach_query, ReachQueryView, SceneQuery};
use api::snapshot::{CollisionFlags, SceneView, WorldTile};
use api::ClientRevision;
use client_adapter::dash3d::{CollisionMap, LocAngle, LocShape};
use nav_planner::grid::StepGrid;
use nav_planner::router::{find_missing_item_reqs, FindOptions, MissingReq};
use nav_planner::tile::Tile as NavTile;
use nav_planner::transport::{
    TransportEdge, TransportGraphBuilder, TransportKind, WildernessRules,
};
use nav_planner::world::NavWorld;
use nav_planner::zones::{
    Zone, ZoneClass, ZoneExempt, ZoneGrid, ZoneKind, ZoneKindFlags, ZoneTable, ZoneTableParts,
};
use nav_planner::WorldState;
use script::interact::InteractReq;
use script::native::snapshot_source::{
    CarryInput, ChatOptionInput, ItemRowInput, NativeFactsInput, ReachViewInput, SceneEntityInput,
    SnapshotInput, TileInput,
};
use script_js::{LoadIsolate, LoadShape};
use serde_json::Value;

pub mod common;
use common::ingame_snapshot;

const COINS_ID: i32 = 995;
const fn tile(x: i32, z: i32) -> TileInput {
    TileInput { x, z, level: 0 }
}
const fn wtile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}
const BRIMHAVEN_CART: TileInput = tile(2776, 3214);
const LUTHAS_ANCHOR: TileInput = tile(2939, 3154);
const PORT_SARIM_DOCK: TileInput = tile(3029, 3217);

fn data() -> Arc<SelectedGameData> {
    api::game_data::for_revision(ClientRevision::R289).expect("revision 289 game data")
}

fn spawn_walk_to_port_sarim() -> LoadIsolate {
    let source = r#"
import { Traversal } from '../../api/walking/Traversal.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__logs = [];
        globalThis.__done = null;
        globalThis.__done = await Traversal.walkTo(
            { x: 3029, z: 3217, level: 0 },
            { log: (line) => globalThis.__logs.push(line) },
        );
    }
}
"#
    .to_string();
    LoadIsolate::spawn_with_game_data(source, LoadShape::CompatClass, vec![], data())
        .expect("spawn compat boat-fare isolate")
}

fn coins_row(count: i32) -> ItemRowInput<'static> {
    ItemRowInput {
        name: Some("Coins"),
        count,
        id: COINS_ID,
        ops: &[],
        noted: false,
        cert: 0,
        component_id: 3214,
        slot: 0,
    }
}

fn luthas_npc(tile: TileInput, actions: &[String]) -> SceneEntityInput<'_> {
    SceneEntityInput {
        index: 17,
        id: 379,
        name: Some("Luthas"),
        x: tile.x,
        z: tile.z,
        level: tile.level,
        distance: 1,
        health: 0,
        max_health: 0,
        in_combat: false,
        animating: false,
        animation: -1,
        actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: tile.x,
        nz: tile.z,
        shape: 0,
        angle: 0,
    }
}

/// Luthas's plantation house (`m45_49.jm2:5842-5968`): outer `bamboo_wall`
/// with open south archway at `(2938, 3151)`, plus inner `tentwall0ld`
/// partition `(2935, 3153)`, `(2937, 3153)`, and `(2938, 3154..=3156)` with
/// open doorway at `(2936, 3153)`.
fn luthas_house_scene() -> SceneView {
    let mut map = CollisionMap::new();
    map.start_x = 2900;
    map.start_z = 3100;
    for x in 2934..=2942 {
        if x != 2938 {
            map.add_wall(x, 3151, LocShape::WALL_STRAIGHT, LocAngle::SOUTH, true);
        }
        map.add_wall(x, 3157, LocShape::WALL_STRAIGHT, LocAngle::NORTH, true);
    }
    for z in 3151..=3157 {
        map.add_wall(2934, z, LocShape::WALL_STRAIGHT, LocAngle::WEST, true);
        map.add_wall(2942, z, LocShape::WALL_STRAIGHT, LocAngle::EAST, true);
    }
    map.add_wall(2935, 3153, LocShape::WALL_STRAIGHT, LocAngle::NORTH, true);
    map.add_wall(2937, 3153, LocShape::WALL_STRAIGHT, LocAngle::NORTH, true);
    for z in 3154..=3156 {
        map.add_wall(2938, z, LocShape::WALL_STRAIGHT, LocAngle::WEST, true);
    }
    SceneView {
        available: true,
        base_x: map.start_x,
        base_z: map.start_z,
        level: 0,
        width: map.size_x,
        height: map.size_z,
        collision_flags: CollisionFlags::Owned(map.flat_flags().to_vec()),
    }
}

fn reach_at(scene: &SceneView, here: TileInput) -> ReachQueryView {
    let world_here = WorldTile {
        x: here.x,
        z: here.z,
        level: here.level,
    };
    let flood = SceneQuery::new(scene, Some(world_here)).flood_reach();
    pack_reach_query(scene, flood.as_ref())
}

fn borrow_reach(view: &ReachQueryView, stamp: u64) -> ReachViewInput<'_> {
    ReachViewInput {
        available: view.available,
        base_x: view.base_x,
        base_z: view.base_z,
        level: view.level,
        width: view.width,
        height: view.height,
        walkable: &view.walkable,
        reachable: &view.reachable,
        reachable_adj: &view.reachable_adj,
        exact_rank: &view.exact_rank,
        adjacent_rank: &view.adjacent_rank,
        step: &view.step,
        canlight: &view.canlight,
        stamp,
    }
}

fn open_scene_at(center: TileInput) -> SceneView {
    let mut map = CollisionMap::new();
    map.start_x = center.x - 52;
    map.start_z = center.z - 52;
    SceneView {
        available: true,
        base_x: map.start_x,
        base_z: map.start_z,
        level: center.level,
        width: map.size_x,
        height: map.size_z,
        collision_flags: CollisionFlags::Owned(map.flat_flags().to_vec()),
    }
}

#[derive(Clone, Copy)]
struct WalkSettlement<'a> {
    seq: u64,
    request_id: u64,
    dest: TileInput,
    radius: i32,
    failed: bool,
    no_path: bool,
    missing: &'a [CarryInput<'a>],
}

fn native_for_walk(settlement: Option<WalkSettlement<'_>>) -> NativeFactsInput<'_> {
    let Some(s) = settlement else {
        return NativeFactsInput {
            inv_ready: true,
            stats_ready: true,
            ..NativeFactsInput::default()
        };
    };
    NativeFactsInput {
        inv_ready: true,
        stats_ready: true,
        walk_outcome_seq: s.seq,
        walk_outcome_generation: s.seq,
        walk_outcome_request_id: s.request_id,
        walk_outcome_failed: s.failed,
        walk_outcome_no_path: s.no_path,
        walk_outcome_x: s.dest.x,
        walk_outcome_z: s.dest.z,
        walk_outcome_level: s.dest.level,
        walk_outcome_radius: s.radius,
        walk_missing_carry: s.missing,
        ..NativeFactsInput::default()
    }
}

struct Frame<'a> {
    tick: u64,
    here: TileInput,
    coins: i32,
    luthas: Option<TileInput>,
    modal: i32,
    cont: bool,
    options: &'a [ChatOptionInput<'a>],
    settlement: Option<WalkSettlement<'a>>,
}

impl<'a> Frame<'a> {
    const fn idle(tick: u64, here: TileInput, coins: i32, luthas: Option<TileInput>) -> Self {
        Self {
            tick,
            here,
            coins,
            luthas,
            modal: -1,
            cont: false,
            options: &[],
            settlement: None,
        }
    }

    const fn cont_page(
        tick: u64,
        here: TileInput,
        coins: i32,
        luthas: Option<TileInput>,
        modal: i32,
    ) -> Self {
        Self {
            modal,
            cont: true,
            ..Self::idle(tick, here, coins, luthas)
        }
    }

    const fn settled(
        tick: u64,
        here: TileInput,
        coins: i32,
        luthas: Option<TileInput>,
        settlement: WalkSettlement<'a>,
    ) -> Self {
        Self {
            settlement: Some(settlement),
            ..Self::idle(tick, here, coins, luthas)
        }
    }
}

fn tick_frame(iso: &LoadIsolate, scene: &SceneView, frame: Frame<'_>) -> Vec<InteractReq> {
    let talk_ops = [String::from("Talk-to")];
    let inv = [coins_row(frame.coins)];
    let npcs: Vec<_> = frame
        .luthas
        .into_iter()
        .map(|tile| luthas_npc(tile, &talk_ops))
        .collect();
    let reach = reach_at(scene, frame.here);
    let snap = SnapshotInput {
        tick: frame.tick,
        here: Some(frame.here),
        inv: &inv,
        npcs: &npcs,
        chat_open: frame.modal != -1,
        chat_continue: frame.cont,
        chat_modal_id: frame.modal,
        chat_options: frame.options,
        reach: borrow_reach(&reach, frame.tick),
        ..ingame_snapshot()
    };
    let native = native_for_walk(frame.settlement);
    iso.post_snapshot(script_js::wire::encode_snapshot_with_native(&snap, native));
    iso.on_game_tick(frame.tick);
    iso.probe("0").expect("synchronize isolate tick");
    iso.drain_interacts()
}

fn expect_walk_op(iso: &LoadIsolate, ops: &[InteractReq]) -> (TileInput, i32, u64) {
    ops.iter()
        .find_map(|op| match *op {
            InteractReq::WalkNear {
                x,
                z,
                level,
                radius,
                request_id,
                ..
            } => Some((TileInput { x, z, level }, radius, request_id)),
            InteractReq::Walk {
                x,
                z,
                level,
                request_id,
                ..
            } => Some((TileInput { x, z, level }, 0, request_id)),
            _ => None,
        })
        .unwrap_or_else(|| {
            let done = iso.probe("globalThis.__done");
            let js_logs = iso.probe("globalThis.__logs");
            let host_logs = iso.drain_logs();
            panic!(
                "expected a walk request in ops: {ops:?}; done={done:?}; js_logs={js_logs:?}; host_logs={host_logs:?}"
            )
        })
}

/// Start `Traversal.walkTo(Port Sarim)` at `here` with 5 coins and settle the
/// first walk as `NoPath` naming the 30-coin boat fare (`ticks 1..=2`).
fn begin_recovery_at(
    iso: &LoadIsolate,
    scene: &SceneView,
    here: TileInput,
    luthas: Option<TileInput>,
) -> Vec<InteractReq> {
    let ops_1 = tick_frame(iso, scene, Frame::idle(1, here, 5, luthas));
    let (first_dest, first_radius, first_req) = expect_walk_op(iso, &ops_1);
    assert_eq!(first_dest, PORT_SARIM_DOCK);
    let fare_short = [CarryInput {
        id: COINS_ID,
        count: 30,
        name: Some("Coins"),
    }];
    tick_frame(
        iso,
        scene,
        Frame::settled(
            2,
            here,
            5,
            luthas,
            WalkSettlement {
                seq: 1,
                request_id: first_req,
                dest: first_dest,
                radius: first_radius,
                failed: true,
                no_path: true,
                missing: &fare_short,
            },
        ),
    )
}

fn arrive_stand_step(
    iso: &LoadIsolate,
    scene: &SceneView,
    tick: u64,
    stand: TileInput,
    walk_id: u64,
    luthas: Option<TileInput>,
) -> Vec<InteractReq> {
    tick_frame(
        iso,
        scene,
        Frame::settled(
            tick,
            stand,
            5,
            luthas,
            WalkSettlement {
                seq: tick - 1,
                request_id: walk_id,
                dest: stand,
                radius: 0,
                failed: false,
                no_path: false,
                missing: &[],
            },
        ),
    )
}

fn planner_edge(kind: TransportKind, at: WorldTile, to: WorldTile, ticks: i32) -> TransportEdge {
    TransportEdge {
        kind,
        at,
        to,
        takeoff: Some(at),
        player_delta: None,
        loc_id: 0,
        option: 1,
        ticks,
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
        extra: None,
    }
}

fn planner_scorpion_zones() -> ZoneTable {
    ZoneTable::from_parts(
        ZoneTableParts {
            zones: vec![Zone::npc(wtile(2, 2), 1, ZoneClass::LevelRule, 28, 0)],
            kinds: vec![ZoneKind::new(
                "npc-scorpion",
                "Scorpion",
                107,
                14,
                ZoneKindFlags::default(),
            )],
            groups: vec![],
            carves: vec![],
            shapes: vec![],
        },
        ZoneGrid {
            origin: wtile(0, 0),
            cols: 16,
            rows: 16,
        },
        &WildernessRules::default(),
    )
    .expect("scorpion zone")
}

/// Synthetic planner world mirroring Karamja's Brimhaven -> Scorpion danger
/// zone -> Musa 30-coin boat vs Brimhaven 30-coin boat -> Wilderness Knife web.
fn planner_brimhaven_missing_carry() -> Vec<CarryInput<'static>> {
    let mut walk = vec![0u8; 12 * 8];
    for x in 0..=4 {
        walk[2 * 12 + x] = 1;
    }
    walk[3 * 12] = 1;
    walk[6 * 12 + 6] = 1;
    walk[2 * 12 + 10] = 1;
    let grid = StepGrid::from_parts(
        NavTile {
            x: 0,
            z: 0,
            level: 0,
        },
        12,
        8,
        walk,
        vec![],
    );
    let mut world = NavWorld::from_grid(&grid);
    let (port, wildy) = (wtile(10, 2), wtile(6, 6));
    let mut musa_boat = planner_edge(TransportKind::Boat, wtile(4, 2), port, 10);
    musa_boat.consumed_req = vec![(COINS_ID, 30)];
    let mut brim_boat = planner_edge(TransportKind::Boat, wtile(0, 3), wildy, 50);
    brim_boat.consumed_req = vec![(COINS_ID, 30)];
    let mut wildy_web = planner_edge(TransportKind::AgilityShortcut, wildy, port, 100);
    wildy_web.item_req = vec![(946, 1)];
    world.graph = TransportGraphBuilder {
        edges: vec![musa_boat, brim_boat, wildy_web],
        approaches: vec![None, None, None],
        zones: Some(planner_scorpion_zones()),
        ..Default::default()
    }
    .build_indexed(&world.collision);
    let mut state = WorldState::empty();
    state.combat_level = Some(13);
    state.inventory_ready = true;
    state.equipment_ready = true;
    state.inv.insert(COINS_ID, 5);
    let opts = FindOptions {
        allow_wilderness: true,
        zones: ZoneExempt::all(),
        ..FindOptions::default()
    };
    find_missing_item_reqs(
        &world.collision,
        &world.graph,
        wtile(0, 2),
        port,
        opts,
        &state,
    )
    .unwrap_or_default()
    .into_iter()
    .filter_map(|req| match req {
        MissingReq::Carry { id, count } => Some(CarryInput {
            id,
            count,
            name: None,
        }),
        _ => None,
    })
    .collect()
}

#[test]
fn brimhaven_cart_without_fare_transitions_into_luthas_recovery() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn_walk_to_port_sarim();
    let brim_scene = open_scene_at(BRIMHAVEN_CART);
    let ops_1 = tick_frame(&iso, &brim_scene, Frame::idle(1, BRIMHAVEN_CART, 5, None));
    let (first_dest, first_radius, first_req) = expect_walk_op(&iso, &ops_1);
    let missing = planner_brimhaven_missing_carry();
    let ops = tick_frame(
        &iso,
        &brim_scene,
        Frame::settled(
            2,
            BRIMHAVEN_CART,
            5,
            None,
            WalkSettlement {
                seq: 1,
                request_id: first_req,
                dest: first_dest,
                radius: first_radius,
                failed: true,
                no_path: true,
                missing: &missing,
            },
        ),
    );
    let (stage_dest, stage_radius, _) = expect_walk_op(&iso, &ops);
    assert_eq!(
        (stage_dest, stage_radius),
        (LUTHAS_ANCHOR, 2),
        "Brimhaven cart fare shortfall must stage directly to Luthas"
    );
    let logs: Vec<String> =
        serde_json::from_value(iso.probe("globalThis.__logs").expect("logs")).expect("decode logs");
    assert!(
        logs.iter()
            .any(|line| line.contains("no boat fare: earning 30 coins at Luthas's plantation")),
        "expected recovery start log, got {logs:?}"
    );
    let done: Value = iso.probe("globalThis.__done").expect("done");
    assert_eq!(
        done,
        Value::Null,
        "walkTo must stay running during recovery"
    );
    iso.join();
}

#[test]
fn luthas_wandering_across_house_walls_retargets_stand_without_clicking_across_wall() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn_walk_to_port_sarim();
    let house = luthas_house_scene();
    let (outside, east_room, west_room) = (tile(2938, 3149), LUTHAS_ANCHOR, tile(2936, 3155));

    let start_ops = begin_recovery_at(&iso, &house, outside, Some(east_room));
    let (stand_1, _, walk_1) = expect_walk_op(&iso, &start_ops);

    let mut ops_wander = arrive_stand_step(&iso, &house, 3, stand_1, walk_1, Some(west_room));
    if ops_wander.is_empty() {
        ops_wander = tick_frame(&iso, &house, Frame::idle(4, stand_1, 5, Some(west_room)));
    }
    assert!(
        !ops_wander
            .iter()
            .any(|op| matches!(op, InteractReq::Npc { .. })),
        "must not click Talk-to across tentwall0ld from stale stand {stand_1:?}: {ops_wander:?}"
    );
    let (stand_2, _, walk_2) = expect_walk_op(&iso, &ops_wander);
    assert_ne!(
        stand_2, stand_1,
        "must retarget to Luthas's west-room stand"
    );

    let ops_back = arrive_stand_step(&iso, &house, 5, stand_2, walk_2, Some(east_room));
    assert!(
        !ops_back
            .iter()
            .any(|op| matches!(op, InteractReq::Npc { .. })),
        "must not click Talk-to across tentwall0ld from {stand_2:?}: {ops_back:?}"
    );
    let (stand_3, _, walk_3) = expect_walk_op(&iso, &ops_back);

    let mut talk_ops = arrive_stand_step(&iso, &house, 6, stand_3, walk_3, Some(east_room));
    if talk_ops.is_empty() {
        talk_ops = tick_frame(&iso, &house, Frame::idle(7, stand_3, 5, Some(east_room)));
    }
    assert!(
        talk_ops.iter().any(|op| matches!(
            op,
            InteractReq::Npc { name, action, .. } if name == "Luthas" && action == "Talk-to"
        )),
        "expected Talk-to once standing on an operable stand beside Luthas, got {talk_ops:?}"
    );
    iso.join();
}

fn drive_continue_pages(iso: &LoadIsolate, scene: &SceneView, stand: TileInput) {
    let ops_4 = tick_frame(
        iso,
        scene,
        Frame::cont_page(4, stand, 5, Some(LUTHAS_ANCHOR), 4887),
    );
    assert!(ops_4
        .iter()
        .any(|op| matches!(op, InteractReq::ContinueDialog { .. })));

    let mut page_2_ops = Vec::new();
    for tick in [5, 6] {
        page_2_ops = tick_frame(
            iso,
            scene,
            Frame::cont_page(tick, stand, 5, Some(LUTHAS_ANCHOR), 4893),
        );
    }
    assert!(page_2_ops
        .iter()
        .any(|op| matches!(op, InteractReq::ContinueDialog { .. })));
}

fn drive_multi4_and_thanks(iso: &LoadIsolate, scene: &SceneView, stand: TileInput) {
    let opt = |text, com_id| ChatOptionInput { text, com_id };
    let multi4 = [
        opt("Will you pay me for another crate full?", 2482),
        opt("Thank you, I'll be on my way", 2483),
        opt("Where does this crate go?", 2484),
        opt("That custom officer is annoying isn't she?", 2485),
    ];
    let answer_ops = tick_frame(
        iso,
        scene,
        Frame {
            tick: 10,
            here: stand,
            coins: 35,
            luthas: Some(LUTHAS_ANCHOR),
            modal: 2480,
            cont: false,
            options: &multi4,
            settlement: None,
        },
    );
    assert!(
        answer_ops
            .iter()
            .any(|op| matches!(op, InteractReq::Answer { option: 2 })),
        "expected Answer(2) for 'Thank you, I'll be on my way', got {answer_ops:?}"
    );
    let mut thanks_ops = Vec::new();
    for tick in [11, 12, 13] {
        thanks_ops = tick_frame(
            iso,
            scene,
            Frame::cont_page(tick, stand, 35, Some(LUTHAS_ANCHOR), 4887),
        );
    }
    assert!(thanks_ops
        .iter()
        .any(|op| matches!(op, InteractReq::ContinueDialog { .. })));
}

#[test]
fn post_payout_waits_through_p_delay_and_answers_on_my_way_before_rewalking() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn_walk_to_port_sarim();
    let house = luthas_house_scene();
    let stand = tile(2939, 3153);

    let _ = begin_recovery_at(&iso, &house, stand, Some(LUTHAS_ANCHOR));
    let talk_ops = tick_frame(&iso, &house, Frame::idle(3, stand, 5, Some(LUTHAS_ANCHOR)));
    assert!(
        talk_ops
            .iter()
            .any(|op| matches!(op, InteractReq::Npc { .. })),
        "already standing beside Luthas emits Talk-to on first recovery step: {talk_ops:?}"
    );
    drive_continue_pages(&iso, &house, stand);

    for tick in [7, 8, 9] {
        let ops = tick_frame(
            &iso,
            &house,
            Frame::idle(tick, stand, 35, Some(LUTHAS_ANCHOR)),
        );
        assert!(
            !ops.iter()
                .any(|op| matches!(op, InteractReq::WalkNear { .. } | InteractReq::Walk { .. })),
            "tick {tick}: must not depart for Port Sarim during luthas.rs2 p_delay(3): {ops:?}"
        );
    }
    drive_multi4_and_thanks(&iso, &house, stand);

    let mut rewalk = Vec::new();
    for tick in [14, 15] {
        rewalk.extend(tick_frame(
            &iso,
            &house,
            Frame::idle(tick, stand, 35, Some(LUTHAS_ANCHOR)),
        ));
    }
    let (rewalk_dest, _, _) = expect_walk_op(&iso, &rewalk);
    assert_eq!(rewalk_dest, PORT_SARIM_DOCK);
    iso.join();
}

#[test]
fn luthas_disappearing_during_approach_restages_instead_of_aborting_recovery() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn_walk_to_port_sarim();
    let house = luthas_house_scene();
    let outside = tile(2938, 3149);
    let start_ops = begin_recovery_at(&iso, &house, outside, Some(LUTHAS_ANCHOR));
    let (stand_1, _, walk_1) = expect_walk_op(&iso, &start_ops);

    let _ = arrive_stand_step(&iso, &house, 3, stand_1, walk_1, None);
    let done: Value = iso.probe("globalThis.__done").expect("done");
    assert_eq!(
        done,
        Value::Null,
        "Luthas wandering out of view during approach must retry instead of aborting walkTo"
    );
    let mut resumed_ops = Vec::new();
    for tick in [4, 5] {
        resumed_ops.extend(tick_frame(
            &iso,
            &house,
            Frame::idle(tick, stand_1, 5, Some(LUTHAS_ANCHOR)),
        ));
    }
    assert!(
        resumed_ops
            .iter()
            .any(|op| matches!(op, InteractReq::Npc { .. })),
        "when Luthas reappears in view, recovery must resume Talk-to: {resumed_ops:?}"
    );
    iso.join();
}
