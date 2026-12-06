//! QUEST-WATCH seed-only scenarios and the QUEST-CAMPAIGN seed-to-Start
//! builder. Both apply an authored plan and prove the exact account state;
//! the watch scenario logs out, while the campaign scenario starts Quester
//! after the seed proof so the quest run inherits the saved start tile.
//!
//! The plan is a JSON file named by `QUEST_WATCH_SEED`, translated from
//! a QUEST-TERRA `seed.json` by the evidence-tree harness
//! (`QUEST-WATCH-1029/scripts/quest_watch.py`). Completed-quest varps
//! and values arrive already resolved from the quest catalog; this
//! module only resolves item aliases and skill names against the
//! selected revision's content and refuses anything it cannot apply
//! exactly.
//!
//! `quest_watch_speed` is the matching one-cheat scenario: log in,
//! send `::speed <ms>` (`QUEST_WATCH_SPEED_MS`), wait for the fresh
//! system-chat confirmation, log out. `::speed` is world-wide; the
//! harness CLI refuses to select this scenario anywhere but Engine Q.

use crate::{command_step, Proof, Scenario, ScenarioSettings, Seed, Step, StepKind, Wait};
use api::selected::ClientRevision;
use api::snapshot::WorldTile;
use client::client::skill::Skill;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

mod quest_watch_speed;
pub use quest_watch_speed::quest_watch_speed_scenario_from_env;
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedPlan {
    /// Catalog id of the quest the account is seeded for (receipts only).
    quest: String,
    /// The quest's own content varp; the seed resets it to not started.
    quest_varp: String,
    /// Further varps reset to 0 beside `quest_varp` (Shield of Arrav
    /// tracks one varp per gang; a reseed must clear both).
    #[serde(default)]
    reset_varps: Vec<String>,
    /// The quest's quest-tab display name, for the colour proof.
    quest_display: String,
    /// Exact base levels by skill name. A skill the plan omits must sit
    /// at its `minme` default (1, or 10 for Hitpoints).
    #[serde(default)]
    stats: BTreeMap<String, i32>,
    #[serde(default)]
    coins: i32,
    #[serde(default)]
    items: Vec<SeedItem>,
    #[serde(default)]
    completed: Vec<CompletedQuest>,
    /// Exact value for the `qp` varp (max of the seed's stated need and
    /// the catalog quest points of `completed`, computed by the CLI).
    #[serde(default)]
    quest_points: i32,
    /// Varp id of `qp` in the selected content pack, for the readback.
    /// The CLI refuses a plan with quest points when it cannot read it.
    #[serde(default)]
    qp_varp_id: Option<i32>,
    start_tile: [i32; 3],
    /// Campaign oracle metadata is checked by the live driver, not seeded.
    #[serde(default, rename = "gap")]
    _gap: Option<serde::de::IgnoredAny>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedItem {
    alias: String,
    count: i32,
    /// `inventory`, `bank` or `worn`.
    #[serde(rename = "where")]
    place: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompletedQuest {
    varp: String,
    value: i32,
    display: String,
}

/// Runtime-selected `quest_watch_seed` scenario (`QUEST_WATCH_SEED`).
pub fn quest_watch_seed_scenario_from_env() -> Result<Scenario, String> {
    let path = PathBuf::from(
        std::env::var_os("QUEST_WATCH_SEED")
            .ok_or("QUEST_WATCH_SEED is required; set it to the seed plan JSON path")?,
    );
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    let plan: SeedPlan =
        serde_json::from_str(&text).map_err(|error| format!("parse QUEST_WATCH_SEED: {error}"))?;
    build_seed_scenario(plan)
}

/// Build the reusable QUEST-CAMPAIGN seed-to-Start scenario from a translated
/// quest-watch plan JSON document.
pub fn quest_campaign_scenario(seed_json: &str) -> Result<Scenario, String> {
    let plan: SeedPlan = serde_json::from_str(seed_json)
        .map_err(|error| format!("parse quest campaign seed JSON: {error}"))?;
    build_seed_scenario_with_mode(plan, SeedScenarioMode::Campaign)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SeedScenarioMode {
    Watch,
    Campaign,
}

fn build_seed_scenario(plan: SeedPlan) -> Result<Scenario, String> {
    build_seed_scenario_with_mode(plan, SeedScenarioMode::Watch)
}

/// Validates the plan's scalar fields before any seeding happens.
fn validate_seed_fields(plan: &SeedPlan, stand: WorldTile) -> Result<(), String> {
    if !(0..=16383).contains(&stand.x)
        || !(0..=16383).contains(&stand.z)
        || !(0..=3).contains(&stand.level)
    {
        return Err(format!(
            "field start_tile: ({},{},{}) is outside world coordinates",
            stand.x, stand.z, stand.level
        ));
    }
    if plan.quest_varp.is_empty()
        || !plan
            .quest_varp
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(format!(
            "field quest_varp: {:?} is not a content variable alias",
            plan.quest_varp
        ));
    }
    if !(0..=500).contains(&plan.quest_points) {
        return Err(format!(
            "field quest_points: {} is outside 0..=500",
            plan.quest_points
        ));
    }
    if plan.quest_points > 0 && plan.qp_varp_id.is_none() {
        return Err(
            "field qp_varp_id: required to read quest points back when quest_points > 0".into(),
        );
    }
    if plan.coins < 0 {
        return Err(format!("field coins: {} is negative", plan.coins));
    }
    Ok(())
}

/// Expected skill levels and item counts keyed by cache id.
type ExpectedStats = (BTreeMap<i32, i32>, Vec<(i32, i32)>);

/// Exact expected stats: the plan's levels, `minme` defaults elsewhere.
/// The client's `-unused-` slots are not skills: the snapshot reports
/// some of them at 0, so they carry no expectation.
fn build_expected_stats(plan: &SeedPlan) -> Result<ExpectedStats, String> {
    let mut expected_stats: BTreeMap<i32, i32> = BTreeMap::new();
    for (index, name) in Skill::names.iter().enumerate() {
        if *name == "-unused-" {
            continue;
        }
        let default = if name.eq_ignore_ascii_case("hitpoints") {
            10
        } else {
            1
        };
        expected_stats.insert(index as i32, default);
    }
    let mut listed_stats: Vec<(i32, i32)> = Vec::new();
    for (name, level) in &plan.stats {
        let index = Skill::names
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("field stats: unknown skill {name:?}"))?;
        if !(1..=99).contains(level) {
            return Err(format!(
                "field stats: {name} level {level} is outside 1..=99"
            ));
        }
        expected_stats.insert(index as i32, *level);
        listed_stats.push((index as i32, *level));
    }
    Ok((expected_stats, listed_stats))
}

/// Whether a selected item's known name matches `name` case-insensitively.
fn game_item_name_matches(item: &api::game_data::GameItem, name: &str) -> bool {
    item.name
        .as_deref()
        .is_some_and(|known| known.eq_ignore_ascii_case(name))
}

/// Resolves one item alias to its `(id, canonical alias)` in the selected content.
fn resolve_game_item(
    selected: &api::game_data::SelectedGameData,
    name: &str,
) -> Result<(i32, String), String> {
    let item = match selected.item_by_alias(name) {
        Some(item) => item,
        None => selected
            .items()
            .iter()
            .find(|item| game_item_name_matches(item, name))
            .ok_or_else(|| format!("field items: alias {name:?} is not in selected content"))?,
    };
    let alias = item
        .alias
        .as_deref()
        .ok_or_else(|| format!("field items: {name:?} has no config alias for give"))?;
    Ok((item.id, alias.to_owned()))
}

/// Merges one item count into an expected-state map under its resolved id.
fn merge_item_count(
    map: &mut BTreeMap<i32, (String, i32)>,
    selected: &api::game_data::SelectedGameData,
    alias: &str,
    count: i32,
) -> Result<(), String> {
    let (id, canonical) = resolve_game_item(selected, alias)?;
    let entry = map.entry(id).or_insert((canonical, 0));
    entry.1 = entry
        .1
        .checked_add(count)
        .ok_or("field items: quantity overflow")?;
    Ok(())
}

/// Expected inventory, bank and worn state keyed by cache id.
type ExpectedKit = (
    BTreeMap<i32, (String, i32)>,
    BTreeMap<i32, (String, i32)>,
    Vec<(i32, String)>,
);

/// Resolves the plan's items into the expected inventory, bank and worn state.
fn build_expected_kit(
    plan: &SeedPlan,
    selected: &api::game_data::SelectedGameData,
) -> Result<ExpectedKit, String> {
    let mut expected_inventory: BTreeMap<i32, (String, i32)> = BTreeMap::new();
    let mut expected_bank: BTreeMap<i32, (String, i32)> = BTreeMap::new();
    let mut worn: Vec<(i32, String)> = Vec::new();
    if plan.coins > 0 {
        merge_item_count(&mut expected_inventory, selected, "coins", plan.coins)?;
    }
    for item in &plan.items {
        if item.count < 1 {
            return Err(format!(
                "field items: {:?} count {} must be positive",
                item.alias, item.count
            ));
        }
        match item.place.as_str() {
            "inventory" => {
                merge_item_count(&mut expected_inventory, selected, &item.alias, item.count)?
            }
            "bank" => merge_item_count(&mut expected_bank, selected, &item.alias, item.count)?,
            "worn" => {
                if item.count != 1 {
                    return Err(format!(
                        "field items: worn {:?} count {} must be 1",
                        item.alias, item.count
                    ));
                }
                worn.push(resolve_game_item(selected, &item.alias)?);
            }
            other => {
                return Err(format!(
                    "field items: {:?} has unknown where {other:?} (inventory, bank or worn)",
                    item.alias
                ));
            }
        }
    }
    Ok((expected_inventory, expected_bank, worn))
}

/// Validates the completed-quest varps: unique content aliases, none equal to
/// the target quest's own varp.
fn validate_completed_varps(plan: &SeedPlan) -> Result<(), String> {
    for (index, done) in plan.completed.iter().enumerate() {
        if done.varp.is_empty()
            || !done
                .varp
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || plan.completed[..index]
                .iter()
                .any(|other| other.varp == done.varp)
        {
            return Err(format!(
                "field completed: varp {:?} must be a unique content variable alias",
                done.varp
            ));
        }
        if done.varp == plan.quest_varp {
            return Err(format!(
                "field completed: the target quest {:?} cannot also be completed",
                plan.quest
            ));
        }
    }
    Ok(())
}

/// Validates each further quest varp to reset: a content variable alias
/// other than the target quest's own varp.
fn validate_reset_varps(plan: &SeedPlan) -> Result<(), String> {
    for varp in &plan.reset_varps {
        if varp.is_empty()
            || !varp
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || *varp == plan.quest_varp
        {
            return Err(format!(
                "field reset_varps: {varp:?} must be a content variable alias other than quest_varp"
            ));
        }
    }
    Ok(())
}
/// Pushes the stat reset, clear, exact-skill-level, quest-reset and completed
/// varp seed steps.
fn push_stat_quest_steps(
    steps: &mut Vec<Step>,
    plan: &SeedPlan,
    listed_stats: &[(i32, i32)],
    tab: Proof,
) {
    steps.push(command_step(
        "reset stats before seeding",
        "minme".into(),
        Proof::StatAtMost { id: 1, max: 1 },
    ));
    steps.push(command_step(
        "clear worn items",
        "~clearinv worn".into(),
        tab,
    ));
    steps.push(command_step("clear inventory", "~clearinv".into(), tab));
    steps.push(command_step("clear bank", "~clearbank".into(), tab));
    for (index, level) in listed_stats {
        steps.push(command_step(
            "seed exact skill level",
            format!("setstat {} {}", Skill::names[*index as usize], level),
            tab,
        ));
    }
    steps.push(command_step(
        "reset the target quest to not started",
        format!("setvar {} 0", plan.quest_varp),
        tab,
    ));
    for varp in &plan.reset_varps {
        steps.push(command_step(
            "reset one further quest varp to not started",
            format!("setvar {varp} 0"),
            tab,
        ));
    }
    for done in &plan.completed {
        steps.push(command_step(
            "seed one completed quest varp",
            format!("setvar {} {}", done.varp, done.value),
            tab,
        ));
    }
}

/// Pushes one `givebank` step per expected bank entry.
fn push_bank_item_steps(
    steps: &mut Vec<Step>,
    expected_bank: &BTreeMap<i32, (String, i32)>,
    tab: Proof,
) {
    for (alias, count) in expected_bank.values() {
        steps.push(command_step(
            "seed one bank item",
            format!("givebank {alias} {count}"),
            tab,
        ));
    }
}

/// Pushes one `give` + wear step per worn entry and returns the equipped ids.
fn push_worn_item_steps(steps: &mut Vec<Step>, worn: &[(i32, String)]) -> Vec<i32> {
    let mut expected_equipment: Vec<i32> = Vec::new();
    for (id, alias) in worn {
        steps.push(command_step(
            "seed one worn item",
            format!("give {alias} 1"),
            Proof::ItemId { id: *id, count: 1 },
        ));
        steps.push(crate::scenarios::combat::wear_combat_item_step(
            "wear one seeded item",
            *id,
        ));
        expected_equipment.push(*id);
    }
    expected_equipment
}

/// Pushes one `give` step per expected inventory entry.
fn push_inventory_item_steps(
    steps: &mut Vec<Step>,
    expected_inventory: &BTreeMap<i32, (String, i32)>,
) {
    for (id, (alias, count)) in expected_inventory {
        steps.push(command_step(
            "seed one inventory item",
            format!("give {alias} {count}"),
            Proof::ItemId {
                id: *id,
                count: *count,
            },
        ));
    }
}

/// Pushes the post-seed relog and the teleport back onto the start tile.
fn push_relog_tele_steps(steps: &mut Vec<Step>, stand: WorldTile, tab: Proof) {
    steps.push(Step {
        name: "relog after the seed so quest colours refresh",
        kind: StepKind::Relog,
        wait: Wait {
            arm: tab,
            budget_ticks: 600,
        },
    });
    steps.push(command_step(
        "stand on the seed start tile",
        api::interact::tele_args(stand.level, stand.x, stand.z),
        Proof::Arrived {
            x: stand.x,
            z: stand.z,
            level: stand.level,
        },
    ));
}

/// Builds the `quest_seed_exact` gate parameters from the expected state.
fn build_seed_gate_params(
    plan: &SeedPlan,
    stand: WorldTile,
    expected_stats: &BTreeMap<i32, i32>,
    listed_stats: &[(i32, i32)],
    expected_inventory: &BTreeMap<i32, (String, i32)>,
    equipment: &[i32],
) -> crate::named_predicates::QuestSeedExactParams {
    let gate_hp_index = Skill::names
        .iter()
        .position(|name| name.eq_ignore_ascii_case("hitpoints"))
        .map(|index| index as i32);
    let gate_listed: Vec<i32> = listed_stats.iter().map(|(index, _)| *index).collect();
    let gate_stats: Vec<crate::named_predicates::QuestSeedStat> = expected_stats
        .iter()
        .map(|(index, level)| crate::named_predicates::QuestSeedStat {
            index: *index,
            level: *level,
            listed: gate_listed.contains(index),
        })
        .collect();
    let gate_inventory: BTreeMap<i32, i32> = expected_inventory
        .iter()
        .map(|(id, (_, count))| (*id, *count))
        .collect();
    let gate_completed: Vec<String> = plan
        .completed
        .iter()
        .map(|done| done.display.clone())
        .collect();
    crate::named_predicates::QuestSeedExactParams {
        stand,
        stats: gate_stats,
        hitpoints_index: gate_hp_index,
        inventory: gate_inventory,
        equipment: equipment.to_vec(),
        completed_quests: gate_completed,
        current_quest: plan.quest_display.clone(),
        quest_points: plan.quest_points,
        quest_points_varp: plan.qp_varp_id,
    }
}

/// Binds the `quest_seed_exact` gate and pushes its await step.
fn push_seed_gate_step(
    steps: &mut Vec<Step>,
    params: crate::named_predicates::QuestSeedExactParams,
    tab: Proof,
) -> Result<(), String> {
    let seed_gate = crate::named_predicates::NamedPredicateGate::bind(
        "quest_seed_exact",
        crate::named_predicates::NamedPredicateParams::QuestSeedExact(params),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .map_err(|error| error.to_string())?;
    steps.push(Step {
        name: "prove the exact seeded stats, kit, tile and quest state",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_QUEST_SEED_EXACT,
            ready: Box::new(move |snapshot| {
                seed_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snapshot,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: tab,
            budget_ticks: 200,
        },
    });
    Ok(())
}

/// Opens the bank, proves the exact seeded bank and closes it again.
fn push_bank_proof_steps(
    steps: &mut Vec<Step>,
    expected_bank: &BTreeMap<i32, (String, i32)>,
) -> Result<(), String> {
    steps.push(command_step(
        "open the bank to prove its seeded contents",
        "~bank".into(),
        Proof::BankOpen,
    ));
    let gate_bank: BTreeMap<i32, i32> = expected_bank
        .iter()
        .map(|(id, (_, count))| (*id, *count))
        .collect();
    let bank_gate = crate::named_predicates::NamedPredicateGate::bind(
        "bank_exact",
        crate::named_predicates::NamedPredicateParams::BankExact(
            crate::named_predicates::BankExactParams {
                expected: gate_bank,
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .map_err(|error| error.to_string())?;
    steps.push(Step {
        name: "prove the exact seeded bank",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_BANK_EXACT,
            ready: Box::new(move |snapshot| {
                bank_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snapshot,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::BankOpen,
            budget_ticks: 200,
        },
    });
    // Close the bank before the relog: a logout press behind the open
    // bank modal can be swallowed once, and the runner never re-presses.
    steps.push(Step {
        name: "close the bank",
        kind: StepKind::Perform {
            send: Box::new(|client, _| api::interact::close_modal(client)),
        },
        wait: Wait {
            arm: Proof::BankClosed,
            budget_ticks: 100,
        },
    });
    Ok(())
}

/// Relogs from the safe mainland landing, then teleports back onto the start
/// tile and proves the standing / closed-bank state before logout.
fn push_relog_back_steps(
    steps: &mut Vec<Step>,
    stand: WorldTile,
    tab: Proof,
) -> Result<(), String> {
    steps.push(command_step(
        "stand on the mainland landing for the relog",
        api::interact::tele_args(
            crate::MAINLAND_LANDING.level,
            crate::MAINLAND_LANDING.x,
            crate::MAINLAND_LANDING.z,
        ),
        Proof::Arrived {
            x: crate::MAINLAND_LANDING.x,
            z: crate::MAINLAND_LANDING.z,
            level: crate::MAINLAND_LANDING.level,
        },
    ));
    steps.push(Step {
        name: "relog after the bank proof",
        kind: StepKind::Relog,
        wait: Wait {
            arm: tab,
            budget_ticks: 600,
        },
    });
    steps.push(command_step(
        "stand on the seed start tile again",
        api::interact::tele_args(stand.level, stand.x, stand.z),
        Proof::Arrived {
            x: stand.x,
            z: stand.z,
            level: stand.level,
        },
    ));
    let standing_gate = crate::named_predicates::NamedPredicateGate::bind(
        "standing_bank_closed",
        crate::named_predicates::NamedPredicateParams::StandingBankClosed(
            crate::named_predicates::StandingBankClosedParams { stand },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .map_err(|error| error.to_string())?;
    steps.push(Step {
        name: "prove the start tile and closed bank before logout",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_STANDING_BANK_CLOSED,
            ready: Box::new(move |snapshot| {
                standing_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snapshot,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: tab,
            budget_ticks: 200,
        },
    });
    Ok(())
}

/// Pushes the mode-specific final step: log out (watch) or start Quester
/// (campaign).
fn push_mode_tail_step(steps: &mut Vec<Step>, mode: SeedScenarioMode) {
    match mode {
        SeedScenarioMode::Watch => steps.push(Step {
            name: "log out with the seed saved",
            kind: StepKind::Repeat {
                send: Box::new(|client, _| {
                    let ifaces = std::sync::Arc::clone(&client.ifaces);
                    api::interact::logout(client, ifaces.as_slice())
                }),
            },
            wait: Wait {
                arm: Proof::LoggedOut,
                budget_ticks: 600,
            },
        }),
        SeedScenarioMode::Campaign => steps.push(Step {
            name: "start Quester",
            kind: StepKind::StartScript,
            wait: Wait {
                arm: Proof::SideTabAvailable { index: 3 },
                budget_ticks: 100,
            },
        }),
    }
}

/// The `(name, proof, start_script, terminal_shot)` identity of each mode.
fn seed_mode_identity(
    mode: SeedScenarioMode,
) -> (
    &'static str,
    Proof,
    Option<&'static str>,
    Option<&'static str>,
) {
    match mode {
        SeedScenarioMode::Watch => (
            "quest_watch_seed",
            Proof::LoggedOut,
            None,
            Some("quest_watch_seed"),
        ),
        SeedScenarioMode::Campaign => (
            "quest_campaign",
            Proof::SideTabAvailable { index: 3 },
            Some("Quester"),
            Some("quest_campaign"),
        ),
    }
}

fn build_seed_scenario_with_mode(
    plan: SeedPlan,
    mode: SeedScenarioMode,
) -> Result<Scenario, String> {
    let selected =
        api::game_data::for_revision(ClientRevision::R289).map_err(|error| error.to_string())?;
    let stand = WorldTile {
        x: plan.start_tile[0],
        z: plan.start_tile[1],
        level: plan.start_tile[2],
    };
    validate_seed_fields(&plan, stand)?;
    let (expected_stats, listed_stats) = build_expected_stats(&plan)?;
    let (expected_inventory, expected_bank, worn) = build_expected_kit(&plan, &selected)?;
    validate_completed_varps(&plan)?;
    validate_reset_varps(&plan)?;

    let tab = Proof::SideTabAvailable { index: 3 };
    let mut steps = crate::script_live_seed_steps();
    push_stat_quest_steps(&mut steps, &plan, &listed_stats, tab);
    push_bank_item_steps(&mut steps, &expected_bank, tab);
    let equipment = push_worn_item_steps(&mut steps, &worn);
    push_inventory_item_steps(&mut steps, &expected_inventory);
    push_relog_tele_steps(&mut steps, stand, tab);

    let gate_params = build_seed_gate_params(
        &plan,
        stand,
        &expected_stats,
        &listed_stats,
        &expected_inventory,
        &equipment,
    );
    push_seed_gate_step(&mut steps, gate_params, tab)?;
    push_bank_proof_steps(&mut steps, &expected_bank)?;
    push_relog_back_steps(&mut steps, stand, tab)?;
    push_mode_tail_step(&mut steps, mode);

    let (name, proof, start_script, terminal_shot) = seed_mode_identity(mode);
    Ok(Scenario {
        name,
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: Duration::from_secs(900),
            start_script,
            terminal_shot,
            nav: crate::gold_script_nav(),
            ..Default::default()
        },
    })
}
