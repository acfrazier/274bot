use script::interact::InteractReq;
use script_js::{LoadIsolate, LoadShape};
use {
    script::native::snapshot_source::{
        GroundItemInput, ReachViewInput, SceneEntityInput, SnapshotInput, TileInput,
    },
    script_js::wire::{decode_interact_batch, encode_interact_batch},
};

fn base_snapshot<'a>() -> SnapshotInput<'a> {
    SnapshotInput {
        tick: 1,
        here: Some(TileInput {
            x: 2738,
            z: 3441,
            level: 0,
        }),
        ingame: true,
        inv: &[],
        inv_size: 28,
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
        side_tab: 0,
        varps: &[],
        combat_styles: &[],
        run_energy: 0,
        run_enabled: false,
        retaliate_enabled: false,
        my_name: Some("bot"),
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
        scene_state: 2,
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
        reach: ReachViewInput::UNAVAILABLE,
        attacked_by_player: false,
        self_target_kind: 0,
        self_target_index: -1,
        widgets: &[],
        user_move_intent_seq: 0,
        walk_outcome_cancel_reason: Default::default(),
    }
}

fn ground_row<'a>(id: i32, name: &'a str, actions: &'a [String]) -> GroundItemInput<'a> {
    GroundItemInput::new(
        SceneEntityInput {
            index: id,
            id,
            name: Some(name),
            x: 2737,
            z: 3440,
            level: 0,
            distance: 1,
            health: -1,
            max_health: -1,
            in_combat: false,
            animating: false,
            animation: -1,
            actions,
            reachable: true,
            reachable_adj: true,
            combat_level: 0,
            target_kind: 0,
            target_index: -1,
            size: 0,
            nx: 0,
            nz: 0,
            shape: 0,
            angle: 0,
        },
        1,
    )
}

fn posted_ground_interactions() -> Vec<InteractReq> {
    let src = r#"
import { GroundItems } from '../../api/grounditems/GroundItems.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = GroundItems.query().results().map(item => item.interact('Take'));
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("spawn posted ground-interaction isolate");
    let take = ["Take".to_string()];
    let ground = [
        ground_row(1053, "Coins", &take),
        ground_row(1055, "Coins", &take),
        ground_row(1057, "Coins", &take),
    ];
    let mut snap = base_snapshot();
    snap.ground = &ground;
    iso.post_snapshot(script_js::wire::encode_snapshot(&snap));
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__probe")
            .expect("read posted ground-interaction results"),
        serde_json::json!([true, true, true])
    );
    let reqs = iso.drain_interacts();
    iso.join();
    reqs
}

fn assert_cold_ground_request_has_fast_properties() {
    let src = r#"
export default class T extends LoopingBot {
    loop() {
        const row = {
            id: 1053, x: 2737, z: 3440, level: 0,
            name: 'Coins', actions: ['Take'],
        };
        globalThis.__probe = __rs2b0t_entities_v8(
            57, { snap: row }, 'Take',
            request => { globalThis.__cold_ground_request = request; },
        );
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("spawn cold ground-request isolate");
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__probe")
            .expect("read cold ground-request result"),
        true
    );
    assert_eq!(
        iso.probe("new Function('o', 'return %HasFastProperties(o)')(__cold_ground_request)")
            .expect("read cold ground-request property result"),
        true,
        "native cold request creation must create fast properties without JS warming"
    );
    iso.join();
}
fn assert_cold_input_take_obj_request_has_fast_properties_on_posted_page() {
    let src = r#"
import { Input } from '../../input/Input.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = Input.takeObj(2737, 3440, 1053, 1);
        globalThis.__cold_input_request = __rs2b0t_host.interact[0];
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("spawn posted Input.takeObj isolate");
    let take = ["Take".to_string()];
    let ground = [ground_row(1053, "Coins", &take)];
    let mut snap = base_snapshot();
    snap.ground = &ground;
    iso.post_snapshot(script_js::wire::encode_snapshot(&snap));
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__probe")
            .expect("read posted Input.takeObj result"),
        true
    );
    assert_eq!(
        iso.probe("new Function('o', 'return %HasFastProperties(o)')(__cold_input_request)")
            .expect("read posted Input.takeObj property result"),
        true,
        "cold Input.takeObj binding request must have fast properties"
    );
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Obj {
            x: 2737,
            z: 3440,
            level: 0,
            name: Some("Coins".into()),
            action: "Take".into(),
            id: Some(1053),
        }],
        "Input.takeObj must select the posted ground row"
    );
    iso.join();
}

fn collect_heap_after_background_compilation(iso: &LoadIsolate) -> usize {
    // V8 waits for and installs pending TurboFan and Maglev code here.
    // A low-memory notification alone does not wait for active compilation.
    iso.probe("%FinalizeOptimization(); 0")
        .expect("settle V8 background compilation");
    iso.collected_heap_bytes_for_test()
        .expect("collect V8 heap after background compilation")
}

fn input_take_obj_requests_bound_collected_v8_heap_growth() {
    const REQUESTS: usize = 256;
    const WARM_TICKS: usize = 256;
    // Warmed growth was 74,672 B; 1.5x allows 37,336 B of headroom.
    const MAX_GROWTH: usize = 112_008;
    let src = r#"
import { Input } from '../../input/Input.js';
export default class T extends LoopingBot {
    loop() {
        const count = globalThis.__request_count;
        const kept = globalThis.__kept || (globalThis.__kept = []);
        if (!Input.takeObj(2737, 3440, 1053, 1)) {
            throw new Error('Input.takeObj refused the posted ground row');
        }
        const row = __rs2b0t_host.interact[__rs2b0t_host.interact.length - 1];
        if (!row || row.op !== 'obj' || row.id !== 1053) {
            throw new Error('Input.takeObj did not retain its queued ground row');
        }
        if (kept.length < count) kept.push(row);
        globalThis.__probe = (globalThis.__probe | 0) + 1;
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("spawn retained Input.takeObj isolate");
    let take = ["Take".to_string()];
    let ground = [ground_row(1053, "Coins", &take)];
    let mut snap = base_snapshot();
    snap.ground = &ground;
    iso.post_snapshot(script_js::wire::encode_snapshot(&snap));
    assert_eq!(
        iso.probe("globalThis.__request_count = 1")
            .expect("start retained Input.takeObj warm-up"),
        serde_json::json!(1)
    );
    for tick in 1..=WARM_TICKS as u64 {
        iso.on_game_tick(tick);
        assert_eq!(
            iso.probe("__probe")
                .expect("read retained Input.takeObj warm-up tick"),
            serde_json::json!(tick),
            "the warm-up completes each request tick"
        );
        assert_eq!(
            iso.drain_interacts().len(),
            1,
            "the host receives one warm-up Input.takeObj request per tick"
        );
    }
    assert_eq!(
        iso.probe("__kept.length")
            .expect("read warm-up retained request count"),
        serde_json::json!(1),
        "warm-up exercises the retained-request path"
    );
    assert_eq!(
        iso.probe("globalThis.__kept.length = 0")
            .expect("clear warm-up retained request count"),
        serde_json::json!(0),
        "discard the warm-up request before the baseline"
    );
    let baseline = collect_heap_after_background_compilation(&iso);
    assert_eq!(
        iso.probe(&format!("globalThis.__request_count = {REQUESTS}"))
            .expect("start retained Input.takeObj measurement"),
        serde_json::json!(REQUESTS)
    );
    for request in 1..=REQUESTS as u64 {
        let tick = WARM_TICKS as u64 + request;
        iso.on_game_tick(tick);
        assert_eq!(
            iso.probe("__probe")
                .expect("read materialized Input.takeObj tick"),
            serde_json::json!(tick),
            "the script completes one request tick"
        );
        assert_eq!(
            iso.drain_interacts().len(),
            1,
            "the host receives one Input.takeObj request per tick"
        );
    }
    assert_eq!(
        iso.probe("__kept.length")
            .expect("read materialized Input.takeObj retained count"),
        serde_json::json!(REQUESTS),
        "Input.takeObj retains every materialized request"
    );
    let after = collect_heap_after_background_compilation(&iso);
    let growth = after.saturating_sub(baseline);
    println!(
        "Input.takeObj collected V8 heap: requests={REQUESTS} baseline={baseline} \
         after={after} growth={growth} limit={MAX_GROWTH}"
    );
    assert!(
        growth <= MAX_GROWTH,
        "{REQUESTS} retained Input.takeObj requests grew the collected V8 used heap by \
         {growth} bytes; limit {MAX_GROWTH} (baseline {baseline}, after {after})"
    );
    iso.join();
}

fn ground_item_interact_emits_the_selected_posted_id_through_flatbuffer() {
    assert_cold_ground_request_has_fast_properties();
    let reqs = posted_ground_interactions();
    assert_eq!(
        reqs,
        vec![
            InteractReq::Obj {
                x: 2737,
                z: 3440,
                level: 0,
                name: Some("Coins".into()),
                action: "Take".into(),
                id: Some(1053),
            },
            InteractReq::Obj {
                x: 2737,
                z: 3440,
                level: 0,
                name: Some("Coins".into()),
                action: "Take".into(),
                id: Some(1055),
            },
            InteractReq::Obj {
                x: 2737,
                z: 3440,
                level: 0,
                name: Some("Coins".into()),
                action: "Take".into(),
                id: Some(1057),
            },
        ],
        "same-name co-located wrappers must retain their distinct posted row identities"
    );
    let bytes = encode_interact_batch(&reqs);
    let decoded = decode_interact_batch(&bytes).expect("ground interaction batch decodes");
    assert_eq!(decoded, reqs);
    assert_eq!(
        decoded
            .iter()
            .map(|request| match request {
                InteractReq::Obj { id, .. } => *id,
                _ => panic!("expected object interaction"),
            })
            .collect::<Vec<_>>(),
        vec![Some(1053), Some(1055), Some(1057)]
    );
}

fn ground_item_interact_with_missing_action_returns_false_without_queueing() {
    let src = r#"
import { GroundItems } from '../../api/grounditems/GroundItems.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = GroundItems.query().first().interact('Take');
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("spawn missing-action ground isolate");
    let actions = ["Examine".to_string()];
    let ground = [ground_row(1053, "Coins", &actions)];
    let mut snap = base_snapshot();
    snap.ground = &ground;
    iso.post_snapshot(script_js::wire::encode_snapshot(&snap));
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__probe")
            .expect("read missing-action ground result"),
        false
    );
    assert!(
        iso.drain_interacts().is_empty(),
        "unavailable action queues nothing"
    );
    iso.join();
}

fn object_id_round_trips_as_some_and_none_and_defaults_when_omitted() {
    let requests = [
        InteractReq::Obj {
            x: 2737,
            z: 3440,
            level: 0,
            name: Some("Coins".into()),
            action: "Take".into(),
            id: Some(1053),
        },
        InteractReq::Obj {
            x: 2737,
            z: 3440,
            level: 0,
            name: Some("Coins".into()),
            action: "Take".into(),
            id: None,
        },
    ];
    let bytes = encode_interact_batch(&requests);
    assert_eq!(
        decode_interact_batch(&bytes).expect("object batch decodes"),
        requests
    );
    let legacy: InteractReq = serde_json::from_value(serde_json::json!({
        "op": "obj",
        "x": 2737,
        "z": 3440,
        "level": 0,
        "name": "Coins",
        "action": "Take"
    }))
    .expect("legacy object request without id deserializes");
    assert_eq!(
        legacy,
        InteractReq::Obj {
            x: 2737,
            z: 3440,
            level: 0,
            name: Some("Coins".into()),
            action: "Take".into(),
            id: None,
        }
    );
}
fn main() {
    // V8 must enable native syntax before bootstrap for the heap and shape probes.
    v8::V8::set_flags_from_string("--allow-natives-syntax");
    script_js::bootstrap_v8_platform().expect("process-main V8 bootstrap");

    assert_cold_input_take_obj_request_has_fast_properties_on_posted_page();
    println!("PASS cold Input.takeObj binding fast properties on posted ground page");
    input_take_obj_requests_bound_collected_v8_heap_growth();
    println!("PASS Input.takeObj collected V8 heap bound for 256 requests");
    ground_item_interact_emits_the_selected_posted_id_through_flatbuffer();
    println!("PASS ground identity, FlatBuffer batch, and cold fast properties");
    ground_item_interact_with_missing_action_returns_false_without_queueing();
    println!("PASS unavailable ground action");
    object_id_round_trips_as_some_and_none_and_defaults_when_omitted();
    println!("PASS object id Some/None wire and omitted serde compatibility");
}
