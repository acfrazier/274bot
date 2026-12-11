//! Pure-Rust `Neural Alice vs. Neural Bob` Live Wilderness PvP Duel Runner on Real Engine A
//! (`127.0.0.1:44594` / HTTP `1080`, standard 600ms real-time ticks, `0` Python, `0` `unsafe`).

#[path = "neural_wildy_duel_support/parity.rs"]
mod parity;
#[path = "neural_wildy_duel_support/readout.rs"]
mod readout;
#[path = "neural_wildy_duel_support/slot_kit.rs"]
mod slot_kit;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use api::interact;
use api::selected::ClientRevision;
use api::snapshot::WorldTile;
use host_play::lockstep_gym::{MlpPolicy, MlpRng, MlpScratch};
use host_play::{ProfileOptions, SharedClientTemplate};
use script::combat::CombatTables;

use readout::{extract_tick_view, format_duel_tick_line, is_overhead_matched};
use slot_kit::{
    dispatch_pair_actions, observe_pair, provision_and_stage_duel, stat_base_lvl, stat_eff,
    wait_both_next_tick, LiveDuelSlot, TickDispatchEnv,
};

const ESCAPE_DITCH_Z: i32 = 3520;
const MIN_GENUINE_DITCH_Z: i32 = 3490;
const SPECTATOR_TILE: WorldTile = WorldTile {
    x: 3128,
    z: 3555,
    level: 0,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum InferenceMode {
    Greedy,
    Stochastic,
}

#[derive(Clone, Copy)]
enum CorridorChoice {
    Fixed(char),
    Rotate,
}

struct DuelCliConfig {
    alice_rlp: Option<PathBuf>,
    bob_rlp: Option<PathBuf>,
    verify_parity: Option<PathBuf>,
    bench_iters: usize,
    host: String,
    port: u16,
    web_port: u16,
    engine_dir: Option<PathBuf>,
    nav_pack: Option<PathBuf>,
    alice_name: String,
    bob_name: String,
    password: String,
    rounds: usize,
    loop_forever: bool,
    mode: InferenceMode,
    corridor: CorridorChoice,
    max_ticks: u32,
    seed: u64,
    spectator_hint: bool,
}

struct TempWorkGuard(PathBuf);

impl Drop for TempWorkGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct DuelSummary {
    round: usize,
    corridor: char,
    outcome: &'static str,
    ticks: u32,
    final_alice_hp: i32,
    bob_dmg_dealt: i32,
    bob_swaps: u32,
    bob_off_pray_swaps: u32,
    alice_match_pct: f64,
    mean_infer_us: f64,
}

fn main() {
    if let Err(err) = run_cli() {
        eprintln!("neural_wildy_duel error: {err}");
        std::process::exit(1);
    }
}

fn run_cli() -> Result<(), String> {
    let cfg = parse_cli_args()?;
    if cfg.spectator_hint {
        print_spectator_banner(&cfg);
    }
    let alice_path = cfg
        .alice_rlp
        .as_deref()
        .ok_or_else(|| "--alice-rlp <PATH> is required".to_owned())?;
    let bob_path = cfg
        .bob_rlp
        .as_deref()
        .ok_or_else(|| "--bob-rlp <PATH> is required".to_owned())?;

    let alice_policy =
        MlpPolicy::from_file(alice_path).map_err(|e| format!("load alice RLP: {e}"))?;
    let bob_policy = MlpPolicy::from_file(bob_path).map_err(|e| format!("load bob RLP: {e}"))?;

    if let Some(golden_path) = cfg.verify_parity.as_deref() {
        let report = parity::verify_golden_parity_and_bench(
            &alice_policy,
            &bob_policy,
            golden_path,
            cfg.bench_iters,
        )?;
        let pretty = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        println!("{pretty}");
        return Ok(());
    }

    run_live_duel_session(&cfg, &alice_policy, &bob_policy)
}

fn print_spectator_banner(cfg: &DuelCliConfig) {
    let tele = interact::tele_args(SPECTATOR_TILE.level, SPECTATOR_TILE.x, SPECTATOR_TILE.z);
    println!("================================================================================");
    println!(
        " 3D LIVE SPECTATOR HINT (`panel-play` on {}:{})",
        cfg.host, cfg.port
    );
    println!(
        " Stand at Edgeville Wilderness ({}, {}, {}) -> send `::{}` in Debug/Chat!",
        SPECTATOR_TILE.x, SPECTATOR_TILE.z, SPECTATOR_TILE.level, tele
    );
    println!(
        " Watch `{}` (Lvl 81 Prey) vs `{}` (Lvl 81 Hybrid PKer) live in 3D!",
        cfg.alice_name, cfg.bob_name
    );
    println!("================================================================================");
}

fn run_live_duel_session(
    cfg: &DuelCliConfig,
    alice_policy: &MlpPolicy,
    bob_policy: &MlpPolicy,
) -> Result<(), String> {
    let work_dir = env::temp_dir().join(format!("rl-duel-work-{}", std::process::id()));
    let _work_guard = TempWorkGuard(work_dir.clone());
    let template = build_engine_a_template(cfg, &work_dir)?;
    let game_data = match template.game_data() {
        Some(data) => data,
        None => api::game_data::for_revision(ClientRevision::R289)
            .map_err(|e| format!("289 game data: {e}"))?,
    };
    let tables = CombatTables::build(game_data).map_err(|e| format!("289 combat tables: {e:?}"))?;
    let world = template.world();

    println!(
        "[connect] Connecting `{}` & `{}` to Engine A ({}:{} / HTTP {})...",
        cfg.alice_name, cfg.bob_name, cfg.host, cfg.port, cfg.web_port
    );
    let mut alice =
        LiveDuelSlot::connect_and_ready(&template, &cfg.alice_name, &cfg.password, 31_001)?;
    let mut bob = LiveDuelSlot::connect_and_ready(&template, &cfg.bob_name, &cfg.password, 31_002)?;

    let mut summaries = Vec::new();
    let mut round = 1usize;
    let mut rng_a = MlpRng::from_seed(cfg.seed ^ 0xA11C_E001);
    let mut rng_b = MlpRng::from_seed(cfg.seed ^ 0xB0B0_0002);

    while cfg.loop_forever || round <= cfg.rounds {
        let (cor_label, spawn_tile) = spawn_for_round(cfg.corridor, round);
        let summary = execute_one_live_duel(
            round,
            cor_label,
            spawn_tile,
            cfg,
            &mut DuelRuntime {
                alice: &mut alice,
                bob: &mut bob,
                alice_policy,
                bob_policy,
                rng_a: &mut rng_a,
                rng_b: &mut rng_b,
                tables: &tables,
                world: world.as_deref(),
            },
        )?;
        summaries.push(summary);
        round += 1;
    }

    print_session_summary(&summaries);
    clean_disconnect(&mut alice, &mut bob);
    Ok(())
}

struct DuelRuntime<'a> {
    alice: &'a mut LiveDuelSlot,
    bob: &'a mut LiveDuelSlot,
    alice_policy: &'a MlpPolicy,
    bob_policy: &'a MlpPolicy,
    rng_a: &'a mut MlpRng,
    rng_b: &'a mut MlpRng,
    tables: &'a CombatTables,
    world: Option<&'a nav_planner::world::NavWorld>,
}

fn execute_one_live_duel(
    round: usize,
    corridor: char,
    spawn_tile: WorldTile,
    cfg: &DuelCliConfig,
    rt: &mut DuelRuntime<'_>,
) -> Result<DuelSummary, String> {
    provision_and_stage_duel(rt.alice, rt.bob, spawn_tile, rt.tables, rt.world)?;
    let mut scratch_a = MlpScratch::new(rt.alice_policy.hidden_dim());
    let mut scratch_b = MlpScratch::new(rt.bob_policy.hidden_dim());
    let mode_tag = if cfg.mode == InferenceMode::Stochastic {
        "stochastic"
    } else {
        "greedy"
    };
    println!(
        "\n=== Round {} | Corridor {} | Spawn ({}, {}) -> Ditch z<{} | Mode={} ===",
        round, corridor, spawn_tile.x, spawn_tile.z, ESCAPE_DITCH_Z, mode_tag
    );

    let mut stats = RoundTelemetry::new(stat_eff(&rt.alice.snapshot, 3));
    for tick in 1..=cfg.max_ticks {
        if let Some(outcome) =
            step_one_duel_tick(tick, cfg, rt, &mut scratch_a, &mut scratch_b, &mut stats)?
        {
            return Ok(stats.into_summary(round, corridor, outcome, tick));
        }
    }
    println!(
        "Result  | Round {} -> TRUNCATED at max_ticks={} (Alice HP={}/68, BobDmg={}, BobSwaps={} [OffPray={}], MatchPray={:.1}%, MeanInfer={:.1} µs/tick)",
        round,
        cfg.max_ticks,
        stats.prev_alice_hp,
        stats.bob_dmg_dealt,
        stats.bob_swaps,
        stats.bob_off_pray_swaps,
        stats.match_pct(),
        stats.mean_infer_us()
    );
    Ok(stats.into_summary(round, corridor, "truncated", cfg.max_ticks))
}

struct RoundTelemetry {
    prev_alice_hp: i32,
    prev_bob_weapon: &'static str,
    bob_dmg_dealt: i32,
    bob_swaps: u32,
    bob_off_pray_swaps: u32,
    matched_ticks: u32,
    observed_ticks: u32,
    infer_us_sum: f64,
    alice_died_latch: bool,
}

impl RoundTelemetry {
    const fn new(start_hp: i32) -> Self {
        Self {
            prev_alice_hp: start_hp,
            prev_bob_weapon: "MSB",
            bob_dmg_dealt: 0,
            bob_swaps: 0,
            bob_off_pray_swaps: 0,
            matched_ticks: 0,
            observed_ticks: 0,
            infer_us_sum: 0.0,
            alice_died_latch: false,
        }
    }

    fn match_pct(&self) -> f64 {
        if self.observed_ticks == 0 {
            0.0
        } else {
            100.0 * f64::from(self.matched_ticks) / f64::from(self.observed_ticks)
        }
    }

    fn mean_infer_us(&self) -> f64 {
        if self.observed_ticks == 0 {
            0.0
        } else {
            self.infer_us_sum / f64::from(self.observed_ticks)
        }
    }

    fn into_summary(
        self,
        round: usize,
        corridor: char,
        outcome: &'static str,
        ticks: u32,
    ) -> DuelSummary {
        DuelSummary {
            round,
            corridor,
            outcome,
            ticks,
            final_alice_hp: if outcome == "bob_ko" {
                0
            } else {
                self.prev_alice_hp
            },
            bob_dmg_dealt: self.bob_dmg_dealt,
            bob_swaps: self.bob_swaps,
            bob_off_pray_swaps: self.bob_off_pray_swaps,
            alice_match_pct: self.match_pct(),
            mean_infer_us: self.mean_infer_us(),
        }
    }
}

fn step_one_duel_tick(
    tick: u32,
    cfg: &DuelCliConfig,
    rt: &mut DuelRuntime<'_>,
    scratch_a: &mut MlpScratch,
    scratch_b: &mut MlpScratch,
    stats: &mut RoundTelemetry,
) -> Result<Option<&'static str>, String> {
    let (obs_a, mask_a, obs_b, mask_b) = observe_pair(rt.alice, rt.bob, rt.tables, rt.world);
    let stoch = cfg.mode == InferenceMode::Stochastic;

    let t0 = Instant::now();
    let eval_a = rt.alice_policy.eval(&obs_a, &mask_a, scratch_a);
    let act_a = eval_a.select_action(stoch, rt.rng_a);
    let eval_b = rt.bob_policy.eval(&obs_b, &mask_b, scratch_b);
    let act_b = eval_b.select_action(stoch, rt.rng_b);
    stats.infer_us_sum += Instant::now().saturating_duration_since(t0).as_secs_f64() * 1.0e6;

    let view_a = extract_tick_view(
        &obs_a,
        rt.alice
            .snapshot
            .tile()
            .map(|(x, z, l)| WorldTile::new(x, z, l)),
        stat_eff(&rt.alice.snapshot, 3),
        stat_base_lvl(&rt.alice.snapshot, 3),
        eval_a.value,
        act_a,
    );
    let view_b = extract_tick_view(
        &obs_b,
        rt.bob
            .snapshot
            .tile()
            .map(|(x, z, l)| WorldTile::new(x, z, l)),
        stat_eff(&rt.bob.snapshot, 3),
        stat_base_lvl(&rt.bob.snapshot, 3),
        eval_b.value,
        act_b,
    );
    record_tick_telemetry(&view_a, &view_b, stats);

    dispatch_pair_actions(
        rt.alice,
        rt.bob,
        [act_a, act_b],
        TickDispatchEnv {
            ep_tick: tick as u16,
            tables: rt.tables,
            world: rt.world,
        },
    )?;
    wait_both_next_tick(rt.alice, rt.bob, rt.tables)?;
    Ok(check_post_tick_terminal(tick, rt.alice, stats))
}

fn record_tick_telemetry(
    view_a: &readout::AgentTickView,
    view_b: &readout::AgentTickView,
    stats: &mut RoundTelemetry,
) {
    let line = format_duel_tick_line(
        stats.observed_ticks + 1,
        view_a,
        view_b,
        stats.prev_alice_hp,
        stats.prev_bob_weapon,
    );
    println!("{line}");
    if view_b.weapon_tag != stats.prev_bob_weapon {
        stats.bob_swaps += 1;
        if !is_overhead_matched(view_b.weapon_tag, view_a.overhead) {
            stats.bob_off_pray_swaps += 1;
        }
    }
    if is_overhead_matched(view_b.weapon_tag, view_a.overhead) {
        stats.matched_ticks += 1;
    }
    if view_a.hp < stats.prev_alice_hp {
        stats.bob_dmg_dealt += stats.prev_alice_hp - view_a.hp;
    }
    stats.prev_alice_hp = view_a.hp;
    stats.prev_bob_weapon = view_b.weapon_tag;
    stats.observed_ticks += 1;
}

fn check_post_tick_terminal(
    tick: u32,
    alice: &LiveDuelSlot,
    stats: &mut RoundTelemetry,
) -> Option<&'static str> {
    let logged_out = !alice.client.ingame || alice.client.stream.is_none();
    let hp_now = if logged_out {
        stats.prev_alice_hp
    } else {
        stat_eff(&alice.snapshot, 3)
    };
    let death_varp = alice
        .snapshot
        .varps()
        .iter()
        .find(|v| v.index == 219)
        .map_or(0, |v| v.value);
    if !logged_out && (hp_now <= 0 || death_varp == 1) {
        stats.alice_died_latch = true;
    }
    if stats.alice_died_latch {
        if hp_now < stats.prev_alice_hp {
            stats.bob_dmg_dealt += stats.prev_alice_hp - hp_now.max(0);
        }
        stats.prev_alice_hp = 0;
        println!(
            "Result  | BOB KO'D ALICE on Tick {:02}! (HP=0/68 | BobDmg={} | BobSwaps={} [OffPray={}] | AliceMatchPray={:.1}% | MeanInfer={:.1} µs/tick)",
            tick,
            stats.bob_dmg_dealt,
            stats.bob_swaps,
            stats.bob_off_pray_swaps,
            stats.match_pct(),
            stats.mean_infer_us()
        );
        return Some("bob_ko");
    }
    if logged_out {
        println!(
            "Result  | ALICE ESCAPED VIA CLEAN LOGOUT on Tick {:02}! (HP={}/68 | BobDmg={} | BobSwaps={} [OffPray={}] | AliceMatchPray={:.1}% | MeanInfer={:.1} µs/tick)",
            tick,
            stats.prev_alice_hp,
            stats.bob_dmg_dealt,
            stats.bob_swaps,
            stats.bob_off_pray_swaps,
            stats.match_pct(),
            stats.mean_infer_us()
        );
        return Some("escaped_logout");
    }
    let crossed_ditch = alice
        .snapshot
        .tile()
        .is_some_and(|(_, z, _)| (MIN_GENUINE_DITCH_Z..ESCAPE_DITCH_Z).contains(&z));
    if crossed_ditch {
        stats.prev_alice_hp = hp_now;
        println!(
            "Result  | ALICE ESCAPED ACROSS WILDERNESS DITCH (z<{}) on Tick {:02}! (HP={}/68 | BobDmg={} | BobSwaps={} [OffPray={}] | AliceMatchPray={:.1}% | MeanInfer={:.1} µs/tick)",
            ESCAPE_DITCH_Z,
            tick,
            hp_now,
            stats.bob_dmg_dealt,
            stats.bob_swaps,
            stats.bob_off_pray_swaps,
            stats.match_pct(),
            stats.mean_infer_us()
        );
        return Some("escaped_ditch");
    }
    None
}

fn print_session_summary(summaries: &[DuelSummary]) {
    println!(
        "\n=== PURE-RUST NEURAL WILDY DUEL SESSION SUMMARY ({} rounds) ===",
        summaries.len()
    );
    for s in summaries {
        println!(
            "  Round {:02} (Cor {}) | {:<14} | Ticks={:2} | EndHP={:2}/68 | BobDmg={:3} | Swaps={:2} (OffP={:2}) | MatchPray={:5.1}% | DualInfer={:.1} µs/tick",
            s.round,
            s.corridor,
            s.outcome,
            s.ticks,
            s.final_alice_hp,
            s.bob_dmg_dealt,
            s.bob_swaps,
            s.bob_off_pray_swaps,
            s.alice_match_pct,
            s.mean_infer_us
        );
    }
}

fn clean_disconnect(alice: &mut LiveDuelSlot, bob: &mut LiveDuelSlot) {
    if alice.client.ingame || alice.client.stream.is_some() {
        alice.client.logout();
    }
    if bob.client.ingame || bob.client.stream.is_some() {
        bob.client.logout();
    }
}

fn spawn_for_round(choice: CorridorChoice, round: usize) -> (char, WorldTile) {
    let cor = match choice {
        CorridorChoice::Fixed(c) => c,
        CorridorChoice::Rotate => ['A', 'B', 'C'][(round - 1) % 3],
    };
    let tile = match cor {
        'B' => WorldTile::new(3076, 3562, 0),
        'C' => WorldTile::new(3218, 3562, 0),
        _ => WorldTile::new(3128, 3562, 0),
    };
    (cor, tile)
}

fn build_engine_a_template(
    cfg: &DuelCliConfig,
    work_dir: &Path,
) -> Result<Arc<SharedClientTemplate>, String> {
    let unpack = work_dir.join("unpack-289");
    let content = work_dir.join("empty-content");
    fs::create_dir_all(&unpack).map_err(|e| e.to_string())?;
    fs::create_dir_all(&content).map_err(|e| e.to_string())?;
    let opts = ProfileOptions {
        profile: Some("local-289".to_owned()),
        revision: Some("289".to_owned()),
        host: Some(cfg.host.clone()),
        port: Some(cfg.port),
        asset_host: Some(cfg.host.clone()),
        http_port: Some(cfg.web_port),
        engine_dir: cfg.engine_dir.clone(),
        unpack_dir: Some(unpack),
        nav_pack: cfg.nav_pack.clone(),
        content_dir: Some(content),
        ..ProfileOptions::default()
    };
    opts.resolve_preset(Some(289))?
        .prepare_template()
        .map_err(|e| format!("prepare_template: {e}"))
}

fn parse_cli_args() -> Result<DuelCliConfig, String> {
    let mut cfg = DuelCliConfig {
        alice_rlp: None,
        bob_rlp: None,
        verify_parity: None,
        bench_iters: 2000,
        host: "127.0.0.1".to_owned(),
        port: 44594,
        web_port: 1080,
        engine_dir: first_env_path(&[
            "ENGINE_A_DIR",
            "WORLD_ENGINE_DIR",
            "BOT_ENGINE_DIR",
            "ENGINE_DIR",
        ]),
        nav_pack: first_env_path(&["BOT_NAV_PACK", "WORLD_NAV_PACK", "NAV_PACK"]),
        alice_name: "rlalice01".to_owned(),
        bob_name: "rlbob01".to_owned(),
        password: "rlduelpass1".to_owned(),
        rounds: 3,
        loop_forever: false,
        mode: InferenceMode::Greedy,
        corridor: CorridorChoice::Fixed('A'),
        max_ticks: 90,
        seed: 2026_1211,
        spectator_hint: false,
    };
    let mut args = env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--loop" => cfg.loop_forever = true,
            "--spectator-hint" => cfg.spectator_hint = true,
            _ => {
                let val = args
                    .next()
                    .ok_or_else(|| format!("missing value after `{flag}`"))?;
                apply_cli_kv(&mut cfg, &flag, &val)?;
            }
        }
    }
    Ok(cfg)
}

fn apply_cli_kv(cfg: &mut DuelCliConfig, flag: &str, val: &str) -> Result<(), String> {
    if apply_endpoint_or_asset_flag(cfg, flag, val)? {
        return Ok(());
    }
    apply_duel_tuning_flag(cfg, flag, val)
}

fn apply_endpoint_or_asset_flag(
    cfg: &mut DuelCliConfig,
    flag: &str,
    val: &str,
) -> Result<bool, String> {
    match flag {
        "--alice-rlp" => cfg.alice_rlp = Some(PathBuf::from(val)),
        "--bob-rlp" => cfg.bob_rlp = Some(PathBuf::from(val)),
        "--verify-parity" => cfg.verify_parity = Some(PathBuf::from(val)),
        "--host" => val.clone_into(&mut cfg.host),
        "--port" => cfg.port = parse_num(flag, val)?,
        "--web-port" => cfg.web_port = parse_num(flag, val)?,
        "--engine-dir" => cfg.engine_dir = Some(PathBuf::from(val)),
        "--nav-pack" => cfg.nav_pack = Some(PathBuf::from(val)),
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_duel_tuning_flag(cfg: &mut DuelCliConfig, flag: &str, val: &str) -> Result<(), String> {
    match flag {
        "--bench-iters" => cfg.bench_iters = parse_num(flag, val)?,
        "--alice-name" => val.clone_into(&mut cfg.alice_name),
        "--bob-name" => val.clone_into(&mut cfg.bob_name),
        "--rounds" => cfg.rounds = parse_num(flag, val)?,
        "--max-ticks" => cfg.max_ticks = parse_num(flag, val)?,
        "--seed" => cfg.seed = parse_num(flag, val)?,
        "--mode" => cfg.mode = parse_mode(val)?,
        "--corridor" => cfg.corridor = parse_corridor(val)?,
        _ => return Err(format!("unrecognized CLI flag `{flag}`")),
    }
    Ok(())
}

fn parse_mode(val: &str) -> Result<InferenceMode, String> {
    match val {
        "greedy" => Ok(InferenceMode::Greedy),
        "stochastic" => Ok(InferenceMode::Stochastic),
        _ => Err(format!(
            "invalid --mode `{val}` (expected `greedy` or `stochastic`)"
        )),
    }
}

fn parse_corridor(val: &str) -> Result<CorridorChoice, String> {
    match val {
        "A" | "a" => Ok(CorridorChoice::Fixed('A')),
        "B" | "b" => Ok(CorridorChoice::Fixed('B')),
        "C" | "c" => Ok(CorridorChoice::Fixed('C')),
        "rotate" => Ok(CorridorChoice::Rotate),
        _ => Err(format!(
            "invalid --corridor `{val}` (expected A, B, C, or rotate)"
        )),
    }
}

fn parse_num<T: std::str::FromStr>(flag: &str, val: &str) -> Result<T, String> {
    val.parse::<T>()
        .map_err(|_| format!("invalid numeric value `{val}` for `{flag}`"))
}

fn first_env_path(keys: &[&str]) -> Option<PathBuf> {
    for &key in keys {
        if let Some(os_val) = env::var_os(key).filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(os_val));
        }
    }
    None
}
