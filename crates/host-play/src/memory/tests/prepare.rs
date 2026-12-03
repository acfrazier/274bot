use super::*;

#[test]
fn prepare_idle_mints_n_names_vault_under_temp_no_card() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SINGLE_RENDERER",
        "BOT_MEMORY_RENDER_POLICY",
    ]);
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "stress50");
    let state_root = std::env::temp_dir().join(format!(
        "274bot-memory-profile-state-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&state_root);
    let service = crate::local_state::LocalStateService::open_process(
        crate::local_state::StateRoot::new(state_root.clone()),
    );
    let server = "memory-profile-test";
    let run = Run::prepare_unseeded_with_state(
        unit_config(2, Workload::Idle),
        "panel",
        Arc::clone(&service),
        server,
    )
    .expect("idle prepare");
    assert_eq!(run.names.len(), 2);
    assert!(
        run.vault.starts_with(std::env::temp_dir()),
        "vault {:?} not under temp",
        run.vault
    );
    assert!(!run.has_script_card(), "idle must not load a script card");
    let idx = run.focus_index();
    assert!(
        idx < run.names.len(),
        "focus_index {idx} out of 0..{}",
        run.names.len()
    );

    let (bytes, _) = vault::read_file(&run.vault).expect("read prepared vault");
    let (key, opened) = vault::authenticate(&bytes, &run.pass).expect("authenticate vault");
    let vault::Opened::Sealed {
        binding,
        credentials,
    } = opened;
    assert_eq!(binding.server(), server);
    assert_eq!(binding.component(), "vault");
    assert_eq!(credentials.len(), run.names.len());
    drop((key, credentials));

    let target =
        crate::profile_vault::VaultTarget::new(server, &run.vault).expect("benchmark vault target");
    let unlocked = crate::profile_vault::unlock(&service, &target, &run.pass)
        .expect("unlock benchmark vault with its separate StateRoot");
    for (index, name) in run.names.iter().enumerate() {
        let profile = unlocked.get(name).expect("joined benchmark profile");
        assert!(profile.settings.auto_login);
        assert!(profile.settings.lowmem);
        assert_eq!(
            profile.settings.raster,
            if index == 0 {
                vault::RasterMode::Gpu
            } else {
                vault::RasterMode::Off
            }
        );
    }
    drop(unlocked);
    drop(service);
    let _ = std::fs::remove_dir_all(state_root);
}

#[test]
fn seed_runners_share_world_but_keep_independent_state() {
    let world = Arc::new(nav_planner::world::NavWorld::from_parts(
        nav_planner::collision::WorldCollision {
            origin: api::snapshot::WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            width: 1,
            height: 1,
            walk: vec![0; 4],
            blocked: vec![0],
            flags: None,
        },
        Default::default(),
        vec![],
    ));
    let mut a = seed_runner(seeded_idle_scenario(), "seed_a", Some(world.clone()), false);
    let b = seed_runner(seeded_idle_scenario(), "seed_b", Some(world.clone()), false);
    assert_eq!(
        Arc::strong_count(&world),
        3,
        "both runners must retain the injected world"
    );
    assert_eq!(a.runner.profile_name(), "seed_a");
    assert_eq!(b.runner.profile_name(), "seed_b");
    a.started = true;
    assert!(!b.started);
    drop(a);
    assert_eq!(Arc::strong_count(&world), 2);
    drop(b);
    assert_eq!(Arc::strong_count(&world), 1);
}

#[test]
fn bind_seed_nav_from_play_preserves_arc_identity() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_N",
        "BOT_MEMORY_WORKLOAD",
    ]);
    let world = Arc::new(nav_planner::world::NavWorld::from_parts(
        nav_planner::collision::WorldCollision {
            origin: api::snapshot::WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            width: 1,
            height: 1,
            walk: vec![0; 4],
            blocked: vec![0],
            flags: None,
        },
        Default::default(),
        vec![],
    ));
    let run = Run::prepare_unseeded(unit_config(2, Workload::SeededIdle), "unit")
        .expect("unseeded prepare");
    run.bind_seed_nav(SeedNav::FromPlay {
        world: Some(world.clone()),
        obj_names: None,
        map_members: false,
    })
    .expect("bind play world");
    let seeds = SEEDS.lock().unwrap();
    let map = seeds.as_ref().expect("seeds installed");
    assert_eq!(map.len(), 2);
    for name in &run.names {
        let seed = map.get(name).expect("named seed").lock().unwrap();
        let shared = seed
            .runner
            .shared_world()
            .expect("seed must hold play world");
        assert!(
            Arc::ptr_eq(&world, &shared),
            "seed {name} must share Play Arc identity"
        );
    }
    // Play owner + 2 seed runners.
    assert!(Arc::strong_count(&world) >= 3);
}

#[test]
fn bind_seed_nav_from_play_none_keeps_missing_pack() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
    let run = Run::prepare_unseeded(unit_config(1, Workload::SeededIdle), "unit")
        .expect("unseeded prepare");
    // Play had no pack: FromPlay(None) must not attempt a second decode.
    run.bind_seed_nav(SeedNav::FromPlay {
        world: None,
        obj_names: None,
        map_members: false,
    })
    .expect("bind missing pack");
    let seeds = SEEDS.lock().unwrap();
    let seed = seeds
        .as_ref()
        .expect("seeds")
        .get(&run.names[0])
        .expect("seed")
        .lock()
        .unwrap();
    assert!(
        seed.runner.shared_world().is_none(),
        "missing Play pack must stay missing on seeds"
    );
}

#[test]
fn prepare_with_seed_nav_from_play_matches_bind() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
    let world = Arc::new(nav_planner::world::NavWorld::from_parts(
        nav_planner::collision::WorldCollision {
            origin: api::snapshot::WorldTile {
                x: 1,
                z: 2,
                level: 0,
            },
            width: 1,
            height: 1,
            walk: vec![0; 4],
            blocked: vec![0],
            flags: None,
        },
        Default::default(),
        vec![],
    ));
    let run = Run::prepare_with_seed_nav(
        unit_config(1, Workload::SeededIdle),
        "unit",
        SeedNav::FromPlay {
            world: Some(world.clone()),
            obj_names: None,
            map_members: false,
        },
    )
    .expect("prepare with play nav");
    let seeds = SEEDS.lock().unwrap();
    let shared = seeds
        .as_ref()
        .unwrap()
        .get(&run.names[0])
        .unwrap()
        .lock()
        .unwrap()
        .runner
        .shared_world()
        .expect("world");
    assert!(Arc::ptr_eq(&world, &shared));
}

#[test]
fn seeded_idle_preserves_setup_and_ends_before_script_start() {
    let active = scenario::thiever_sustained_scenario();
    let idle = seeded_idle_scenario();
    let start = active
        .steps
        .iter()
        .position(|s| matches!(s.kind, scenario::StepKind::StartScript))
        .unwrap();
    assert_eq!(idle.steps.len(), start);
    assert_eq!(
        idle.steps.iter().map(|s| s.name).collect::<Vec<_>>(),
        active.steps[..start]
            .iter()
            .map(|s| s.name)
            .collect::<Vec<_>>()
    );
    assert!(matches!(
        idle.steps.last().unwrap().kind,
        scenario::StepKind::DrainDialogs { .. }
    ));
    assert!(matches!(
        idle.proof,
        scenario::Proof::ArrivedNear {
            x: 2661,
            z: 3306,
            level: 0,
            radius: 10
        }
    ));
    assert!(idle.settings.start_script.is_none());
}

#[test]
fn prepare_seeded_idle_runs_seed_without_catalog() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_N",
        "BOT_MEMORY_WORKLOAD",
    ]);
    std::env::set_var("BOT_MEMORY_N", "1");
    std::env::set_var("BOT_MEMORY_WORKLOAD", "seeded-idle");
    let config = Config::from_env().expect("seeded idle config").unwrap();
    assert_eq!(config.workload.as_str(), "seeded-idle");
    let run = Run::prepare(config, "unit").expect("seed without catalog");
    assert!(!run.has_script_card());
    let seeds = SEEDS.lock().unwrap();
    assert_eq!(seeds.as_ref().unwrap().len(), 1);
    assert!(seeds.as_ref().unwrap().contains_key(&run.names[0]));
}

#[test]
fn prepare_idle_n32_mints_thirty_two_unique_names() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
    let run = Run::prepare(unit_config(32, Workload::Idle), "unit").expect("idle n=32");
    assert_eq!(run.names.len(), 32);
    let mut uniq = run.names.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), 32);
    assert!(!run.has_script_card());
    assert!(run.focus_index() < 32);
}

#[test]
fn prepare_active_errors_without_rs2b0t() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
    let err = match Run::prepare(unit_config(1, Workload::Active), "unit") {
        Err(e) => e,
        Ok(_) => panic!("expected RS2B0T error"),
    };
    assert!(err.contains("RS2B0T"), "expected RS2B0T error, got {err}");
}

#[test]
fn prepare_lifecycle_errors_without_rs2b0t() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
    let err = match Run::prepare(unit_config(1, Workload::Lifecycle), "unit") {
        Err(e) => e,
        Ok(_) => panic!("expected RS2B0T error"),
    };
    assert!(err.contains("RS2B0T"), "expected RS2B0T error, got {err}");
}

#[test]
fn require_live_benchmark_errors_without_live_env() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&["LIVE"]);
    let err = require_live_benchmark(crate::ProfileClass::Local).expect_err("LIVE unset");
    assert!(err.contains("LIVE=1"), "got {err}");
}
