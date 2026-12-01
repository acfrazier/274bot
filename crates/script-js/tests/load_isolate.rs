// Load isolate: `walkOpening` runs its dedicated native machine inside a real
// compat-class isolate and reports only the door crossing it measured.

use script_js::{LoadIsolate, LoadShape};

pub mod common;
use common::post_snapshot_input;

/// The empty fail-closed snapshot; tests override the fields they post.
fn base_snapshot<'a>() -> script::native::snapshot_source::SnapshotInput<'a> {
    script::native::snapshot_source::SnapshotInput {
        tick: 1,
        here: None,
        ingame: true,
        inv: &[],
        inv_size: 0,
        stats: &[],
        booths: &[],
        banks: &[],
        bank: &[],
        bank_side: &[],
        bank_open: false,
        bank_loaded: false,
        bank_generation: 0,
        count_dialog_open: false,
        withdraw_x_result_seq: 0,
        withdraw_x_result: false,
        bank_op_result_seq: 0,
        bank_op_result: false,
        hold: false,
        ours: false,
        npcs: &[],
        locs: &[],
        players: &[],
        ground: &[],
        equipment: &[],
        chat_open: false,
        chat_continue: false,
        chat_text: None,
        chat_options: &[],
        side_tab: -1,
        varps: &[],
        combat_styles: &[],
        run_energy: 0,
        run_enabled: false,
        retaliate_enabled: false,
        my_name: None,
        in_combat: false,
        animating: false,
        main_modal_id: -1,
        chat_modal_id: -1,
        make_products: &[],
        side_tab_ifaces: &[],
        spell_buttons: &[],
        chat_lines: &[],
        nearest_booth: None,
        bank_note_on: -1,
        bank_note_off: -1,
        scene_state: 0,
        weight: 0,
        combat_level: 0,
        camera_yaw: 0,
        camera_pitch: 0,
        teleports_enabled: false,
        self_slot: 0,
        trade_offer_open: false,
        trade_confirm_open: false,
        trade_partner: None,
        trade_mine: &[],
        trade_theirs: &[],
        trade_side: &[],
        trade_accept_id: -1,
        trade_decline_id: -1,
        shop_open: false,
        shop_stock: &[],
        reach: script::native::snapshot_source::ReachViewInput::UNAVAILABLE,
        attacked_by_player: false,
        self_target_kind: 0,
        self_target_index: -1,
        widgets: &[],
        user_move_intent_seq: 0,
        walk_outcome_cancel_reason: Default::default(),
    }
}

#[test]
fn isolate_walk_opening_reports_only_its_measured_door_crossing_once() {
    let src = r#"
import { walkOpening } from '../../event/webwalk/walkOpening.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__probe = 'go';
        globalThis.__crossings ??= [];
        try {
            await walkOpening({ x: 3222, z: 3295, level: 0 }, 0, [], m => __crossings.push(m), { doorStepTicks: 0 });
        } catch (e) {
            globalThis.__probe = String(e.message || e);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 3222,
        z: 3222,
        level: 0,
    });
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let msg = value.as_str().unwrap_or("");
    assert!(
        !msg.contains("walkTo") && !msg.contains("Traversal.walkTo"),
        "walkOpening must not call a missing JS walk helper: {value:?}"
    );
    assert_eq!(value, "go", "walkOpening parks on its native machine");
    let drained = iso.drain_interacts();
    let request_id = match &drained[..] {
        [script::interact::InteractReq::Walk {
            x: 3222,
            z: 3295,
            level: 0,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id,
            track_door_crossing: true,
            avoid: _,
            cross: _,
        }] => *request_id,
        other => panic!("walkOpening starts a native walk segment, got {other:?}"),
    };
    assert_ne!(request_id, 0);
    assert_eq!(iso.probe("__crossings.length").unwrap(), 0);
    let mut crossing = script::native::snapshot_source::DoorCrossingInput {
        request_id: request_id + 1,
        tile: script::native::snapshot_source::TileInput {
            x: 3223,
            z: 3224,
            level: 0,
        },
        name: "Door",
        open_sent: 10,
        opened: 12,
        stepped: 13,
        crossed: 15,
    };
    for tick in 16..=19 {
        if tick == 17 {
            crossing.request_id = request_id;
        }
        snap.tick = tick;
        let native = script::native::snapshot_source::NativeFactsInput {
            door_crossing: Some(crossing),
            ..Default::default()
        };
        iso.post_snapshot(script_js::wire::encode_snapshot_with_native(&snap, native));
        iso.on_game_tick(tick);
        let count = iso.probe("__crossings.length").unwrap();
        assert_eq!(count, usize::from(tick >= 17));
    }
    assert_eq!(
        iso.probe("__crossings[0]").unwrap(),
        "  crossed 'Door' at (3223,3224) (Open sent tick 10, open +2, stepped +3, crossed +5)"
    );
    iso.join();
}

#[test]
fn isolate_walk_opening_arrival_with_only_a_planned_door_does_not_log_a_crossing() {
    use script::native::snapshot_source::{
        InspectHopInput, NativeFactsInput, RouteInspectFactsInput, RouteInspectTerminalInput,
        TileInput,
    };
    let src = r#"
import { walkOpening } from '../../event/webwalk/walkOpening.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__logs = [];
        globalThis.__arrived = await walkOpening({x: 12, z: 10, level: 0}, 0,
            ['door'], m => __logs.push(m), { doorStepTicks: 0 });
    }
}
"#;
    let iso = LoadIsolate::spawn(src.into(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.here = Some(TileInput {
        x: 10,
        z: 10,
        level: 0,
    });
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__started").unwrap(), true);
    let requests = iso.drain_interacts();
    let [script::interact::InteractReq::Walk { request_id, .. }] = requests.as_slice() else {
        panic!("expected one walk, got {requests:?}");
    };
    let hops = [InspectHopInput {
        kind: "door",
        loc_id: 1530,
        loc_name: "Door",
        action: "Open",
        option: 1,
        from_x: 11,
        from_z: 10,
        from_level: 0,
        to_x: 12,
        to_z: 10,
        to_level: 0,
        ticks: 2,
    }];
    snap.here = Some(TileInput {
        x: 12,
        z: 10,
        level: 0,
    });
    let native = NativeFactsInput {
        route_inspect: RouteInspectFactsInput {
            latest: RouteInspectTerminalInput {
                seq: 1,
                generation: 1,
                request_id: *request_id,
                ok: true,
                terminal: snap.here,
                hops: &hops,
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    for tick in 2..=4 {
        snap.tick = tick;
        iso.post_snapshot(script_js::wire::encode_snapshot_with_native(&snap, native));
        iso.on_game_tick(tick);
        if iso.probe("globalThis.__arrived === true").unwrap() == true {
            break;
        }
    }
    assert_eq!(iso.probe("globalThis.__arrived").unwrap(), true);
    assert_eq!(iso.probe("__logs").unwrap(), serde_json::json!([]));
    iso.join();
}
