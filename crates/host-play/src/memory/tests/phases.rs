use super::*;

#[test]
fn wall_clock_warmup_controls_window_after_every_bot_reaches_floor_ticks() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _env = clear_phase_env();
    for (warmup, ticks) in [(Duration::from_secs(10), 16), (Duration::from_secs(5), 8)] {
        assert_eq!(warmup_game_ticks(warmup), ticks);
        let (mut run, play, name) = phase_poll_run(warmup);
        {
            let mut phases = run.gameplay_phases.lock().unwrap();
            let rule = phases.rule;
            let alice = phases.slots.get_mut(&name).unwrap();
            alice.warmup_start_tick = Some(100);
            alice.observe(rule, 100 + ticks, true, true, Some(10), false);
            let bob = phases.slots.entry("bob".into()).or_default();
            bob.observe(rule, 100, true, true, Some(10), false);
            bob.warmup_start_tick = Some(100);
            bob.observe(rule, 100 + ticks - 1, true, true, Some(10), false);
        }
        run.qualification_complete = Some(
            Instant::now()
                .checked_sub(warmup + Duration::from_millis(1))
                .expect("instant arithmetic stays in the clock range"),
        );
        run.poll(&play).unwrap();
        assert!(
            run.observing.is_none(),
            "one bot below the tick floor must block the window"
        );

        run.gameplay_phases
            .lock()
            .unwrap()
            .slots
            .get_mut("bob")
            .unwrap()
            .observe(
                PhaseRule::Thiever { initial_food: 10 },
                100 + ticks,
                true,
                true,
                Some(10),
                false,
            );
        run.qualification_complete = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("instant arithmetic stays in the clock range"),
        );
        run.poll(&play).unwrap();
        assert!(
            run.observing.is_none(),
            "the wall-clock warmup must still control the start"
        );

        run.qualification_complete = Some(
            Instant::now()
                .checked_sub(warmup + Duration::from_millis(1))
                .expect("instant arithmetic stays in the clock range"),
        );
        run.poll(&play).unwrap();
        assert!(
            run.observing.is_some(),
            "all bots at the floor and the wall-clock warmup must start observation"
        );
    }
}

#[test]
fn poll_arms_thiever_phase_at_qualification() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _env = clear_phase_env();
    let (mut run, play, name) = phase_poll_run(Duration::from_secs(1));
    run.poll(&play).unwrap();
    assert!(run.qualification_complete.is_some());
    assert_eq!(
        run.gameplay_phases.lock().unwrap().slots[&name].warmup_start_tick,
        Some(100)
    );
}

#[test]
fn poll_waits_for_thiever_phase_before_observing() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _env = clear_phase_env();
    let (mut run, play, _) = phase_poll_run(Duration::from_secs(1));
    run.poll(&play).unwrap();
    assert!(run.qualification_complete.is_some());
    run.qualification_complete = Some(
        Instant::now()
            .checked_sub(Duration::from_secs(2))
            .expect("instant arithmetic stays in the clock range"),
    );
    run.poll(&play).unwrap();
    assert!(run.observing.is_none());
}

#[test]
fn qualified_fleet_that_never_reaches_phase_times_out_by_name() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _env = clear_phase_env();
    let (mut run, play, _) = phase_poll_run(Duration::from_secs(1));
    run.poll(&play).unwrap();
    assert!(run.qualification_complete.is_some());
    assert!(!run
        .gameplay_phases
        .lock()
        .unwrap()
        .ready(warmup_game_ticks(run.config.warmup))
        .unwrap());
    run.started = Instant::now()
        .checked_sub(Duration::from_secs(1801))
        .expect("instant arithmetic stays in the clock range");
    assert_eq!(
        run.poll(&play).unwrap_err(),
        "phase_not_reached:qualification_timeout"
    );
}

#[test]
fn ungated_moss_giant_records_food_and_other_scenarios_remain_null() {
    let _lock = ENV_LOCK.lock().unwrap();
    let mut client = Client::new(client::client::ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: "/tmp".into(),
        members: true,
        lowmem: false,
    });
    client.ingame = true;
    client.scene_state = 2;
    client.bump_gens(ServerProt::PLAYER_INFO);
    client.set_iface(
        500,
        IfType {
            id: 500,
            r#type: ComponentType::TYPE_INV,
            ..IfType::default()
        },
    );
    client.set_iface_mut(
        500,
        IfTypeMut {
            link_obj_type: Some(vec![LOBSTER_OBJ_ID + 1]),
            link_obj_number: Some(vec![10]),
            ..IfTypeMut::default()
        },
    );

    let previous = GAMEPLAY_PHASES.lock().unwrap().take();
    for (scenario, expected_food) in [("moss_giant_bank_start", Some(10)), ("duel_arena", None)] {
        let rule = PhaseRule::select(Workload::Active, Some(scenario), false);
        assert_eq!(rule, PhaseRule::Ungated);
        let phases = Arc::new(Mutex::new(GameplayPhases {
            rule,
            food_item_id: phase_food_item_id(rule, Some(scenario)),
            slots: HashMap::from([(
                scenario.to_string(),
                PhaseObservation {
                    inventory_component: Some(500),
                    ..PhaseObservation::default()
                },
            )]),
        }));
        *GAMEPLAY_PHASES.lock().unwrap() = Some(Arc::clone(&phases));
        observe_gameplay_phase(&client, scenario, false);

        let mut row = serde_json::json!({"slots": [{"name": scenario}]});
        phases.lock().unwrap().record(&mut row, 0);
        assert_eq!(row["phase_gated"], false);
        assert_eq!(row["gameplay_phase_rule"], "phase not gated");
        assert_eq!(row["slots"][0]["gameplay_phase"]["gated"], false);
        let food = &row["slots"][0]["gameplay_phase"]["food"];
        if let Some(expected_food) = expected_food {
            assert_eq!(food.as_i64(), Some(i64::from(expected_food)));
        } else {
            assert!(food.is_null());
        }
    }
    *GAMEPLAY_PHASES.lock().unwrap() = previous;
}

#[test]
fn idle_game_tick_warmup_includes_the_existing_readiness_settle_hold() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _env = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
    let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
    let now = Instant::now();
    let name = run.names[0].clone();
    let observe = |run: &Run, tick| {
        let mut phases = run.gameplay_phases.lock().unwrap();
        phases.slots.get_mut(&name).unwrap().observe(
            PhaseRule::Idle,
            tick,
            true,
            false,
            None,
            false,
        );
    };
    observe(&run, 100);
    run.observe_readiness(1, now);
    observe(&run, 104);
    run.observe_readiness(1, now + READY_SETTLE);
    assert_eq!(run.all_ingame, Some(now));
    assert!(run
        .gameplay_phases
        .lock()
        .unwrap()
        .ready(warmup_game_ticks(run.config.warmup))
        .unwrap());
    assert_eq!(
        run.gameplay_phases.lock().unwrap().slots[&name].warmup_start_tick,
        Some(100)
    );

    run.observe_readiness(0, now + READY_SETTLE);
    observe(&run, 106);
    run.observe_readiness(1, now + READY_SETTLE);
    assert_eq!(
        run.gameplay_phases.lock().unwrap().slots[&name].warmup_start_tick,
        Some(106)
    );
}

#[test]
fn initial_thiever_phase_requires_every_bots_observed_game_ticks() {
    let rule = PhaseRule::Thiever { initial_food: 4 };
    let mut phases = phase_fleet(rule, Some(4));
    let ticks = warmup_game_ticks(Duration::from_secs(10));
    assert_eq!(ticks, 16);
    assert!(!phases.ready(ticks).unwrap());
    for tick in 101..=116 {
        phases
            .slots
            .get_mut("alice")
            .unwrap()
            .observe(rule, tick, true, true, Some(4), false);
        // Arbitrarily many client frames do not advance bob's game clock.
        for _ in 0..20 {
            phases
                .slots
                .get_mut("bob")
                .unwrap()
                .observe(rule, 100, true, true, Some(4), false);
        }
        assert!(!phases.ready(ticks).unwrap());
    }
    phases
        .slots
        .get_mut("bob")
        .unwrap()
        .observe(rule, 116, true, true, Some(4), false);
    assert!(phases.ready(ticks).unwrap());
    let mut record = serde_json::json!({"slots": [{"name": "alice"}, {"name": "bob"}]});
    phases.record(&mut record, ticks);
    assert_eq!(record["phase_gated"], true);
    for slot in record["slots"].as_array().unwrap() {
        assert_eq!(slot["gameplay_phase"]["phase"], rule.name());
        assert_eq!(slot["gameplay_phase"]["food"], 4);
        assert_eq!(slot["gameplay_phase"]["bank_open"], false);
        assert_eq!(slot["gameplay_phase"]["observed_game_tick"], 116);
        assert_eq!(slot["gameplay_phase"]["warmup_game_ticks"], 16);
    }
}

#[test]
fn thiever_first_bank_before_or_at_window_start_fails_by_name() {
    let rule = PhaseRule::Thiever { initial_food: 4 };
    for (food, bank_open) in [(Some(3), false), (Some(22), false), (Some(4), true)] {
        for tick in [105, 116] {
            let mut phases = phase_fleet(rule, Some(4));
            phases
                .slots
                .get_mut("alice")
                .unwrap()
                .observe(rule, 116, true, true, Some(4), false);
            let bob = phases.slots.get_mut("bob").unwrap();
            bob.observe(rule, tick, true, true, food, bank_open);
            // A completed bank or a later matching pack never clears history.
            bob.observe(rule, 118, true, true, Some(4), false);
            assert_eq!(
                phases.ready(16).unwrap_err(),
                format!("phase_missed:thiever_first_bank:bob:tick={tick}")
            );
        }
    }
}

#[test]
fn ordinary_thiever_also_refuses_consumed_initial_food() {
    let rule = PhaseRule::select(Workload::Active, Some("thiever"), false);
    assert_eq!(rule, PhaseRule::Thiever { initial_food: 10 });
    let mut phases = phase_fleet(rule, Some(10));
    phases
        .slots
        .get_mut("bob")
        .unwrap()
        .observe(rule, 116, true, true, Some(9), false);
    assert_eq!(
        phases.ready(16).unwrap_err(),
        "phase_missed:thiever_initial_food_changed:bob:tick=116"
    );
}

#[test]
fn idle_phase_needs_game_ticks_and_never_admits_a_script() {
    let mut phases = phase_fleet(PhaseRule::Idle, None);
    assert!(!phases.ready(2).unwrap());
    for slot in phases.slots.values_mut() {
        slot.observe(PhaseRule::Idle, 102, true, false, None, false);
    }
    assert!(phases.ready(2).unwrap());
    phases
        .slots
        .get_mut("bob")
        .unwrap()
        .observe(PhaseRule::Idle, 102, true, true, None, false);
    assert_eq!(
        phases.ready(2).unwrap_err(),
        "phase_missed:idle_script_started:bob:tick=102"
    );
}

#[test]
fn missing_phase_facts_do_not_qualify_and_manual_scenarios_are_explicitly_ungated() {
    let rule = PhaseRule::Thiever { initial_food: 4 };
    let mut phases = phase_fleet(rule, None);
    for slot in phases.slots.values_mut() {
        slot.observe(rule, 116, true, true, None, false);
    }
    assert!(!phases.ready(16).unwrap());
    for scenario in ["moss_giant_bank_start", "duel_arena", "gatherer"] {
        assert_eq!(
            PhaseRule::select(Workload::Active, Some(scenario), false),
            PhaseRule::Ungated
        );
        let mut record = serde_json::json!({"slots": [{"name": "alice"}]});
        let phases = phase_fleet(PhaseRule::Ungated, None);
        phases.record(&mut record, 17);
        assert_eq!(record["phase_gated"], false);
        assert_eq!(
            record["slots"][0]["gameplay_phase"]["phase"],
            "phase not gated"
        );
    }
}

#[test]
fn observe_start_record_and_phase_timeout_use_the_run_seam() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _env = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
    let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
    let play = crate::run_with_io(
        &crate::PlayOptions {
            host: "127.0.0.1".into(),
            transport: crate::Transport::Tcp,
            port: 43594,
            cache_dir: "/tmp".into(),
            lowmem: true,
            mainland: false,
        },
        vec![],
        |_| (None, None),
        |_, _, _| {},
    );
    {
        let mut phases = run.gameplay_phases.lock().unwrap();
        let rule = PhaseRule::Thiever { initial_food: 4 };
        phases.rule = rule;
        let slot = phases.slots.get_mut(&run.names[0]).unwrap();
        slot.observe(rule, 100, true, true, Some(4), false);
        slot.warmup_start_tick = Some(100);
        slot.observe(rule, 102, true, true, Some(4), false);
    }
    run.write_qualification(&play, "observe-start").unwrap();
    let path = run
        .vault
        .parent()
        .unwrap()
        .join("samples.qualification.jsonl");
    let record: serde_json::Value =
        serde_json::from_str(std::fs::read_to_string(path).unwrap().trim()).unwrap();
    assert_eq!(record["phase_gated"], true);
    assert_eq!(record["slots"][0]["gameplay_phase"]["food"], 4);
    {
        let mut phases = run.gameplay_phases.lock().unwrap();
        let rule = phases.rule;
        phases
            .slots
            .get_mut(&run.names[0])
            .unwrap()
            .observe(rule, 102, true, true, Some(22), true);
    }
    let error = run.write_qualification(&play, "observe-start").unwrap_err();
    assert!(
        error.starts_with("phase_missed:thiever_first_bank:"),
        "{error}"
    );
    run.gameplay_phases.lock().unwrap().rule = PhaseRule::Idle;
    run.gameplay_phases
        .lock()
        .unwrap()
        .slots
        .values_mut()
        .for_each(|slot| *slot = PhaseObservation::default());
    run.started = Instant::now()
        .checked_sub(Duration::from_secs(1801))
        .expect("instant arithmetic stays in the clock range");
    assert_eq!(
        run.poll(&play).unwrap_err(),
        "phase_not_reached:qualification_timeout"
    );
}

#[test]
fn fleet_copy_hold_blocks_memory_benchmark_in_both_loadout_modes() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _iso = script::IsolatedEnv::enter("memory-benchmark-copy-hold");
    let _env = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SUSTAIN",
        "BOT_MEMORY_SINGLE_RENDERER",
        "BOT_MEMORY_RENDER_POLICY",
    ]);
    let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
    let source = crate::external_loader::default_frozen_source();
    let local_state = crate::local_state::LocalStateService::open_process(
        crate::local_state::StateRoot::new(_iso.dir.join("state")),
    );
    let mut library = script_js::JsLibrary::with_cache(
        local_state.catalogue_references(),
        _iso.dir.join("js-cache"),
    );
    library.load(&source).unwrap();
    let lookup = source.display().to_string();
    library
        .ensure_js(script::ScriptSource::File, &lookup)
        .unwrap();
    let card = library
        .get(script::ScriptSource::File, &lookup)
        .unwrap()
        .clone();
    run.card = Some(ScriptCard {
        catalog: Some(crate::script_runtime::js_start_card(
            card.name,
            card.js,
            card.checked,
            vec![],
        )),
        bag: Arc::new(serde_json::Map::new()),
        loadouts: Arc::from(Vec::<api::loadout::Loadout>::new()),
    });
    run.scenario_name = Some("thiever".into());
    for sustain in ["0", "1"] {
        std::env::set_var("BOT_MEMORY_SUSTAIN", sustain);
        let mut play = crate::run_with_io(
            &crate::PlayOptions {
                host: "127.0.0.1".into(),
                transport: crate::Transport::Tcp,
                port: 43594,
                cache_dir: "/tmp".into(),
                lowmem: true,
                mainland: false,
            },
            vec![],
            |_| (None, None),
            |_, _, _| {},
        );
        let name = &run.names[0];
        play.attach_arm(name, crate::SlotArm::new(1, false));
        let hold = play.hold_script_starts("waiting for settings copy confirmation".into());
        for _ in 0..3 {
            run.start_script(&play, name).unwrap();
            assert_eq!(
                play.script_state(name),
                script::RunState::Idle,
                "memory Start must remain held, sustain={sustain}"
            );
        }
        drop(hold);
        run.start_script(&play, name).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while play.script_state(name) != script::RunState::Running {
            assert!(Instant::now() < deadline, "memory Start did not resume");
            play.pump_script_lifecycle(name);
            std::thread::yield_now();
        }
        assert_eq!(play.script_last_error(name), None);
    }
}
