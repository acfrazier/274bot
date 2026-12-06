//! The fixture builders: stage requests become scenario fixtures.

use super::fixture::{
    apply_skill_seeds, stats_for, QuesterFixture, QuesterPathFixture, QuesterSeed,
};
use super::profiles::{fixture_profile, fixture_row, standard_kit, FixtureLoadout};
use super::seeds::{FixtureSeed, MiniquestStage, QuesterStage};
use crate::{start_compiled_step, Proof, Scenario, ScenarioSettings, Seed, Step, StepKind, Wait};
use api::game_data::{GameItem, QuestIdentityRow, SelectedGameData};
use api::selected::SkillMinimum;
use api::snapshot::WorldTile;
use client::client::skill::Skill;
use script::quester::path::{PathDocument, QuestLoadoutDocument};
use serde_json::{json, Map};
use std::collections::BTreeMap;
use std::time::Duration;

pub(super) fn command_step(name: &'static str, command: String, proof: Proof) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |client, _| api::interact::cheat(client, &command).is_sent()),
        },
        wait: Wait {
            arm: proof,
            budget_ticks: 100,
        },
    }
}

/// Jump to one authored stage, stage the exact qualification profile and
/// loadout, then Start. All cheats precede Start; the post-Start steps only
/// observe completion. Always relog after the seed, including permanent
/// non-transmitted varps, so quest-tab colours cannot be stale.
pub fn quester_stage(request: QuesterStage<'_>) -> Result<QuesterFixture, String> {
    quester_stage_with_seeds(request, &[])
}

/// [`quester_stage`] with explicit caller seeds for stages the Path does not
/// hint. The released Cook/Sheep/Rune/Romeo/Imp Paths carry no progress varp
/// hints; for those stages the caller must name the stage varp and value in
/// `seed_vars` (an operator seed recorded in `seed_commands`, never a
/// substituted zero). Stages with hints use the hint for the stage value and
/// `seed_vars` only for auxiliary seeds, as before.
pub fn quester_stage_with_seeds(
    request: QuesterStage<'_>,
    seed_vars: &[(&str, i32)],
) -> Result<QuesterFixture, String> {
    let role = request
        .path
        .roles
        .first()
        .filter(|_| request.path.roles.len() == 1)
        .ok_or("single-account fixture needs exactly one Path role")?;
    let stage_varp = request.identity.varp.as_str();
    build_quest_fixture(request, role, stage_varp, seed_vars)
}

/// Build a single-account fixture using the quest's declared qualification
/// profile for headed and headless Path runs. `stage: None` starts from a clean
/// quest account; an explicit stage uses the shared stage-seeding builder.
pub fn build_quester_path_fixture(
    request: QuesterPathFixture<'_>,
) -> Result<QuesterFixture, String> {
    let row = fixture_row(request.path.id.0.as_ref())?;
    if row.display != request.quest_display {
        return Err(format!(
            "{} fixture display {:?} differs from requested {:?}",
            request.path.id.0, row.display, request.quest_display
        ));
    }
    if request.path.kind != script::quester::path::PathKind::Quest
        || request.path.partner.is_some()
        || request.path.roles.len() != 1
    {
        return Err("Path fixture needs one single-account quest role".into());
    }
    let identity = selected_identity_row(request.selected, request.path.id.0.as_ref())
        .ok_or_else(|| format!("no quest identity row for {}", request.path.id.0))?;
    let mut fixture = if let Some(stage) = request.stage {
        quester_stage_with_seeds(
            QuesterStage {
                name: request.name,
                quest_display: request.quest_display,
                path: request.path,
                identity,
                selected: request.selected,
                stage,
                loadout: request.loadout,
                extra_items: request.extra_items,
                skills: request.skills,
                stand: request.stand,
            },
            request.seed_vars,
        )?
    } else {
        validate_path_identity(
            request.path,
            identity,
            request.selected,
            request.quest_display,
        )?;
        build_fixture(FixtureSeed {
            name: request.name,
            path: request.path,
            selected: request.selected,
            loadout: request.loadout,
            extra_items: request.extra_items,
            skills: request.skills,
            stand: request.stand,
            seed_vars: request.seed_vars,
            proof: Proof::QuestDone {
                name: request.quest_display,
            },
        })?
    };
    if !request.before_relog.is_empty() {
        let relog = fixture
            .scenario
            .steps
            .iter()
            .rposition(|step| matches!(step.kind, StepKind::Relog))
            .ok_or("Path fixture has no final relog")?;
        fixture
            .scenario
            .steps
            .splice(relog..relog, request.before_relog);
    }
    Ok(fixture)
}

/// Prepare one explicitly selected paired role; the shared pair runner starts both.
/// `stage_varp` names the pinned role's real content variable, not a synthetic identity.
pub fn quester_role_stage(
    request: QuesterStage<'_>,
    gang: script::quester::pair::Gang,
    stage_varp: &str,
    seed_vars: &[(&str, i32)],
) -> Result<QuesterFixture, String> {
    let declaration = request
        .path
        .partner
        .as_ref()
        .ok_or("role fixture needs a partner declaration")?;
    let declared = declaration
        .roles
        .iter()
        .find(|role| role.gang == gang)
        .ok_or("fixture gang is not declared by the Path")?;
    let role = request
        .path
        .roles
        .iter()
        .find(|role| role.role.as_ref() == Some(&declared.id))
        .ok_or("fixture role is not authored by the Path")?;
    let mut fixture = build_quest_fixture(request, role, stage_varp, seed_vars)?;
    fixture.start_settings.insert(
        "gang".into(),
        json!(match gang {
            script::quester::pair::Gang::Phoenix => "phoenix",
            script::quester::pair::Gang::BlackArm => "blackarm",
        }),
    );
    Ok(fixture)
}

fn validate_path_identity(
    path: &PathDocument,
    identity: &QuestIdentityRow,
    selected: &SelectedGameData,
    quest_display: &str,
) -> Result<(), String> {
    if path.id.0.as_ref() != identity.id || quest_display != identity.display {
        return Err("fixture Path/selected quest identity mismatch".into());
    }
    let selected_identity = selected_identity_row(selected, identity.id.as_str())
        .ok_or("fixture quest identity is not in selected content")?;
    if selected_identity.varp != identity.varp
        || selected_identity.varp_id != identity.varp_id
        || selected_identity.display != identity.display
    {
        return Err("fixture quest identity differs from selected content".into());
    }
    Ok(())
}

/// The selected-content identity row with this id.
fn selected_identity_row<'a>(
    selected: &'a SelectedGameData,
    id: &str,
) -> Option<&'a QuestIdentityRow> {
    let table = selected.quest_identity()?;
    table.rows.iter().find(|row| row.id == id)
}

fn validate_identity(request: &QuesterStage<'_>) -> Result<(), String> {
    validate_path_identity(
        request.path,
        request.identity,
        request.selected,
        request.quest_display,
    )
}

fn validate_stage(
    role: &script::quester::path::PathRoleDocument,
    stage: &str,
) -> Result<(), String> {
    if !role
        .sequences
        .iter()
        .any(|sequence| sequence.stage.0.as_ref() == stage)
    {
        return Err(format!("fixture stage {stage} has no sequence"));
    }
    Ok(())
}

/// Operator seed for a stage the Path does not hint. This is not a
/// substituted zero: the caller names the stage varp and value explicitly,
/// and the seed is recorded in `seed_commands` with every other cheat.
fn explicit_stage_seed(
    extra_vars: &[(&str, i32)],
    stage_varp: &str,
    stage: &str,
) -> Result<i32, String> {
    let mut explicit = extra_vars.iter().filter(|(varp, _)| *varp == stage_varp);
    let value = explicit
        .next()
        .ok_or_else(|| {
            format!("fixture stage {stage} has no varp hint; pass an explicit {stage_varp} seed")
        })?
        .1;
    if explicit.next().is_some() {
        return Err(format!(
            "fixture stage {stage} has contradictory explicit seeds"
        ));
    }
    Ok(value)
}

fn build_quest_fixture(
    request: QuesterStage<'_>,
    role: &script::quester::path::PathRoleDocument,
    stage_varp: &str,
    extra_vars: &[(&str, i32)],
) -> Result<QuesterFixture, String> {
    validate_identity(&request)?;
    validate_stage(role, request.stage)?;
    let progress = role
        .progress
        .as_ref()
        .ok_or("fixture Path has no progress program")?;
    let mut values = progress
        .rules
        .iter()
        .filter(|rule| rule.stage.0.as_ref() == request.stage)
        .filter_map(|rule| rule.varp);
    let (value, used_explicit) = match values.next() {
        Some(value) => {
            if values.any(|other| other != value) {
                return Err(format!(
                    "fixture stage {} has contradictory varp hints",
                    request.stage
                ));
            }
            (value, false)
        }
        // No authored hint (released Cook/Sheep/Rune/Romeo/Imp): accept one
        // explicit operator seed naming the stage varp, recorded below like
        // every other cheat. Anything else still fails closed.
        None => (
            explicit_stage_seed(extra_vars, stage_varp, request.stage)?,
            true,
        ),
    };
    let mut seed_vars = Vec::with_capacity(extra_vars.len() + 1);
    seed_vars.push((stage_varp, value));
    if used_explicit {
        // The explicit stage seed is already pushed; re-adding it would trip
        // the unique-alias check in `build_fixture`.
        seed_vars.extend(
            extra_vars
                .iter()
                .filter(|(varp, _)| *varp != stage_varp)
                .copied(),
        );
    } else {
        seed_vars.extend_from_slice(extra_vars);
    }
    build_fixture(FixtureSeed {
        name: request.name,
        path: request.path,
        selected: request.selected,
        loadout: request.loadout,
        extra_items: request.extra_items,
        skills: request.skills,
        stand: request.stand,
        seed_vars: &seed_vars,
        proof: Proof::QuestDone {
            name: request.quest_display,
        },
    })
}

/// The same qualification profile/loadout/Start proof as a quest, without a fake tab.
pub fn miniquest_stage(request: MiniquestStage<'_>) -> Result<QuesterFixture, String> {
    if request.path.kind != script::quester::path::PathKind::Miniquest
        || request.path.partner.is_some()
        || request.path.roles.len() != 1
    {
        return Err("miniquest fixture needs one real card-backed Path role".into());
    }
    validate_stage(&request.path.roles[0], request.stage)?;
    if request.seed_vars.is_empty() {
        return Err("miniquest fixture needs explicit content seeds".into());
    }
    build_fixture(FixtureSeed {
        name: request.name,
        path: request.path,
        selected: request.selected,
        loadout: request.loadout,
        extra_items: request.extra_items,
        skills: &[],
        stand: request.stand,
        seed_vars: request.seed_vars,
        proof: request.proof,
    })
}

fn build_fixture(request: FixtureSeed<'_>) -> Result<QuesterFixture, String> {
    let FixtureSeed {
        name,
        path,
        selected,
        loadout,
        extra_items,
        skills,
        stand,
        seed_vars,
        proof,
    } = request;
    if !(0..=16383).contains(&stand.x)
        || !(0..=16383).contains(&stand.z)
        || !(0..=3).contains(&stand.level)
    {
        return Err("fixture stand is outside world coordinates".into());
    }
    let profile = fixture_profile(path.id.0.as_ref())?;
    let mut stats = stats_for(path, profile)?;
    let seeded_skills = apply_skill_seeds(&mut stats, skills)?;
    let loadout = resolve_loadout(path, loadout)?;
    let mut seeded = seed_fixture_steps(
        selected,
        &stats,
        loadout.as_ref(),
        extra_items,
        seed_vars,
        stand,
    )?;
    push_start_gate_step(
        &mut seeded.steps,
        stand,
        &stats,
        &seeded.expected_inventory,
        &seeded.expected_equipment,
    );
    seeded.steps.push(start_compiled_step());
    push_completion_step(&mut seeded.steps, proof);
    let scenario = fixture_scenario(name, seeded.steps, proof);
    Ok(QuesterFixture {
        scenario,
        start_settings: Map::from_iter([("quests".into(), json!([path.id.0.as_ref()]))]),
        seed: QuesterSeed {
            profile,
            stats,
            loadout,
            stand,
            expected_inventory: seeded.expected_inventory,
            skills: seeded_skills,
            expected_equipment: seeded.expected_equipment,
        },
        seed_commands: seeded.seed_commands,
    })
}

/// The seeded steps a fixture runs before its Start gate, with the inventory
/// and equipment the seeds produced.
struct Seeded {
    steps: Vec<Step>,
    seed_commands: Vec<String>,
    expected_inventory: Vec<(i32, i32)>,
    expected_equipment: Vec<i32>,
}

/// The reset, loadout, extra-item and stand seed steps, in the original seed
/// order, up to but not including the Start gate.
fn seed_fixture_steps(
    selected: &SelectedGameData,
    stats: &[SkillMinimum],
    loadout: Option<&QuestLoadoutDocument>,
    extra_items: &[(&str, i32)],
    seed_vars: &[(&str, i32)],
    stand: WorldTile,
) -> Result<Seeded, String> {
    let mut steps = crate::script_live_seed_steps();
    let mut seed_commands = Vec::new();
    seed_reset_steps(&mut steps, &mut seed_commands, stats, seed_vars)?;
    let mut expected_equipment = Vec::new();
    let mut inventory = BTreeMap::<i32, (&str, i32)>::new();
    if let Some(loadout) = loadout {
        seed_worn_items(
            selected,
            loadout,
            &mut steps,
            &mut seed_commands,
            &mut expected_equipment,
        )?;
        seed_carry_rows(selected, loadout, &mut inventory)?;
    }
    seed_extra_items(selected, extra_items, &mut inventory)?;
    let expected_inventory = give_carry_steps(&mut steps, &mut seed_commands, inventory);
    push_relog_step(&mut steps);
    push_tutorial_reseed_step(&mut steps);
    push_stand_step(&mut steps, &mut seed_commands, stand);
    Ok(Seeded {
        steps,
        seed_commands,
        expected_inventory,
        expected_equipment,
    })
}

/// The relog after the permanent quest stage and loadout seed.
fn push_relog_step(steps: &mut Vec<Step>) {
    steps.push(Step {
        name: "relog after permanent quest stage and loadout seed",
        kind: StepKind::Relog,
        wait: Wait {
            arm: Proof::IngameScene2,
            budget_ticks: 600,
        },
    });
}

fn push_tutorial_reseed_step(steps: &mut Vec<Step>) {
    // The fixture's final relog can reset tutorial to 1 again. The shared
    // seed already reseeded it before this login, so require a fresh reply.
    steps.push(Step {
        name: "reseed tutorial after the fixture relog",
        kind: StepKind::Repeat {
            send: Box::new(|client, _| {
                api::interact::cheat(client, crate::tutorial::TUTORIAL_SETVAR);
                api::interact::cheat(client, crate::tutorial::TUTORIAL_GETVAR);
                true
            }),
        },
        wait: Wait {
            arm: Proof::FreshTutorial,
            budget_ticks: 200,
        },
    });
}

/// Teleport to the authored sequence stand.
fn push_stand_step(steps: &mut Vec<Step>, seed_commands: &mut Vec<String>, stand: WorldTile) {
    let teleport = api::interact::tele_args(stand.level, stand.x, stand.z);
    seed_commands.push(teleport.clone());
    steps.push(command_step(
        "stand at the authored sequence",
        teleport,
        Proof::Arrived {
            x: stand.x,
            z: stand.z,
            level: stand.level,
        },
    ));
}

/// The whole-fixture profile and loadout proof before Start.
fn push_start_gate_step(
    steps: &mut Vec<Step>,
    stand: WorldTile,
    stats: &[SkillMinimum],
    inventory: &[(i32, i32)],
    equipment: &[i32],
) {
    let start_gate = crate::named_predicates::NamedPredicateGate::bind(
        "quester_start_exact",
        crate::named_predicates::NamedPredicateParams::QuesterStartExact(
            crate::named_predicates::QuesterStartExactParams {
                stand,
                stats: stats.to_vec(),
                inventory: inventory.to_vec(),
                equipment: equipment.to_vec(),
                hitpoints_may_be_hurt: false,
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("quester_start_exact gate binds");
    steps.push(Step {
        name: "prove the whole fixture profile and loadout before Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_QUESTER_START_EXACT,
            ready: Box::new(move |snapshot| {
                start_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snapshot,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::SideTabAvailable { index: 3 },
            budget_ticks: 200,
        },
    });
}

/// Observe the native quest completion after Start.
fn push_completion_step(steps: &mut Vec<Step>, proof: Proof) {
    steps.push(Step {
        name: "observe native quest completion",
        kind: StepKind::Perform {
            send: Box::new(|_, _| true),
        },
        wait: Wait {
            arm: proof,
            budget_ticks: 12_000,
        },
    });
}

/// The qualification scenario shell every fixture shares.
fn fixture_scenario(name: &'static str, steps: Vec<Step>, proof: Proof) -> Scenario {
    Scenario {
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
            deadline: Duration::from_secs(3600),
            start_script: Some("Quester"),
            terminal_shot: Some(name),
            nav: crate::gold_script_nav(),
            ..Default::default()
        },
    }
}

/// The fixture's resolved loadout document: an operator standard kit or one
/// of the Path's own loadouts.
fn resolve_loadout(
    path: &PathDocument,
    loadout: Option<FixtureLoadout<'_>>,
) -> Result<Option<QuestLoadoutDocument>, String> {
    let header = path
        .quest
        .as_ref()
        .ok_or("fixture Path has no quest header")?;
    Ok(match loadout {
        None => None,
        Some(FixtureLoadout::Standard(style)) => Some(standard_kit(style)),
        Some(FixtureLoadout::Path(key)) => Some(
            header
                .loadouts
                .get(key)
                .ok_or_else(|| format!("fixture Path has no loadout {key}"))?
                .clone(),
        ),
    })
}

/// The reset, clear, staged-skill and authored-var seed steps, in order.
fn seed_reset_steps(
    steps: &mut Vec<Step>,
    seed_commands: &mut Vec<String>,
    stats: &[SkillMinimum],
    seed_vars: &[(&str, i32)],
) -> Result<(), String> {
    let mut push = |name, command: String, proof| {
        seed_commands.push(command.clone());
        steps.push(command_step(name, command, proof));
    };
    push(
        "reset qualification stats before seeding",
        "minme".into(),
        Proof::StatAtMost { id: 1, max: 1 },
    );
    push(
        "clear fixture equipment",
        "~clearinv worn".into(),
        Proof::SideTabAvailable { index: 3 },
    );
    push(
        "clear fixture inventory",
        "~clearinv".into(),
        Proof::SideTabAvailable { index: 3 },
    );
    for stat in stats {
        // Proof::Stat slot 16 means run energy, not Agility. The full
        // direct-snapshot Await below checks every actual skill slot.
        push(
            "stage qualification skill",
            format!(
                "setstat {} {}",
                Skill::names[usize::from(stat.skill)],
                stat.level
            ),
            Proof::SideTabAvailable { index: 3 },
        );
    }
    for (index, (varp, value)) in seed_vars.iter().enumerate() {
        if varp.is_empty()
            || !varp
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || seed_vars[..index].iter().any(|(other, _)| other == varp)
        {
            return Err("fixture content variable must be a unique config alias".into());
        }
        push(
            "reset authored content stage",
            format!("setvar {varp} {value}"),
            Proof::SideTabAvailable { index: 3 },
        );
    }
    Ok(())
}

/// Whether `item`'s name matches `name`, ignoring case.
fn item_name_is(item: &GameItem, name: &str) -> bool {
    item.name
        .as_deref()
        .is_some_and(|known| known.eq_ignore_ascii_case(name))
}

/// The selected-content item whose name matches `name`, ignoring case.
fn item_by_name<'a>(selected: &'a SelectedGameData, name: &str) -> Option<&'a GameItem> {
    selected
        .items()
        .iter()
        .find(|item| item_name_is(item, name))
}

/// The selected-content item and its config alias, for a `give` seed.
fn resolve_fixture_item<'a>(
    selected: &'a SelectedGameData,
    name: &str,
) -> Result<(&'a GameItem, &'a str), String> {
    let item = selected
        .item_by_alias(name)
        .or_else(|| item_by_name(selected, name))
        .ok_or_else(|| format!("fixture item {name} is not in selected content"))?;
    let alias = item
        .alias
        .as_deref()
        .ok_or_else(|| format!("fixture item {name} has no config alias for give"))?;
    Ok((item, alias))
}

/// The worn-kit seeds: give each item, then wear it.
fn seed_worn_items(
    selected: &SelectedGameData,
    loadout: &QuestLoadoutDocument,
    steps: &mut Vec<Step>,
    seed_commands: &mut Vec<String>,
    expected_equipment: &mut Vec<i32>,
) -> Result<(), String> {
    for name in loadout.worn.values() {
        let (item, alias) = resolve_fixture_item(selected, name)?;
        let id = item.id;
        let command = format!("give {alias} 1");
        seed_commands.push(command.clone());
        steps.push(command_step(
            "seed qualification worn item",
            command,
            Proof::ItemId { id, count: 1 },
        ));
        steps.push(crate::scenarios::combat::wear_combat_item_step(
            "wear qualification kit item",
            id,
        ));
        expected_equipment.push(id);
    }
    Ok(())
}

/// The kit's carry rows, summed per item id into `inventory`.
fn seed_carry_rows<'a>(
    selected: &'a SelectedGameData,
    loadout: &QuestLoadoutDocument,
    inventory: &mut BTreeMap<i32, (&'a str, i32)>,
) -> Result<(), String> {
    for row in &loadout.carry {
        let qty = i32::try_from(row.qty).map_err(|_| "fixture carry quantity overflow")?;
        if qty < 1 {
            return Err("fixture carry quantity must be positive".into());
        }
        let (item, alias) = resolve_fixture_item(selected, &row.item)?;
        let (_, count) = inventory.entry(item.id).or_insert((alias, 0));
        *count = count
            .checked_add(qty)
            .ok_or("fixture carry quantity overflow")?;
    }
    Ok(())
}

/// The fixture's extra items, summed per item id into `inventory`.
fn seed_extra_items<'a>(
    selected: &'a SelectedGameData,
    extra_items: &[(&'a str, i32)],
    inventory: &mut BTreeMap<i32, (&'a str, i32)>,
) -> Result<(), String> {
    for (name, qty) in extra_items {
        if *qty < 1 {
            return Err("fixture extra item quantity must be positive".into());
        }
        let (item, alias) = resolve_fixture_item(selected, name)?;
        let (_, count) = inventory.entry(item.id).or_insert((alias, 0));
        *count = count
            .checked_add(*qty)
            .ok_or("fixture extra quantity overflow")?;
    }
    Ok(())
}

/// One `give` step per summed carry id; returns the expected inventory.
fn give_carry_steps(
    steps: &mut Vec<Step>,
    seed_commands: &mut Vec<String>,
    inventory: BTreeMap<i32, (&str, i32)>,
) -> Vec<(i32, i32)> {
    let mut expected_inventory = Vec::new();
    for (id, (alias, qty)) in inventory {
        let command = format!("give {alias} {qty}");
        seed_commands.push(command.clone());
        steps.push(command_step(
            "seed qualification carry item",
            command,
            Proof::ItemId { id, count: qty },
        ));
        expected_inventory.push((id, qty));
    }
    expected_inventory
}
