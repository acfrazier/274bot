//! Regression test for `InvItem.useOn`: inventory targets carry `.snap` and
//! must still dispatch as `kind: "inv"` instead of falling through to
//! `world_target_use_on` (`notimpl: Inventory.useOn`), while world `Loc`
//! targets keep dispatching as `kind: "loc"`.

use script::interact::InteractReq;
use script::native::snapshot_source::{
    ItemRowInput, NativeFactsInput, SceneEntityInput, SnapshotInput,
};
use script_js::{LoadIsolate, LoadShape};
use serde_json::json;

pub mod common;

fn pack_row(name: &'static str, id: i32, count: i32, slot: i32) -> ItemRowInput<'static> {
    ItemRowInput {
        name: Some(name),
        count,
        id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: 3214,
        slot,
    }
}

#[test]
fn inv_item_use_on_inv_item_and_loc_dispatch_with_snap_present() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
import { Locs } from '../../api/locs/Locs.js';

export default class UseOnRegression extends LoopingBot {
    loop() {
        if (globalThis.__done) return;
        globalThis.__done = true;
        const items = Inventory.items();
        const knife = items.find((item) => item.name === 'Knife');
        const logs = items.find((item) => item.name === 'Logs');
        const range = Locs.query().results().find((loc) => loc.name === 'Range');
        globalThis.__facts = {
            knifeHasSnap: Boolean(knife && knife.snap),
            logsHasSnap: Boolean(logs && logs.snap),
            invResult: Boolean(knife && logs && knife.useOn(logs)),
            locResult: Boolean(logs && range && logs.useOn(range)),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("spawn InvItem.useOn regression isolate");

    let rows = [pack_row("Knife", 946, 1, 0), pack_row("Logs", 1511, 1, 1)];
    let loc_actions = ["Cook".to_string()];
    let locs = [SceneEntityInput {
        index: 0,
        id: 2728,
        name: Some("Range"),
        x: 3223,
        z: 3222,
        level: 0,
        distance: 1,
        health: 0,
        max_health: 0,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &loc_actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 10,
        angle: 0,
    }];
    let mut snapshot: SnapshotInput<'_> = common::ingame_snapshot();
    snapshot.inv = &rows;
    snapshot.inv_size = 28;
    snapshot.locs = &locs;

    iso.post_snapshot(script_js::wire::encode_snapshot_with_native(
        &snapshot,
        NativeFactsInput {
            inv_ready: true,
            ..NativeFactsInput::default()
        },
    ));
    iso.on_game_tick(1);

    assert_eq!(
        iso.probe("__facts").expect("probe __facts"),
        json!({
            "knifeHasSnap": true,
            "logsHasSnap": true,
            "invResult": true,
            "locResult": true,
        })
    );
    assert_eq!(
        iso.drain_interacts(),
        vec![
            InteractReq::UseOn {
                name: "Knife".to_string(),
                kind: "inv".to_string(),
                target_name: Some("Logs".to_string()),
                x: 0,
                z: 0,
                level: 0,
                index: None,
                source_item_id: Some(946),
                source_item_slot: Some(0),
                target_item_id: Some(1511),
                target_item_slot: Some(1),
            },
            InteractReq::UseOn {
                name: "Logs".to_string(),
                kind: "loc".to_string(),
                target_name: Some("Range".to_string()),
                x: 3223,
                z: 3222,
                level: 0,
                index: None,
                source_item_id: Some(1511),
                source_item_slot: Some(1),
                target_item_id: None,
                target_item_slot: None,
            },
        ]
    );
    iso.join();
}
