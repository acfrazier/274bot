use super::*;

#[test]
fn parse_n_accepts_campaign_and_legacy_sizes() {
    for n in [1usize, 10, 11, 12, 13, 14, 15, 16, 32, 50, 128] {
        assert_eq!(parse_n(&n.to_string()).unwrap(), n);
    }
}

#[test]
fn parse_n_rejects_invalid() {
    for s in ["0", "2", "49", "51", "", "-1"] {
        assert!(parse_n(s).is_err(), "expected err for {s:?}");
    }
}

#[test]
fn raster_plan_accepts_only_exact_cpu_gpu_compositions() {
    use vault::RasterMode::{Cpu, Gpu};
    assert_eq!(
        parse_raster_plan("gpu,cpu,cpu", 3).unwrap(),
        [Gpu, Cpu, Cpu]
    );
    assert_eq!(parse_raster_plan("cpu", 1).unwrap(), [Cpu]);
    for (value, n) in [
        ("", 1),
        ("cpu", 2),
        ("cpu,gpu", 1),
        ("cpu,", 2),
        ("Cpu,gpu", 2),
        ("cpu, gpu", 2),
        ("off", 1),
    ] {
        assert!(parse_raster_plan(value, n).is_err(), "{value:?}, n={n}");
    }
}

#[test]
fn raster_composition_is_persisted_and_reported_before_warmup() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _env = clear_phase_env();
    let _plan_env = EnvGuard::clear(&["BOT_MEMORY_RASTER_PLAN"]);
    std::env::set_var("BOT_MEMORY_RASTER_PLAN", "gpu,cpu,cpu");
    let mut run = Run::prepare_unseeded(unit_config(3, Workload::Idle), "panel").unwrap();
    let dir = run.vault.parent().unwrap().to_owned();
    let state = crate::local_state::LocalStateService::open_process(
        crate::local_state::StateRoot::new(dir.join("state")),
    );
    let target = crate::profile_vault::VaultTarget::new("memory-profile", &run.vault).unwrap();
    let vault = crate::profile_vault::unlock(&state, &target, &run.pass).unwrap();
    for (name, expected) in run.names.iter().zip([
        vault::RasterMode::Gpu,
        vault::RasterMode::Cpu,
        vault::RasterMode::Cpu,
    ]) {
        assert_eq!(vault.get(name).unwrap().settings.raster, expected);
    }
    assert!(run.all_ingame.is_none());
    assert!(run.qualification_complete.is_none());
    assert!(run.observing.is_none());

    run.poll(&empty_play()).unwrap();
    let samples = std::fs::read_to_string(dir.join("samples.jsonl")).unwrap();
    let row: serde_json::Value = serde_json::from_str(samples.lines().next().unwrap()).unwrap();
    assert_eq!(row["phase"], "seed");
    assert_eq!(
        row["requested_raster_plan"],
        serde_json::json!(["gpu", "cpu", "cpu"])
    );
    assert!(
        row.get("render_heads").is_none(),
        "requested composition must not invent observed heads"
    );
    drop(run);
    drop(vault);
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();
}

fn clear_render_env() -> EnvGuard {
    EnvGuard::clear(&["BOT_MEMORY_SINGLE_RENDERER", "BOT_MEMORY_RENDER_POLICY"])
}

#[test]
fn parse_render_policy_defaults_rotating_all() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = clear_render_env();
    assert_eq!(
        parse_render_policy("panel").unwrap(),
        RenderPolicy::RotatingAll
    );
    assert_eq!(
        parse_render_policy("tui").unwrap(),
        RenderPolicy::RotatingAll
    );
}

#[test]
fn parse_render_policy_legacy_single_renderer() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = clear_render_env();
    std::env::set_var("BOT_MEMORY_SINGLE_RENDERER", "1");
    assert_eq!(
        parse_render_policy("panel").unwrap(),
        RenderPolicy::FixedOne
    );
    assert!(parse_render_policy("tui").is_err());
}

#[test]
fn parse_render_policy_explicit_modes() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = clear_render_env();
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-one");
    assert_eq!(
        parse_render_policy("panel").unwrap(),
        RenderPolicy::FocusedOne
    );
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-plus-background");
    assert_eq!(
        parse_render_policy("panel").unwrap(),
        RenderPolicy::FocusedPlusBackground
    );
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "stress50");
    assert_eq!(
        parse_render_policy("panel").unwrap(),
        RenderPolicy::Stress50
    );
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "stress50-full");
    assert_eq!(
        parse_render_policy("panel").unwrap(),
        RenderPolicy::Stress50Full
    );
    assert!(parse_render_policy("tui").is_err());
}

#[test]
fn parse_render_policy_rejects_conflict_and_unknown() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = clear_render_env();
    std::env::set_var("BOT_MEMORY_SINGLE_RENDERER", "1");
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-one");
    assert!(parse_render_policy("panel").is_err());
    std::env::remove_var("BOT_MEMORY_SINGLE_RENDERER");
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "nope");
    assert!(parse_render_policy("panel").is_err());
}

#[test]
fn prepare_reads_focused_one_policy_and_pins_focus() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SINGLE_RENDERER",
        "BOT_MEMORY_RENDER_POLICY",
    ]);
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-one");
    let run = Run::prepare(unit_config(1, Workload::Idle), "panel").expect("prepare");
    assert_eq!(run.render_policy, RenderPolicy::FocusedOne);
    assert!(!run.single_renderer);
    assert_eq!(run.focus_index(), 0);
}

#[test]
fn config_from_env_accepts_n16() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "BOT_MEMORY_N",
        "BOT_MEMORY_WORKLOAD",
        "BOT_MEMORY_WARMUP_S",
        "BOT_MEMORY_OBSERVE_S",
    ]);
    std::env::set_var("BOT_MEMORY_N", "16");
    let cfg = Config::from_env().unwrap().expect("Some");
    assert_eq!(cfg.n, 16);
}

#[test]
fn prepare_background_policy_pins_focus() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SINGLE_RENDERER",
        "BOT_MEMORY_RENDER_POLICY",
    ]);
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-plus-background");
    let run = Run::prepare(unit_config(1, Workload::Idle), "panel").expect("prepare");
    assert_eq!(run.render_policy, RenderPolicy::FocusedPlusBackground);
    assert!(!run.single_renderer);
    assert_eq!(run.focus_index(), 0);
}

#[test]
fn prepare_legacy_single_renderer_keeps_flag() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SINGLE_RENDERER",
        "BOT_MEMORY_RENDER_POLICY",
    ]);
    std::env::set_var("BOT_MEMORY_SINGLE_RENDERER", "1");
    let run = Run::prepare(unit_config(1, Workload::Idle), "panel").expect("prepare");
    assert!(run.single_renderer);
    assert_eq!(run.render_policy, RenderPolicy::FixedOne);
    assert_eq!(run.focus_index(), 0);
}

#[test]
fn prepare_tui_rejects_panel_render_policy() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SINGLE_RENDERER",
        "BOT_MEMORY_RENDER_POLICY",
    ]);
    std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-plus-background");
    let err = match Run::prepare(unit_config(1, Workload::Idle), "tui") {
        Err(e) => e,
        Ok(_) => panic!("expected panel-only error"),
    };
    assert!(
        err.contains("panel frontend"),
        "expected panel-only error, got {err}"
    );
}

#[test]
fn prepare_rejects_sustain_for_non_thiever_scenario() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SCENARIO",
        "BOT_MEMORY_SUSTAIN",
    ]);
    std::env::set_var("BOT_MEMORY_SCENARIO", "moss_giant_bank_start");
    std::env::set_var("BOT_MEMORY_SUSTAIN", "1");
    let err = match Run::prepare_unseeded(unit_config(1, Workload::Active), "tui") {
        Err(error) => error,
        Ok(_) => panic!("expected non-thiever sustain error"),
    };
    assert_eq!(
        err,
        "BOT_MEMORY_SUSTAIN=1 requires the active thiever scenario"
    );
}

#[test]
fn config_from_env_none_without_bot_memory_n() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "BOT_MEMORY_N",
        "BOT_MEMORY_WORKLOAD",
        "BOT_MEMORY_WARMUP_S",
        "BOT_MEMORY_OBSERVE_S",
    ]);
    assert_eq!(Config::from_env().unwrap(), None);
}

#[test]
fn config_from_env_rejects_invalid_n() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "BOT_MEMORY_N",
        "BOT_MEMORY_WORKLOAD",
        "BOT_MEMORY_WARMUP_S",
        "BOT_MEMORY_OBSERVE_S",
    ]);
    std::env::set_var("BOT_MEMORY_N", "2");
    assert!(Config::from_env().is_err());
}

#[test]
fn config_from_env_rejects_invalid_workload() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "BOT_MEMORY_N",
        "BOT_MEMORY_WORKLOAD",
        "BOT_MEMORY_WARMUP_S",
        "BOT_MEMORY_OBSERVE_S",
    ]);
    std::env::set_var("BOT_MEMORY_N", "1");
    std::env::set_var("BOT_MEMORY_WORKLOAD", "sprint");
    assert!(Config::from_env().is_err());
}

#[test]
fn config_from_env_rejects_zero_durations() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "BOT_MEMORY_N",
        "BOT_MEMORY_WORKLOAD",
        "BOT_MEMORY_WARMUP_S",
        "BOT_MEMORY_OBSERVE_S",
        "BOT_MEMORY_TEARDOWN_S",
    ]);
    std::env::set_var("BOT_MEMORY_N", "1");
    std::env::set_var("BOT_MEMORY_WARMUP_S", "0");
    assert!(Config::from_env().is_err());
    std::env::remove_var("BOT_MEMORY_WARMUP_S");
    std::env::set_var("BOT_MEMORY_OBSERVE_S", "0");
    assert!(Config::from_env().is_err());
    std::env::remove_var("BOT_MEMORY_OBSERVE_S");
    std::env::set_var("BOT_MEMORY_TEARDOWN_S", "0");
    assert!(Config::from_env().is_err());
}

#[test]
fn config_from_env_defaults_idle_and_durations() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _g = EnvGuard::clear(&[
        "BOT_MEMORY_N",
        "BOT_MEMORY_WORKLOAD",
        "BOT_MEMORY_WARMUP_S",
        "BOT_MEMORY_OBSERVE_S",
        "BOT_MEMORY_TEARDOWN_S",
    ]);
    std::env::set_var("BOT_MEMORY_N", "32");
    let cfg = Config::from_env().unwrap().expect("Some");
    assert_eq!(cfg.n, 32);
    assert_eq!(cfg.workload, Workload::Idle);
    assert_eq!(cfg.warmup.as_secs(), 120);
    assert_eq!(cfg.observe.as_secs(), 600);
    assert_eq!(cfg.teardown.as_secs(), 60);
}
