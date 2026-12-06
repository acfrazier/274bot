//! First live coverage for the Jive* catalog cards, ported from rs2b0t's
//! Playwright e2e tests at `2de6bb23`. Each cell keeps the upstream fixture
//! (account state seeded before Start: stats, pack, bank, start tile) and
//! checks the same behaviour with harness proofs instead of script-log
//! milestones: log-line gates become item/XP/bank proofs, upstream's
//! post-Start starve/`~hit` harness cheats are not ported (nothing cheats
//! after Start; pack pressure is seeded instead), and per-milestone ms
//! budgets become one fixed deadline justified per cell.

use super::combat::{
    combat_fixture_loadouts, wear_combat_item_step, DRAGONFIRE_SHIELD_ID, DRAGON_BONES_ID,
};
use super::production::*;
use crate::*;
mod chests;
pub(crate) use chests::*;
mod crafting;
pub(crate) use crafting::*;
mod demons;
pub(crate) use demons::*;
mod dragons;
pub(crate) use dragons::*;
mod enchanter;
pub(crate) use enchanter::*;
mod kbd;
pub(crate) use kbd::*;

const RANGED_STAT: i32 = 4;
const PRAYER_STAT_ID: i32 = 5;
const MAGIC_SHORTBOW_ID: i32 = 861;
const RUNE_ARROW_ID: i32 = 892;
const SAPPHIRE_RING_ID: i32 = 1637;
const RING_OF_RECOIL_ID: i32 = 2550;
const BLACK_DRAGONHIDE_ID: i32 = 1747;
const NOTED_LOBSTER_ID: i32 = 380;
const BRONZE_SWORD_ID: i32 = 1277;
const SUPER_ATTACK_1_ID: i32 = 149;
const SUPER_ATTACK_3_ID: i32 = 145;
const SUPER_STRENGTH_2_ID: i32 = 159;
const SUPER_STRENGTH_3_ID: i32 = 157;
const SUPER_DEFENCE_3_ID: i32 = 163;
/// `scenario` food loadout the other combat cells pin (`combat.rs`
/// `GREEN_DRAGON_FIXTURE_LOADOUTS`): posting it at Start keeps the Jive
/// combat cards' `loadout` setting off the operator settings parser and
/// gives `scriptFood` a defined first eatable (Lobster) under the
/// throwaway HOME, where no operator `loadouts.json` exists.
const JIVE_FOOD_LOADOUT: &str = "Scenario Green Dragon food";

const VARROCK_WEST_STAND: WorldTile = WorldTile {
    x: 3185,
    z: 3440,
    level: 0,
};
const EDGEVILLE_BANK: WorldTile = WorldTile {
    x: 3094,
    z: 3493,
    level: 0,
};
const CHEST_STAND: WorldTile = WorldTile {
    x: 2914,
    z: 3451,
    level: 0,
};
const BLUE_DRAGON_SAFESPOT: WorldTile = WorldTile {
    x: 2901,
    z: 9809,
    level: 0,
};
const BLACK_DRAGON_STAND: WorldTile = WorldTile {
    x: 2836,
    z: 9817,
    level: 0,
};
const BLACK_DEMON_SAFESPOT: WorldTile = WorldTile {
    x: 2856,
    z: 9786,
    level: 0,
};
const KBD_ALCOVE: WorldTile = WorldTile {
    x: 2717,
    z: 9801,
    level: 0,
};

const fn inj_str(id: &'static str, value: &'static str) -> ScriptSettingInject {
    ScriptSettingInject {
        id,
        value: ScriptInjectValue::Str(value),
    }
}
const fn inj_num(id: &'static str, value: f64) -> ScriptSettingInject {
    ScriptSettingInject {
        id,
        value: ScriptInjectValue::Num(value),
    }
}
const fn inj_bool(id: &'static str, value: bool) -> ScriptSettingInject {
    ScriptSettingInject {
        id,
        value: ScriptInjectValue::Bool(value),
    }
}
const fn inj_list(id: &'static str, value: &'static [&'static str]) -> ScriptSettingInject {
    ScriptSettingInject {
        id,
        value: ScriptInjectValue::StrList(value),
    }
}

/// One post-Start watch with an explicit observed game-tick budget (one per
/// `PLAYER_INFO`; dirty snapshots and client cycles do not count).
fn jive_watch(name: &'static str, arm: Proof, budget_ticks: u32) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(|_, _| true),
        },
        wait: Wait { arm, budget_ticks },
    }
}

/// Pre-Start seed: run `cmds` once (stats, inv/bank stock, optional tele),
/// then wait for `arm`. Everything a Jive cell cheats happens here or in the
/// acknowledgement watches that follow; after Start the cell only observes.
fn jive_seed(name: &'static str, cmds: Vec<String>, arm: Proof) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                for cmd in &cmds {
                    cheat(c, cmd);
                }
                true
            }),
        },
        wait: Wait {
            arm,
            budget_ticks: 200,
        },
    }
}

fn jive_tele(name: &'static str, dest: WorldTile, radius: i32) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, &tele_args(dest.level, dest.x, dest.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: dest.x,
                z: dest.z,
                level: dest.level,
                radius,
            },
            budget_ticks: 200,
        },
    }
}

fn stat_cmds(levels: &[(&str, i32)]) -> Vec<String> {
    let mut cmds: Vec<String> = levels
        .iter()
        .map(|(skill, level)| format!("setstat {skill} {level}"))
        .collect();
    cmds.push("~clearinv".to_string());
    cmds.push("~clearbank".to_string());
    cmds
}

/// The fields every Jive cell hands `jive_scenario`: one struct keeps the
/// scenario assembly to a single argument.
struct JiveScenarioPlan {
    name: &'static str,
    card: &'static str,
    steps: Vec<Step>,
    proof: Proof,
    deadline: Duration,
    inject: &'static [ScriptSettingInject],
    fixture_loadouts: Option<&'static [FixtureLoadout]>,
}

fn jive_scenario(plan: JiveScenarioPlan) -> Scenario {
    Scenario {
        name: plan.name,
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps: plan.steps,
        proof: plan.proof,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: plan.deadline,
            start_script: Some(plan.card),
            script_settings_inject: Some(plan.inject),
            fixture_loadouts: plan.fixture_loadouts,
            terminal_shot: Some(plan.name),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}
