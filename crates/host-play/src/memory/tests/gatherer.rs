use super::*;

#[test]
fn gatherer_lifecycle_accepts_only_the_measured_n10_scope() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SCENARIO",
        "BOT_MEMORY_DIAGNOSTICS",
    ]);
    std::env::set_var("BOT_MEMORY_SCENARIO", "gatherer");
    Run::prepare_unseeded(unit_config(10, Workload::Lifecycle), "unit")
        .expect("N10 lifecycle has a measured restart bound");
    for n in [1, 2, 9, 11, 16, 50, 128] {
        let result = Run::prepare_unseeded(unit_config(n, Workload::Lifecycle), "unit");
        assert_eq!(
            result.err().as_deref(),
            Some(format!("restart_bound_unmeasured:n={n}:measured_n=10").as_str())
        );
    }
    Run::prepare_unseeded(unit_config(2, Workload::Active), "unit")
        .expect("active Gatherer cells do not use a restart bound");
}

#[test]
fn luau_gatherer_arms_prepare_the_native_gatherer_fleet_and_refuse_other_runs() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SCENARIO",
        "BOT_MEMORY_DIAGNOSTICS",
        "BOT_MEMORY_N",
        "BOT_MEMORY_WORKLOAD",
    ]);
    std::env::set_var("BOT_MEMORY_N", "2");
    std::env::set_var("BOT_MEMORY_WORKLOAD", "active");
    std::env::set_var("BOT_MEMORY_SCENARIO", "gatherer");
    assert!(Config::from_env().is_err(), "N=2 is the Luau pilot only");
    let native = Run::prepare_unseeded(unit_config(2, Workload::Active), "unit")
        .expect("native Gatherer fleet");
    for (scenario, arm) in [
        ("luau_gatherer", LuauGathererArm::Luau),
        ("luau_gatherer_feature_off", LuauGathererArm::FeatureOff),
    ] {
        std::env::set_var("BOT_MEMORY_SCENARIO", scenario);
        let pilot = Config::from_env().expect("Luau pilot config");
        assert_eq!(pilot.map(|config| config.n), Some(2));
        let prepared = Run::prepare_unseeded(unit_config(2, Workload::Active), "unit");
        if arm == LuauGathererArm::Luau && !cfg!(feature = "luau") {
            // A build without Luau refuses the candidate; the native
            // control still runs.
            assert_eq!(
                prepared.err().as_deref(),
                Some("luau_gatherer requires a build with the luau feature")
            );
        } else {
            let run = prepared.unwrap_or_else(|error| panic!("{scenario}: {error}"));
            assert_eq!(run.luau_arm, Some(arm));
            assert_eq!(arm.as_str(), scenario);
            // Both arms run the same fleet with the same settings bag.
            assert_eq!(run.scenario_name.as_deref(), Some("gatherer"));
            assert!(run.is_gatherer_fleet());
            let card = run.card.as_ref().expect("fleet card");
            assert!(card.catalog.is_none());
            assert_eq!(card.bag, native.card.as_ref().unwrap().bag);
        }
        for (n, workload) in [(1, Workload::Active), (10, Workload::Lifecycle)] {
            assert_eq!(
                Run::prepare_unseeded(unit_config(n, workload), "unit")
                    .err()
                    .as_deref(),
                Some(
                    format!("{scenario} requires BOT_MEMORY_WORKLOAD=active and BOT_MEMORY_N >= 2")
                        .as_str()
                )
            );
        }
    }
}

#[test]
fn native_gatherer_fleet_start_and_qualification_use_the_existing_seam() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SCENARIO",
        "BOT_MEMORY_DIAGNOSTICS",
    ]);
    std::env::set_var("BOT_MEMORY_SCENARIO", "gatherer");
    let run = Run::prepare_unseeded(unit_config(10, Workload::Active), "unit")
        .expect("native Gatherer preparation without RS2B0T");
    assert!(run.card.as_ref().is_some_and(|card| card.catalog.is_none()));
    let settings = script::gatherer::GathererSettings::from_bag(&run.card.as_ref().unwrap().bag)
        .expect("the prepared fleet bag uses native schema coercion");
    assert_eq!(settings.radius, 12);
    assert_eq!(settings.disposition, "Power");

    let mut scenario = scenario::get("gatherer").expect("Gatherer scenario");
    qualify_gatherer_fleet(&mut scenario, 10).expect("fleet qualification");
    let watch = scenario
        .steps
        .iter()
        .find(|step| step.name == "watch Gatherer fleet safety and contention evidence")
        .expect("fleet evidence watch");
    assert!(matches!(&watch.kind, scenario::StepKind::Await { .. }));
    assert_eq!(watch.wait.budget_ticks, GATHERER_FLEET_BUDGET_TICKS);
    assert_eq!(watch.wait.arm, scenario::Proof::ScriptRunning);
    assert_eq!(scenario.proof, scenario::Proof::ScriptRunning);

    run.bind_seed_nav(SeedNav::FromPlay {
        world: None,
        obj_names: None,
        map_members: false,
    })
    .expect("bind Gatherer fleet");

    assert!(!run.diagnostics);
    assert_eq!(
        crate::memory_diagnostics::gatherer_verdict_current(),
        Some(crate::memory_diagnostics::GathererVerdict::Pending)
    );

    let seeds = SEEDS.lock().unwrap();
    let seeds = seeds.as_ref().expect("seeds installed");
    assert_eq!(seeds.len(), 10);
    for name in &run.names {
        let seed = seeds.get(name).expect("named seed").lock().unwrap();
        assert!(
            seed.step_names
                .contains(&"watch Gatherer fleet safety and contention evidence"),
            "N>1 Gatherer must use the fleet qualification instead of the per-bot XP gate"
        );
    }
    crate::memory_diagnostics::clear_gatherer_fleet();
}

#[test]
fn gatherer_fleet_qualifier_replaces_xp_at_bind_seed_nav_seam() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SCENARIO",
        "BOT_MEMORY_DIAGNOSTICS",
    ]);
    let mut run = Run::prepare_unseeded(unit_config(10, Workload::SeededIdle), "unit")
        .expect("unseeded prepare");
    run.config.workload = Workload::Active;
    run.scenario_name = Some("gatherer".to_owned());
    run.bind_seed_nav(SeedNav::FromPlay {
        world: None,
        obj_names: None,
        map_members: false,
    })
    .expect("bind Gatherer fleet");

    let seeds = SEEDS.lock().unwrap();
    let seeds = seeds.as_ref().expect("seeds installed");
    for name in &run.names {
        let seed = seeds.get(name).expect("named seed").lock().unwrap();
        assert!(
            seed.step_names
                .contains(&"watch Gatherer fleet safety and contention evidence"),
            "the N>1 Gatherer seam still requires the old per-bot XP proof"
        );
    }
    crate::memory_diagnostics::clear_gatherer_fleet();
}

#[test]
fn single_gatherer_bind_keeps_its_fresh_xp_gate() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SCENARIO",
        "BOT_MEMORY_DIAGNOSTICS",
    ]);
    let mut run = Run::prepare_unseeded(unit_config(1, Workload::SeededIdle), "unit")
        .expect("unseeded prepare");
    run.config.workload = Workload::Active;
    run.scenario_name = Some("gatherer".to_owned());
    run.bind_seed_nav(SeedNav::FromPlay {
        world: None,
        obj_names: None,
        map_members: false,
    })
    .expect("bind single Gatherer");

    let seeds = SEEDS.lock().unwrap();
    let seed = seeds
        .as_ref()
        .expect("seeds installed")
        .get(&run.names[0])
        .expect("named seed")
        .lock()
        .unwrap();
    assert!(seed
        .step_names
        .contains(&"watch the compiled Gatherer produce fresh Woodcutting XP"));
    let mut single_scenario = scenario::get("gatherer").expect("single Gatherer scenario");
    qualify_gatherer_fleet(&mut single_scenario, 1).expect("single qualifier");
    assert!(single_scenario.steps.iter().any(|step| {
        step.name == "watch the compiled Gatherer produce fresh Woodcutting XP"
            && step.wait.arm == scenario::Proof::FreshStatXpGain { id: 8, min: 1 }
    }));
}

#[test]
fn moss_fleet_uses_engagement_without_weakening_single_bot_xp_proof() {
    let mut single = scenario::get("moss_giant_bank_start").expect("moss scenario");
    qualify_contentious_moss_fleet(&mut single, 1).expect("single qualifier");
    assert!(single
        .steps
        .iter()
        .any(|step| { step.wait.arm == scenario::Proof::FreshStatXpGain { id: 2, min: 1 } }));

    let mut fleet = scenario::get("moss_giant_bank_start").expect("moss scenario");
    qualify_contentious_moss_fleet(&mut fleet, 10).expect("fleet qualifier");
    let engagement = fleet
        .steps
        .iter()
        .find(|step| {
            step.name == "watch the local player target a Moss giant after the startup bank return"
        })
        .expect("post-return engagement");
    assert_eq!(
        engagement.wait.arm,
        scenario::Proof::LocalTargetingNpcName { name: "Moss giant" }
    );
    assert_eq!(
        fleet.proof,
        scenario::Proof::StatXpGain { id: 2, min: 1 },
        "fleet qualification must retain the final post-Start Strength XP proof"
    );
}
