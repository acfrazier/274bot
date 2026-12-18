//! The frozen dragon sites table and its two read-only catalog calls.

use serde_json::{json, Value};

fn tile(x: i32, z: i32) -> Value {
    json!({ "x": x, "z": z, "level": 0 })
}

/// The frozen `DRAGON_SITES`, in its key order. `inArea` is each site's
/// `boxes` (their union); regexes are sources, matched case-insensitive.
pub fn dragon_sites() -> Value {
    let blue_box = area(2888, 2923, 9769, 9816);
    let taverley_blue = json!({
        "key": "taverley-blue",
        "label": "Taverley Dungeon blue dragons",
        "target": "Blue dragon",
        "bones": "Dragon bones",
        "keyItem": { "name": "Dusty key", "id": 1590 },
        "gate": { "locId": 2623, "op": "Open", "outside": tile(2924, 9803), "inside": tile(2923, 9803) },
        "approach": [tile(2911, 9809)],
        "safespots": [tile(2901, 9809), tile(2904, 9808), tile(2901, 9810)],
        "meleeAnchor": tile(2900, 9808),
        "bank": tile(2946, 3369),
        "escapeTeleportId": "falador",
        "walkOut": tile(2884, 3398),
        "boxes": [blue_box],
    });
    let mut taverley_black = taverley_blue.clone();
    merge(
        &mut taverley_black,
        json!({
            "key": "taverley-black",
            "label": "Taverley Dungeon black dragons",
            "target": "Black dragon",
            "lootSetting": "lootBlack",
            "food": "Shark",
            "antipoison": true,
            "approach": [tile(2893, 9790), tile(2882, 9768), tile(2860, 9803), tile(2845, 9815)],
            "safespots": [tile(2836, 9817), tile(2835, 9817), tile(2834, 9817)],
            "meleeAnchor": tile(2835, 9818),
            "boxes": [blue_box, area(2818, 2850, 9815, 9832), area(2835, 2896, 9762, 9820)],
        }),
    );
    let heroes_blue = json!({
        "key": "heroes-blue",
        "label": "Heroes' Guild blue dragon",
        "target": "Blue dragon",
        "bones": "Dragon bones",
        "keyItem": null,
        "gate": null,
        "approach": [tile(2892, 9908)],
        "safespots": [tile(2905, 9909), tile(2906, 9911), tile(2907, 9911)],
        "meleeAnchor": tile(2909, 9910),
        "bank": tile(2946, 3369),
        "escapeTeleportId": "falador",
        "walkOut": tile(2904, 3510),
        "boxes": [area(2886, 2942, 9883, 9917)],
    });
    let gutanoth_stands = json!([
        stand(
            "the north dragon at 2590,9461",
            [(2585, 9468), (2586, 9468), (2584, 9468)],
            (2588, 9468)
        ),
        stand(
            "the west dragon at 2568,9437",
            [(2573, 9429), (2572, 9429), (2574, 9429)],
            (2574, 9430)
        ),
        stand(
            "the north-west dragon at 2579,9445",
            [(2587, 9449), (2586, 9447), (2587, 9447)],
            (2586, 9449)
        ),
        stand(
            "the south dragon at 2592,9431",
            [(2591, 9423), (2590, 9423), (2591, 9422)],
            (2597, 9426)
        ),
        stand(
            "the east dragon at 2604,9443",
            [(2611, 9441), (2611, 9442), (2610, 9442)],
            (2610, 9441)
        ),
        stand(
            "the far east dragon at 2609,9459",
            [(2604, 9466), (2603, 9464), (2603, 9465)],
            (2606, 9466)
        ),
    ]);
    let gutanoth_blue = json!({
        "key": "gutanoth-blue",
        "label": "Gu'Tanoth Enclave blue dragons",
        "target": "Blue dragon",
        "bones": "Dragon bones",
        "keyItem": null,
        "gate": null,
        "talkGate": { "npc": "Enclave guard", "op": "Talk-to", "choose": "I want to go in there", "stand": tile(2508, 3038) },
        "approach": [tile(2588, 9432)],
        "safespots": gutanoth_stands[0]["tiles"].clone(),
        "meleeAnchor": gutanoth_stands[0]["anchor"].clone(),
        "stands": gutanoth_stands,
        "exit": { "locId": 2813, "op": "Enter", "stand": tile(2597, 9468) },
        "bank": tile(2612, 3092),
        "escapeTeleportId": "watchtower",
        "walkOut": tile(2540, 3054),
        "food": "Shark",
        "alsoHunt": ["Greater demon"],
        "lootSetting": "lootEnclave",
        "rangedThreat": true,
        "boxes": [area(2560, 2623, 9408, 9471)],
    });
    let iron_stands = json!([
        stand(
            "the north-east corner from 2744,9457",
            [(2744, 9457), (2743, 9457), (2744, 9458)],
            (2744, 9457)
        ),
        stand(
            "the south-west from 2704,9417",
            [(2704, 9417), (2703, 9417), (2705, 9417)],
            (2704, 9417)
        ),
    ]);
    let brimhaven_iron = json!({
        "key": "brimhaven-iron",
        "label": "Brimhaven Dungeon iron dragons",
        "target": "Iron dragon",
        "bones": "Dragon bones",
        "keyItem": null,
        "gate": null,
        "feeGate": {
            "npc": "Saniboch",
            "op": "Pay",
            "coins": 875,
            "stand": tile(2747, 3152),
            "entrance": { "locId": 5083, "op": "Enter" },
            "paidLine": "you pay saniboch 875 coins",
            "prepaidLine": "already given me lots of nice coins",
        },
        "approach": [tile(2691, 9564), tile(2649, 9562), tile(2672, 9499), tile(2682, 9506), tile(2698, 9500), tile(2698, 9492)],
        "safespots": iron_stands[0]["tiles"].clone(),
        "meleeAnchor": iron_stands[0]["anchor"].clone(),
        "stands": iron_stands,
        "exit": { "locId": 5084, "op": "leave", "stand": tile(2713, 9564) },
        "bank": tile(2655, 3283),
        "escapeTeleportId": "ardougne",
        "walkOut": tile(2745, 3152),
        "food": "Shark",
        "foodPerTrip": 8,
        "lootSetting": "lootIron",
        "alsoHunt": ["Steel dragon"],
        "fireAtRange": true,
        "rangedThreat": true,
        "antifire": true,
        "coins": 1000,
        "axe": true,
        "boxes": [area(2624, 2751, 9408, 9599)],
    });
    let steel_stands = json!([stand(
        "the west dragon from 2698,9440",
        [(2698, 9440), (2698, 9439), (2697, 9441)],
        (2698, 9440)
    )]);
    let mut brimhaven_steel = brimhaven_iron.clone();
    merge(
        &mut brimhaven_steel,
        json!({
            "key": "brimhaven-steel",
            "label": "Brimhaven Dungeon steel dragons",
            "target": "Steel dragon",
            "safespots": steel_stands[0]["tiles"].clone(),
            "meleeAnchor": steel_stands[0]["anchor"].clone(),
            "stands": steel_stands,
            "alsoHunt": ["Iron dragon"],
            "lootSetting": "lootSteel",
        }),
    );
    let kbd_lair = json!({
        "key": "kbd-lair",
        "label": "King Black Dragon lair",
        "target": "King black dragon",
        "bones": "Dragon bones",
        "keyItem": null,
        "gate": null,
        "approach": [],
        "safespots": [tile(2717, 9801), tile(2716, 9801)],
        "meleeAnchor": tile(2714, 9829),
        "bank": tile(3094, 3493),
        "escapeTeleportId": "varrock",
        "walkOut": tile(3094, 3493),
        "lootSetting": "lootKbd",
        "antipoison": true,
        "antifire": true,
        "fireAtRange": true,
        "multiwayBox": area(2704, 2735, 9800, 9831),
        "rangedThreat": true,
        "boxes": [area(2688, 2751, 9792, 9855)],
    });
    json!([
        taverley_blue,
        taverley_black,
        heroes_blue,
        gutanoth_blue,
        brimhaven_iron,
        brimhaven_steel,
        kbd_lair
    ])
}

fn area(min_x: i32, max_x: i32, min_z: i32, max_z: i32) -> Value {
    json!({ "minX": min_x, "maxX": max_x, "minZ": min_z, "maxZ": max_z, "level": 0 })
}

fn stand(label: &str, tiles: [(i32, i32); 3], anchor: (i32, i32)) -> Value {
    json!({
        "label": label,
        "tiles": tiles.iter().map(|&(x, z)| tile(x, z)).collect::<Vec<_>>(),
        "anchor": tile(anchor.0, anchor.1),
    })
}

fn merge(base: &mut Value, over: Value) {
    if let (Value::Object(base), Value::Object(over)) = (base, over) {
        base.extend(over);
    }
}

/// The site table and its option list.
pub(super) fn call(name: &str, _args: &[Value]) -> Result<Value, String> {
    match name {
        "sites" => Ok(dragon_sites()),
        "enclaveTargetOptions" => Ok(json!(["both", "dragons", "demons"])),
        _ => Err(format!("not impl: hunting {name}")),
    }
}
