use super::script_basics::script_live_seed_steps;
use crate::*;

/// Open ground in the selected-289 `woodcutting.draynor` site. `m48_50.jm2`
/// places normal trees at (3111,3217) and (3113,3217) (lines 5517 and 5578).
/// The closest jail guard spawns 24 tiles away (line 6688). The r12 search
/// and one-tile tree approach stay outside its five-tile hunt from r5 wander.
const GATHERER_START: WorldTile = WorldTile {
    x: 3112,
    z: 3213,
    level: 0,
};
const BRONZE_AXE_ID: i32 = 1351;
const NORMAL_TREE_ID: i32 = 1276;
const WOODCUTTING_STAT_ID: i32 = 8;
pub(crate) const GATHERER_START_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "skill",
        value: ScriptInjectValue::Str("Woodcutting"),
    },
    ScriptSettingInject {
        id: "location",
        value: ScriptInjectValue::Str("Start"),
    },
    ScriptSettingInject {
        id: "woodcuttingResources",
        value: ScriptInjectValue::StrList(&["normal"]),
    },
    ScriptSettingInject {
        id: "radius",
        value: ScriptInjectValue::Num(12.0),
    },
    ScriptSettingInject {
        id: "disposition",
        value: ScriptInjectValue::Str("Power"),
    },
];
const GATHERER_WATCH_TICKS: u32 = 240;

const LOGS_ID: i32 = 1511;
const NET_ID: i32 = 303;
const RAW_SHRIMP_ID: i32 = 317;
const FISHING_STAT_ID: i32 = 10;
// FIXTURE: between Draynor's two saltfish spots (`m48_50.jm2` NPC 327 at
// 3085,3230 and 3086,3227), the stand of `gather_return_live.rs` `SPOTS`.
const DRAYNOR_FISHING_START: WorldTile = WorldTile {
    x: 3086,
    z: 3229,
    level: 0,
};
const SALTFISH_SPOT_NPC_ID: usize = 327;
const BANK_LOOP_WATCH_TICKS: u32 = 240;
const BANK_LOOP_DEADLINE: Duration = Duration::from_secs(360);

const GATHERER_BANK_WOODCUTTING_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "skill",
        value: ScriptInjectValue::Str("Woodcutting"),
    },
    ScriptSettingInject {
        id: "location",
        value: ScriptInjectValue::Str("Start"),
    },
    ScriptSettingInject {
        id: "woodcuttingResources",
        value: ScriptInjectValue::StrList(&["normal"]),
    },
    ScriptSettingInject {
        id: "radius",
        value: ScriptInjectValue::Num(12.0),
    },
    ScriptSettingInject {
        id: "disposition",
        value: ScriptInjectValue::Str("Bank"),
    },
    ScriptSettingInject {
        id: "bank",
        value: ScriptInjectValue::Str("Nearest"),
    },
];
const GATHERER_BANK_FISHING_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "skill",
        value: ScriptInjectValue::Str("Fishing"),
    },
    ScriptSettingInject {
        id: "location",
        value: ScriptInjectValue::Str("Start"),
    },
    ScriptSettingInject {
        id: "fishingMethod",
        value: ScriptInjectValue::Str("fishing.saltfish.op1"),
    },
    ScriptSettingInject {
        id: "radius",
        value: ScriptInjectValue::Num(12.0),
    },
    ScriptSettingInject {
        id: "disposition",
        value: ScriptInjectValue::Str("Bank"),
    },
    ScriptSettingInject {
        id: "bank",
        value: ScriptInjectValue::Str("Nearest"),
    },
];

fn send_cheats(client: &mut Client, cheats: &[&str]) -> bool {
    for line in cheats {
        if !cheat(client, line).is_sent() {
            return false;
        }
    }
    true
}

fn cheats_step(
    name: &'static str,
    cheats: &'static [&'static str],
    arm: Proof,
    budget_ticks: u32,
) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |client, _| send_cheats(client, cheats)),
        },
        wait: Wait { arm, budget_ticks },
    }
}

fn tele_step(name: &'static str, tile: WorldTile) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |client, _| {
                cheat(client, &tele_args(tile.level, tile.x, tile.z)).is_sent()
            }),
        },
        wait: Wait {
            arm: Proof::Arrived {
                x: tile.x,
                z: tile.z,
                level: tile.level,
            },
            budget_ticks: 120,
        },
    }
}

fn watch_step(name: &'static str, arm: Proof, budget_ticks: u32) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(|_, _| true),
        },
        wait: Wait { arm, budget_ticks },
    }
}

fn equip_bronze_axe_step() -> Step {
    Step {
        name: "equip the observed bronze axe before Start",
        kind: StepKind::Perform {
            send: Box::new(|client, snapshot| {
                matches!(
                    Interactions::new(snapshot, client).wear(BRONZE_AXE_ID),
                    SendResult::Sent { .. }
                )
            }),
        },
        wait: Wait {
            arm: Proof::EquipmentId { id: BRONZE_AXE_ID },
            budget_ticks: 120,
        },
    }
}

fn logout_step(name: &'static str) -> Step {
    Step {
        name,
        kind: StepKind::Relog,
        wait: Wait {
            arm: Proof::LoggedOut,
            budget_ticks: 600,
        },
    }
}

/// Starts the compiled Gatherer with a real axe at a live normal tree and
/// requires fresh Woodcutting XP after Start.
pub(crate) fn gatherer_scenario() -> Scenario {
    let fresh_xp = Proof::FreshStatXpGain {
        id: WOODCUTTING_STAT_ID,
        min: 1,
    };
    let mut steps = script_live_seed_steps();
    steps.push(cheats_step(
        "prepare Woodcutting 1 and a real bronze axe before Start",
        &["setstat woodcutting 1", "give bronze_axe 1"],
        Proof::ItemId {
            id: BRONZE_AXE_ID,
            count: 1,
        },
        120,
    ));
    steps.push(equip_bronze_axe_step());
    steps.push(tele_step(
        "stand at the live Draynor normal tree before Start",
        GATHERER_START,
    ));
    steps.push(watch_step(
        "confirm the selected-289 normal tree is live before Start",
        Proof::LocIdNear {
            id: NORMAL_TREE_ID,
            x: GATHERER_START.x,
            z: GATHERER_START.z,
            level: GATHERER_START.level,
            radius: 6,
        },
        120,
    ));
    steps.push(start_compiled_step());
    steps.push(watch_step(
        "watch the compiled Gatherer produce fresh Woodcutting XP",
        fresh_xp,
        GATHERER_WATCH_TICKS,
    ));
    steps.push(logout_step("log out cleanly after the Gatherer XP proof"));

    Scenario {
        name: "gatherer",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: Proof::StatXpGain {
            id: WOODCUTTING_STAT_ID,
            min: 1,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: Duration::from_secs(240),
            start_script: Some("Gatherer"),
            script_settings_inject: Some(GATHERER_START_INJECT),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

struct BankLoop {
    name: &'static str,
    prepare: Vec<Step>,
    stand: WorldTile,
    stand_step: &'static str,
    confirm_step: &'static str,
    confirm: Proof,
    deposit: Proof,
    stat_id: i32,
    inject: &'static [ScriptSettingInject],
}

fn bank_loop_scenario(spec: BankLoop) -> Scenario {
    let mut steps = script_live_seed_steps();
    steps.extend(spec.prepare);
    steps.push(tele_step(spec.stand_step, spec.stand));
    steps.push(watch_step(spec.confirm_step, spec.confirm, 120));
    steps.push(start_compiled_step());
    steps.push(watch_step(
        "watch the compiled Gatherer deposit the full pack at the bank",
        spec.deposit,
        BANK_LOOP_WATCH_TICKS,
    ));
    steps.push(watch_step(
        "watch the compiled Gatherer close the bank",
        Proof::BankClosed,
        BANK_LOOP_WATCH_TICKS,
    ));
    steps.push(watch_step(
        "watch the compiled Gatherer return and gain fresh XP after banking",
        Proof::FreshStatXpGain {
            id: spec.stat_id,
            min: 1,
        },
        BANK_LOOP_WATCH_TICKS,
    ));
    steps.push(logout_step("log out cleanly after the bank loop proof"));

    Scenario {
        name: spec.name,
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: Proof::StatXpGain {
            id: spec.stat_id,
            min: 1,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: BANK_LOOP_DEADLINE,
            start_script: Some("Gatherer"),
            script_settings_inject: Some(spec.inject),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

/// Runs the compiled Gatherer through a Woodcutting bank lap: a worn bronze
/// axe and 27 Logs, one chop from a full pack, at the Draynor bank-side trees.
pub(crate) fn gatherer_woodcutting_scenario() -> Scenario {
    bank_loop_scenario(BankLoop {
        name: "gatherer_woodcutting",
        prepare: vec![
            cheats_step(
                "prepare Woodcutting 1, a real bronze axe and 27 Logs before Start",
                &["setstat woodcutting 1", "give bronze_axe 1", "give logs 27"],
                Proof::All(&[
                    Proof::ItemId {
                        id: BRONZE_AXE_ID,
                        count: 1,
                    },
                    Proof::ItemId {
                        id: LOGS_ID,
                        count: 27,
                    },
                ]),
                120,
            ),
            equip_bronze_axe_step(),
        ],
        stand: GATHERER_START,
        stand_step: "stand at the live Draynor normal tree before Start",
        confirm_step: "confirm the selected-289 normal tree is live before Start",
        confirm: Proof::LocIdNear {
            id: NORMAL_TREE_ID,
            x: GATHERER_START.x,
            z: GATHERER_START.z,
            level: GATHERER_START.level,
            radius: 6,
        },
        deposit: Proof::BankItemId {
            id: LOGS_ID,
            count: 27,
        },
        stat_id: WOODCUTTING_STAT_ID,
        inject: GATHERER_BANK_WOODCUTTING_INJECT,
    })
}

/// Runs the compiled Gatherer through a small-net Fishing bank lap: a net and
/// 26 Raw shrimps, one catch from a full pack, at the Draynor saltfish spots.
pub(crate) fn gatherer_fishing_scenario() -> Scenario {
    bank_loop_scenario(BankLoop {
        name: "gatherer_fishing",
        prepare: vec![cheats_step(
            "prepare Fishing 20, a small net and 26 Raw shrimps before Start",
            &["setstat fishing 20", "give net 1", "give raw_shrimp 26"],
            Proof::All(&[
                Proof::ItemId {
                    id: NET_ID,
                    count: 1,
                },
                Proof::ItemId {
                    id: RAW_SHRIMP_ID,
                    count: 26,
                },
            ]),
            120,
        )],
        stand: DRAYNOR_FISHING_START,
        stand_step: "stand between the Draynor saltfish spots before Start",
        confirm_step: "confirm a Draynor saltfish spot is live before Start",
        confirm: Proof::NpcNear {
            r#type: SALTFISH_SPOT_NPC_ID,
            radius: 6,
        },
        deposit: Proof::BankItemId {
            id: RAW_SHRIMP_ID,
            count: 26,
        },
        stat_id: FISHING_STAT_ID,
        inject: GATHERER_BANK_FISHING_INJECT,
    })
}
