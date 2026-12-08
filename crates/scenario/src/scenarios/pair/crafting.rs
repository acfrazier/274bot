use super::companion::{pair_companion, pair_prep_companion, PairCompanionKind};
use super::*;

pub(super) fn pair_fleet_seed() -> Seed {
    Seed {
        profiles: vec![("test", "test"), ("test2", "test2")],
        mainland: true,
    }
}

pub(super) fn pair_watch_settings(
    name: &'static str,
    start_script: &'static str,
) -> ScenarioSettings {
    pair_watch_settings_with_deadline(name, start_script, SCRIPT_GOLD_DEADLINE)
}

pub(super) fn pair_watch_settings_with_deadline(
    name: &'static str,
    start_script: &'static str,
    deadline: Duration,
) -> ScenarioSettings {
    ScenarioSettings {
        full_rate: true,
        only_render_selected: false,
        require_mainland_base: true,
        deadline,
        start_script: Some(start_script),
        terminal_shot: Some(name),
        nav: gold_script_nav(),
        ..Default::default()
    }
}

/// JiveRC Air Master/Runner (rs2b0t folded NatureCrafter into JiveRC, keeping its
/// settings): two visible slots, shared Start after both native preps. Pair watch
/// supplies complementary rune/mode/partner bags.
pub(crate) fn nature_crafter_air_scenario() -> Scenario {
    let ruins = MULECRAFTER_AIR_RUINS;
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed Air master talisman at ruins before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "give air_talisman 1");
                cheat(c, &tele_args(ruins.level, ruins.x, ruins.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: ruins.x,
                z: ruins.z,
                level: ruins.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    });
    for (step_name, arm) in [
        (
            "confirm Air talisman in pack before Start",
            Proof::ItemId {
                id: AIR_TALISMAN_ID,
                count: 1,
            },
        ),
        (
            "confirm no seeded essence in pack before Start",
            Proof::ItemIdAtMost {
                id: RUNE_ESSENCE_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded noted essence in pack before Start",
            Proof::ItemIdAtMost {
                id: NOTED_ESSENCE_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded Air runes in pack before Start",
            Proof::ItemIdAtMost {
                id: AIR_RUNE_ID,
                count: 0,
            },
        ),
        ("confirm seed bank closed before Start", Proof::BankClosed),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(start_catalog_step());
    Scenario {
        name: "nature_crafter_air",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::Stat { id: 16, min: 0 },
        companions: vec![pair_companion(PairCompanionKind::AirRunner)],
        settings: pair_watch_settings("nature_crafter_air", "JiveRC"),
    }
}

/// MuleCrafter Air Crafter/Mule: two visible slots, shared Start after both
/// native preps. bankFill=true is the pair_settings default, not this cell.
pub(crate) fn mule_crafter_air_scenario() -> Scenario {
    let ruins = MULECRAFTER_AIR_RUINS;
    let mut steps = script_live_seed_steps();
    steps.push(native_bank_seed(
        "seed Mule crafter's exact noted essence bank before Start",
        FALADOR_EAST_BANK,
        vec![NativeSeed {
            unnoted_id: RUNE_ESSENCE_ID,
            debug_alias: "blankrune",
            note_alias: Some("cert_blankrune"),
            quantity: RUNE_ESSENCE_SEED,
            note_id: Some(NOTED_ESSENCE_ID),
        }],
        "runecraft",
        1,
    ));
    steps.push(tanner_open_seed_bank(
        "open and acknowledge the Mule crafter essence bank",
        Proof::BankItemIdAtMost {
            id: NOTED_ESSENCE_ID,
            count: 0,
        },
    ));
    steps.extend(native_bank_deposit(
        "deposit the Mule crafter noted essence through the bank window",
        vec![NativeSeed {
            unnoted_id: RUNE_ESSENCE_ID,
            debug_alias: "blankrune",
            note_alias: Some("cert_blankrune"),
            quantity: RUNE_ESSENCE_SEED,
            note_id: Some(NOTED_ESSENCE_ID),
        }],
    ));
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(Step {
        name: "seed Mule crafter talisman and first 27 essence at ruins before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "give air_talisman 1");
                cheat(c, &format!("give blankrune {PAIR_MULE_FIRST_LOAD}"));
                cheat(c, &tele_args(ruins.level, ruins.x, ruins.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: ruins.x,
                z: ruins.z,
                level: ruins.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    });
    for (step_name, arm) in [
        (
            "confirm Air talisman in pack before Start",
            Proof::ItemId {
                id: AIR_TALISMAN_ID,
                count: 1,
            },
        ),
        (
            "confirm exactly one unnoted 1436 load of 27 before Start",
            Proof::ItemId {
                id: RUNE_ESSENCE_ID,
                count: PAIR_MULE_FIRST_LOAD,
            },
        ),
        (
            "confirm no extra unnoted essence beyond the first load",
            Proof::ItemIdAtMost {
                id: RUNE_ESSENCE_ID,
                count: PAIR_MULE_FIRST_LOAD,
            },
        ),
        (
            "confirm no seeded noted essence in pack before Start",
            Proof::ItemIdAtMost {
                id: NOTED_ESSENCE_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded Air runes in pack before Start",
            Proof::ItemIdAtMost {
                id: AIR_RUNE_ID,
                count: 0,
            },
        ),
        ("confirm seed bank closed before Start", Proof::BankClosed),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(start_catalog_step());
    Scenario {
        name: "mule_crafter_air",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::Stat { id: 16, min: 0 },
        companions: vec![pair_companion(PairCompanionKind::MuleMule)],
        settings: pair_watch_settings("mule_crafter_air", "MuleCrafter"),
    }
}

/// FlaxRunner Runner/Spinner: empty packs, runner at the field, spinner at
/// the meet. First flax pack is picked after shared Start.
pub(crate) fn flax_runner_scenario() -> Scenario {
    let field = FLAX_FIELD;
    let prep_barrier = PairPrepBarrier::new(1);
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed empty Flax runner pack at the field before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, &tele_args(field.level, field.x, field.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: field.x,
                z: field.z,
                level: field.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    });
    for (step_name, arm) in [
        (
            "confirm no seeded flax in pack before Start",
            Proof::ItemIdAtMost {
                id: FLAX_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded bow string in pack before Start",
            Proof::ItemIdAtMost {
                id: BOW_STRING_ID,
                count: 0,
            },
        ),
        ("confirm seed bank closed before Start", Proof::BankClosed),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    let prep_gate = crate::named_predicates::NamedPredicateGate::bind(
        "companions_prepared",
        crate::named_predicates::NamedPredicateParams::CompanionsPrepared(
            crate::named_predicates::CompanionsPreparedParams {
                evidence: std::borrow::Cow::Borrowed(
                    crate::named_predicates::EVIDENCE_FLAX_COMPANIONS_PREPARED,
                ),
                barrier: prep_barrier.clone(),
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("companions_prepared gate binds");
    steps.push(Step {
        name: "wait for spinner successful relog and fixture readiness before Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_FLAX_COMPANIONS_PREPARED,
            ready: Box::new(move |snap| {
                prep_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 600,
        },
    });
    steps.push(start_catalog_step());
    Scenario {
        name: "flax_runner",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::Stat { id: 16, min: 0 },
        companions: vec![pair_prep_companion(
            PairCompanionKind::FlaxSpinner,
            prep_barrier,
        )],
        settings: pair_watch_settings_with_deadline(
            "flax_runner",
            "FlaxRunner",
            FLAX_RUNNER_DEADLINE,
        ),
    }
}
