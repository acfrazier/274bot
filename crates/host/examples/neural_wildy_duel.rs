//! Pure-Rust `Neural Alice vs. Neural Bob` Live Wilderness PvP Duel Runner
//! against a local rev-289 server (standard 600ms real-time ticks, `RLP1`/`RLP2`/`RLG1`/`RLG2`, `0` Python, `0` `unsafe`).

#[path = "neural_wildy_duel_support/cli.rs"]
mod cli;
#[path = "neural_wildy_duel_support/loaded_policy.rs"]
mod loaded_policy;
#[path = "neural_wildy_duel_support/parity.rs"]
mod parity;
#[path = "neural_wildy_duel_support/readout.rs"]
mod readout;
#[path = "neural_wildy_duel_support/slot_kit.rs"]
mod slot_kit;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use api::selected::ClientRevision;
use api::snapshot::WorldTile;
use host::lockstep_gym::MlpRng;
use script::combat::CombatTables;

use cli::{
    build_server_template, parse_cli_args, print_spectator_banner, spawn_for_round, DuelCliConfig,
    InferenceMode,
};
use loaded_policy::{DuelScenario, LoadedPolicy, PolicySlotState};
use readout::{
    extract_tick_view, format_deathmatch_tick_line, format_duel_tick_line, is_overhead_matched,
    PrevPairState, TickViewSource,
};
use slot_kit::{
    dispatch_pair_actions, observe_pair_for_scenario, provision_and_stage_deathmatch,
    provision_and_stage_duel, stat_base_lvl, stat_eff, varp_of, wait_both_next_tick,
    worn_right_hand, LiveDuelSlot, TickDispatchEnv, DEATHMATCH_ALICE_SPAWN, DEATHMATCH_BOB_SPAWN,
};

const ESCAPE_DITCH_Z: i32 = 3520;
const MIN_GENUINE_DITCH_Z: i32 = 3490;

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
    alice_max_hp: i32,
    final_bob_hp: i32,
    bob_max_hp: i32,
    alice_dmg_dealt: i32,
    bob_dmg_dealt: i32,
    alice_swaps: u32,
    alice_off_pray_swaps: u32,
    bob_swaps: u32,
    bob_off_pray_swaps: u32,
    alice_match_pct: f64,
    bob_match_pct: f64,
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
    let alice_path = cfg
        .alice_policy
        .as_deref()
        .ok_or_else(|| "--alice-policy <PATH> (or --alice-rlp) is required".to_owned())?;
    let bob_path = cfg
        .bob_policy
        .as_deref()
        .ok_or_else(|| "--bob-policy <PATH> (or --bob-rlp) is required".to_owned())?;

    let alice_policy =
        LoadedPolicy::from_file(alice_path).map_err(|e| format!("load alice policy: {e}"))?;
    let bob_policy =
        LoadedPolicy::from_file(bob_path).map_err(|e| format!("load bob policy: {e}"))?;

    if cfg.spectator_hint {
        print_spectator_banner(&cfg, &alice_policy, &bob_policy);
    }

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

fn run_live_duel_session(
    cfg: &DuelCliConfig,
    alice_policy: &LoadedPolicy,
    bob_policy: &LoadedPolicy,
) -> Result<(), String> {
    let work_dir = env::temp_dir().join(format!("rl-duel-work-{}", std::process::id()));
    let _work_guard = TempWorkGuard(work_dir.clone());
    let template = build_server_template(cfg, &work_dir)?;
    let game_data = match template.game_data() {
        Some(data) => data,
        None => api::game_data::for_revision(ClientRevision::R289)
            .map_err(|e| format!("289 game data: {e}"))?,
    };
    let tables = CombatTables::build(game_data).map_err(|e| format!("289 combat tables: {e:?}"))?;
    let world = template.world();

    println!(
        "[connect] Connecting `{}` ({}/{}, {} params) & `{}` ({}/{}, {} params) to rev-289 server ({}:{} / HTTP {}) [scenario={}]...",
        cfg.alice_name,
        alice_policy.arch_label(),
        alice_policy.format_tag(),
        alice_policy.param_count(),
        cfg.bob_name,
        bob_policy.arch_label(),
        bob_policy.format_tag(),
        bob_policy.param_count(),
        cfg.host,
        cfg.port,
        cfg.web_port,
        cfg.scenario.tag()
    );
    let mut alice =
        LiveDuelSlot::connect_and_ready(&template, &cfg.alice_name, &cfg.password, 31_001)?;
    let mut bob = LiveDuelSlot::connect_and_ready(&template, &cfg.bob_name, &cfg.password, 31_002)?;

    let mut rt = DuelRuntime {
        alice: &mut alice,
        bob: &mut bob,
        alice_policy,
        bob_policy,
        slot_a: alice_policy.new_slot_state(),
        slot_b: bob_policy.new_slot_state(),
        rng_a: MlpRng::from_seed(cfg.seed ^ 0xA11C_E001),
        rng_b: MlpRng::from_seed(cfg.seed ^ 0xB0B0_0002),
        tables: &tables,
        world: world.as_deref(),
    };
    let summaries = run_round_loop(cfg, &mut rt)?;
    print_session_summary(cfg.scenario, &summaries);
    clean_disconnect(&mut alice, &mut bob);
    Ok(())
}

fn run_round_loop(
    cfg: &DuelCliConfig,
    rt: &mut DuelRuntime<'_>,
) -> Result<Vec<DuelSummary>, String> {
    let mut summaries = Vec::new();
    let mut round = 1usize;
    while cfg.loop_forever || round <= cfg.rounds {
        let summary = execute_one_live_duel(round, cfg, rt)?;
        summaries.push(summary);
        round += 1;
    }
    Ok(summaries)
}

struct DuelRuntime<'a> {
    alice: &'a mut LiveDuelSlot,
    bob: &'a mut LiveDuelSlot,
    alice_policy: &'a LoadedPolicy,
    bob_policy: &'a LoadedPolicy,
    slot_a: PolicySlotState,
    slot_b: PolicySlotState,
    rng_a: MlpRng,
    rng_b: MlpRng,
    tables: &'a CombatTables,
    world: Option<&'a nav_planner::world::NavWorld>,
}

fn execute_one_live_duel(
    round: usize,
    cfg: &DuelCliConfig,
    rt: &mut DuelRuntime<'_>,
) -> Result<DuelSummary, String> {
    rt.slot_a.reset_state();
    rt.slot_b.reset_state();
    let cor_label = stage_round_and_print_banner(round, cfg, rt)?;

    let mut stats = RoundTelemetry::new(
        stat_eff(&rt.alice.snapshot, 3),
        stat_base_lvl(&rt.alice.snapshot, 3),
        stat_eff(&rt.bob.snapshot, 3),
        stat_base_lvl(&rt.bob.snapshot, 3),
    );
    let max_ticks = cfg.max_ticks();
    for tick in 1..=max_ticks {
        if let Some(outcome) = step_one_duel_tick(tick, cfg, rt, &mut stats)? {
            return Ok(stats.into_summary(round, cor_label, outcome, tick));
        }
    }
    let trunc_label = print_truncation_result(round, cfg, &stats);
    Ok(stats.into_summary(round, cor_label, trunc_label, max_ticks))
}

fn stage_round_and_print_banner(
    round: usize,
    cfg: &DuelCliConfig,
    rt: &mut DuelRuntime<'_>,
) -> Result<char, String> {
    match cfg.scenario {
        DuelScenario::Escape => {
            let (cor, spawn) = spawn_for_round(cfg.corridor, round);
            provision_and_stage_duel(rt.alice, rt.bob, spawn, rt.tables, rt.world)?;
            println!(
                "\n=== Round {} | Escape Corridor {} | Spawn ({}, {}) -> Ditch z<{} | Mode={} ===",
                round,
                cor,
                spawn.x,
                spawn.z,
                ESCAPE_DITCH_Z,
                cfg.mode.tag()
            );
            Ok(cor)
        }
        DuelScenario::Deathmatch => {
            provision_and_stage_deathmatch(rt.alice, rt.bob, rt.tables)?;
            println!(
                "\n=== Round {} | Pure Hybrid Deathmatch | Alice ({}, {}) vs Bob ({}, {}) | {} vs {} | Mode={} ===",
                round,
                DEATHMATCH_ALICE_SPAWN.x,
                DEATHMATCH_ALICE_SPAWN.z,
                DEATHMATCH_BOB_SPAWN.x,
                DEATHMATCH_BOB_SPAWN.z,
                rt.alice_policy.format_tag(),
                rt.bob_policy.format_tag(),
                cfg.mode.tag()
            );
            Ok('D')
        }
    }
}

fn print_truncation_result(
    round: usize,
    cfg: &DuelCliConfig,
    stats: &RoundTelemetry,
) -> &'static str {
    let max_ticks = cfg.max_ticks();
    match cfg.scenario {
        DuelScenario::Escape => {
            println!(
                "Result  | Round {} -> TRUNCATED at max_ticks={} (Alice HP={}/{}, BobDmg={}, BobSwaps={} [OffPray={}], MatchPray={:.1}%, MeanInfer={:.1} µs/tick)",
                round,
                max_ticks,
                stats.prev_alice_hp,
                stats.alice_max_hp,
                stats.bob_dmg_dealt,
                stats.bob_swaps,
                stats.bob_off_pray_swaps,
                stats.alice_match_pct(),
                stats.mean_infer_us()
            );
            "truncated"
        }
        DuelScenario::Deathmatch => {
            println!(
                "Result  | Round {} -> DRAW (TIMEOUT at {} ticks) | Alice HP={}/{} (Dmg={}, Swaps={} [OffP={}], MatchP={:.1}%) vs Bob HP={}/{} (Dmg={}, Swaps={} [OffP={}], MatchP={:.1}%) | DualInfer={:.1} µs/tick",
                round,
                max_ticks,
                stats.prev_alice_hp,
                stats.alice_max_hp,
                stats.alice_dmg_dealt,
                stats.alice_swaps,
                stats.alice_off_pray_swaps,
                stats.alice_match_pct(),
                stats.prev_bob_hp,
                stats.bob_max_hp,
                stats.bob_dmg_dealt,
                stats.bob_swaps,
                stats.bob_off_pray_swaps,
                stats.bob_match_pct(),
                stats.mean_infer_us()
            );
            "draw_timeout"
        }
    }
}

struct RoundTelemetry {
    prev_alice_hp: i32,
    alice_max_hp: i32,
    prev_bob_hp: i32,
    bob_max_hp: i32,
    prev_alice_weapon: &'static str,
    prev_bob_weapon: &'static str,
    alice_dmg_dealt: i32,
    bob_dmg_dealt: i32,
    alice_swaps: u32,
    alice_off_pray_swaps: u32,
    bob_swaps: u32,
    bob_off_pray_swaps: u32,
    alice_matched_ticks: u32,
    bob_matched_ticks: u32,
    observed_ticks: u32,
    infer_us_sum: f64,
    alice_died_latch: bool,
    bob_died_latch: bool,
}

impl RoundTelemetry {
    const fn new(a_hp: i32, a_max: i32, b_hp: i32, b_max: i32) -> Self {
        Self {
            prev_alice_hp: a_hp,
            alice_max_hp: a_max,
            prev_bob_hp: b_hp,
            bob_max_hp: b_max,
            prev_alice_weapon: "MSB",
            prev_bob_weapon: "MSB",
            alice_dmg_dealt: 0,
            bob_dmg_dealt: 0,
            alice_swaps: 0,
            alice_off_pray_swaps: 0,
            bob_swaps: 0,
            bob_off_pray_swaps: 0,
            alice_matched_ticks: 0,
            bob_matched_ticks: 0,
            observed_ticks: 0,
            infer_us_sum: 0.0,
            alice_died_latch: false,
            bob_died_latch: false,
        }
    }

    fn alice_match_pct(&self) -> f64 {
        pct_of(self.alice_matched_ticks, self.observed_ticks)
    }

    fn bob_match_pct(&self) -> f64 {
        pct_of(self.bob_matched_ticks, self.observed_ticks)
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
        let a_match = self.alice_match_pct();
        let b_match = self.bob_match_pct();
        let mean_us = self.mean_infer_us();
        DuelSummary {
            round,
            corridor,
            outcome,
            ticks,
            final_alice_hp: if matches!(outcome, "bob_ko" | "double_ko") {
                0
            } else {
                self.prev_alice_hp
            },
            alice_max_hp: self.alice_max_hp,
            final_bob_hp: if matches!(outcome, "alice_ko" | "double_ko") {
                0
            } else {
                self.prev_bob_hp
            },
            bob_max_hp: self.bob_max_hp,
            alice_dmg_dealt: self.alice_dmg_dealt,
            bob_dmg_dealt: self.bob_dmg_dealt,
            alice_swaps: self.alice_swaps,
            alice_off_pray_swaps: self.alice_off_pray_swaps,
            bob_swaps: self.bob_swaps,
            bob_off_pray_swaps: self.bob_off_pray_swaps,
            alice_match_pct: a_match,
            bob_match_pct: b_match,
            mean_infer_us: mean_us,
        }
    }
}

fn pct_of(num: u32, den: u32) -> f64 {
    if den == 0 {
        0.0
    } else {
        100.0 * f64::from(num) / f64::from(den)
    }
}

fn step_one_duel_tick(
    tick: u32,
    cfg: &DuelCliConfig,
    rt: &mut DuelRuntime<'_>,
    stats: &mut RoundTelemetry,
) -> Result<Option<&'static str>, String> {
    let (obs_a, mask_a, obs_b, mask_b) =
        observe_pair_for_scenario(rt.alice, rt.bob, cfg.scenario, rt.tables, rt.world);
    let stoch = cfg.mode == InferenceMode::Stochastic;

    let t0 = Instant::now();
    let eval_a = rt.alice_policy.eval(&obs_a, &mask_a, &mut rt.slot_a)?;
    let act_a = eval_a.select_action(stoch, &mut rt.rng_a);
    let eval_b = rt.bob_policy.eval(&obs_b, &mask_b, &mut rt.slot_b)?;
    let act_b = eval_b.select_action(stoch, &mut rt.rng_b);
    stats.infer_us_sum += Instant::now().saturating_duration_since(t0).as_secs_f64() * 1.0e6;

    let view_a = build_slot_view(rt.alice, &obs_a, eval_a.value, act_a);
    let view_b = build_slot_view(rt.bob, &obs_b, eval_b.value, act_b);
    record_tick_telemetry(cfg.scenario, &view_a, &view_b, stats);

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
    Ok(check_post_tick_terminal(
        tick,
        cfg.scenario,
        rt.alice,
        rt.bob,
        stats,
    ))
}

fn build_slot_view(
    slot: &LiveDuelSlot,
    obs: &host::lockstep_gym::Obs2196,
    value: f32,
    action: host::lockstep_gym::GymAction,
) -> readout::AgentTickView {
    let tile = slot
        .snapshot
        .tile()
        .map(|(x, z, l)| WorldTile::new(x, z, l));
    extract_tick_view(
        TickViewSource {
            obs,
            tile,
            worn_right_hand: worn_right_hand(&slot.snapshot),
            hp_eff: stat_eff(&slot.snapshot, 3),
            max_hp: stat_base_lvl(&slot.snapshot, 3),
        },
        value,
        action,
    )
}

fn record_tick_telemetry(
    scenario: DuelScenario,
    view_a: &readout::AgentTickView,
    view_b: &readout::AgentTickView,
    stats: &mut RoundTelemetry,
) {
    let next_tick = stats.observed_ticks + 1;
    let line = match scenario {
        DuelScenario::Escape => format_duel_tick_line(
            next_tick,
            view_a,
            view_b,
            stats.prev_alice_hp,
            stats.prev_bob_weapon,
        ),
        DuelScenario::Deathmatch => format_deathmatch_tick_line(
            next_tick,
            view_a,
            view_b,
            PrevPairState {
                alice_hp: stats.prev_alice_hp,
                bob_hp: stats.prev_bob_hp,
                alice_weapon: stats.prev_alice_weapon,
                bob_weapon: stats.prev_bob_weapon,
            },
        ),
    };
    println!("{line}");

    update_swap_and_match_counters(view_a, view_b, stats);
    if view_a.hp < stats.prev_alice_hp {
        stats.bob_dmg_dealt += stats.prev_alice_hp - view_a.hp;
    }
    if view_b.hp < stats.prev_bob_hp {
        stats.alice_dmg_dealt += stats.prev_bob_hp - view_b.hp;
    }
    stats.prev_alice_hp = view_a.hp;
    stats.prev_bob_hp = view_b.hp;
    stats.prev_alice_weapon = view_a.weapon_tag;
    stats.prev_bob_weapon = view_b.weapon_tag;
    stats.observed_ticks = next_tick;
}

fn update_swap_and_match_counters(
    view_a: &readout::AgentTickView,
    view_b: &readout::AgentTickView,
    stats: &mut RoundTelemetry,
) {
    if view_a.weapon_tag != stats.prev_alice_weapon {
        stats.alice_swaps += 1;
        if !is_overhead_matched(view_a.weapon_tag, view_b.overhead) {
            stats.alice_off_pray_swaps += 1;
        }
    }
    if view_b.weapon_tag != stats.prev_bob_weapon {
        stats.bob_swaps += 1;
        if !is_overhead_matched(view_b.weapon_tag, view_a.overhead) {
            stats.bob_off_pray_swaps += 1;
        }
    }
    if is_overhead_matched(view_b.weapon_tag, view_a.overhead) {
        stats.alice_matched_ticks += 1;
    }
    if is_overhead_matched(view_a.weapon_tag, view_b.overhead) {
        stats.bob_matched_ticks += 1;
    }
}

fn check_post_tick_terminal(
    tick: u32,
    scenario: DuelScenario,
    alice: &LiveDuelSlot,
    bob: &LiveDuelSlot,
    stats: &mut RoundTelemetry,
) -> Option<&'static str> {
    match scenario {
        DuelScenario::Escape => check_escape_terminal(tick, alice, stats),
        DuelScenario::Deathmatch => check_deathmatch_terminal(tick, alice, bob, stats),
    }
}

fn check_escape_terminal(
    tick: u32,
    alice: &LiveDuelSlot,
    stats: &mut RoundTelemetry,
) -> Option<&'static str> {
    let logged_out = !alice.client.ingame() || alice.client.as_raw().stream.is_none();
    let hp_now = if logged_out {
        stats.prev_alice_hp
    } else {
        stat_eff(&alice.snapshot, 3)
    };
    if !logged_out && (hp_now <= 0 || varp_of(&alice.snapshot, 219) == 1) {
        stats.alice_died_latch = true;
    }
    if stats.alice_died_latch {
        if hp_now < stats.prev_alice_hp {
            stats.bob_dmg_dealt += stats.prev_alice_hp - hp_now.max(0);
        }
        stats.prev_alice_hp = 0;
        println!(
            "Result  | BOB KO'D ALICE on Tick {:02}! (HP=0/{} | BobDmg={} | BobSwaps={} [OffPray={}] | AliceMatchPray={:.1}% | MeanInfer={:.1} µs/tick)",
            tick,
            stats.alice_max_hp,
            stats.bob_dmg_dealt,
            stats.bob_swaps,
            stats.bob_off_pray_swaps,
            stats.alice_match_pct(),
            stats.mean_infer_us()
        );
        return Some("bob_ko");
    }
    if logged_out {
        println!(
            "Result  | ALICE ESCAPED VIA CLEAN LOGOUT on Tick {:02}! (HP={}/{} | BobDmg={} | BobSwaps={} [OffPray={}] | AliceMatchPray={:.1}% | MeanInfer={:.1} µs/tick)",
            tick,
            stats.prev_alice_hp,
            stats.alice_max_hp,
            stats.bob_dmg_dealt,
            stats.bob_swaps,
            stats.bob_off_pray_swaps,
            stats.alice_match_pct(),
            stats.mean_infer_us()
        );
        return Some("escaped_logout");
    }
    if crossed_wilderness_ditch(alice) {
        stats.prev_alice_hp = hp_now;
        println!(
            "Result  | ALICE ESCAPED ACROSS WILDERNESS DITCH (z<{}) on Tick {:02}! (HP={}/{} | BobDmg={} | BobSwaps={} [OffPray={}] | AliceMatchPray={:.1}% | MeanInfer={:.1} µs/tick)",
            ESCAPE_DITCH_Z,
            tick,
            hp_now,
            stats.alice_max_hp,
            stats.bob_dmg_dealt,
            stats.bob_swaps,
            stats.bob_off_pray_swaps,
            stats.alice_match_pct(),
            stats.mean_infer_us()
        );
        return Some("escaped_ditch");
    }
    None
}

fn check_deathmatch_terminal(
    tick: u32,
    alice: &LiveDuelSlot,
    bob: &LiveDuelSlot,
    stats: &mut RoundTelemetry,
) -> Option<&'static str> {
    let a_hp = latch_slot_death(alice, stats.prev_alice_hp, &mut stats.alice_died_latch);
    let b_hp = latch_slot_death(bob, stats.prev_bob_hp, &mut stats.bob_died_latch);
    if a_hp < stats.prev_alice_hp {
        stats.bob_dmg_dealt += stats.prev_alice_hp - a_hp.max(0);
    }
    if b_hp < stats.prev_bob_hp {
        stats.alice_dmg_dealt += stats.prev_bob_hp - b_hp.max(0);
    }
    stats.prev_alice_hp = if stats.alice_died_latch { 0 } else { a_hp };
    stats.prev_bob_hp = if stats.bob_died_latch { 0 } else { b_hp };

    let outcome = match (stats.alice_died_latch, stats.bob_died_latch) {
        (true, true) => Some(("double_ko", "DOUBLE KO")),
        (false, true) => Some(("alice_ko", "ALICE KO'D BOB")),
        (true, false) => Some(("bob_ko", "BOB KO'D ALICE")),
        (false, false) => check_deathmatch_forfeit(alice, bob),
    }?;
    println!(
        "Result  | {} on Tick {:02}! | Alice HP={}/{} (Dmg={}, Swaps={} [OffP={}], MatchP={:.1}%) vs Bob HP={}/{} (Dmg={}, Swaps={} [OffP={}], MatchP={:.1}%) | DualInfer={:.1} µs/tick",
        outcome.1,
        tick,
        stats.prev_alice_hp,
        stats.alice_max_hp,
        stats.alice_dmg_dealt,
        stats.alice_swaps,
        stats.alice_off_pray_swaps,
        stats.alice_match_pct(),
        stats.prev_bob_hp,
        stats.bob_max_hp,
        stats.bob_dmg_dealt,
        stats.bob_swaps,
        stats.bob_off_pray_swaps,
        stats.bob_match_pct(),
        stats.mean_infer_us()
    );
    Some(outcome.0)
}

fn latch_slot_death(slot: &LiveDuelSlot, prev_hp: i32, latch: &mut bool) -> i32 {
    let logged_out = !slot.client.ingame() || slot.client.as_raw().stream.is_none();
    let hp_now = if logged_out {
        prev_hp
    } else {
        stat_eff(&slot.snapshot, 3)
    };
    if !logged_out && (hp_now <= 0 || varp_of(&slot.snapshot, 219) == 1) {
        *latch = true;
    }
    hp_now
}

fn check_deathmatch_forfeit(
    alice: &LiveDuelSlot,
    bob: &LiveDuelSlot,
) -> Option<(&'static str, &'static str)> {
    if crossed_wilderness_ditch(alice) {
        Some(("alice_forfeit", "BOB WON (ALICE FORFEITED ACROSS DITCH)"))
    } else if crossed_wilderness_ditch(bob) {
        Some(("bob_forfeit", "ALICE WON (BOB FORFEITED ACROSS DITCH)"))
    } else {
        None
    }
}

fn crossed_wilderness_ditch(slot: &LiveDuelSlot) -> bool {
    slot.snapshot
        .tile()
        .is_some_and(|(_, z, _)| (MIN_GENUINE_DITCH_Z..ESCAPE_DITCH_Z).contains(&z))
}

fn print_session_summary(scenario: DuelScenario, summaries: &[DuelSummary]) {
    println!(
        "\n=== PURE-RUST NEURAL WILDY DUEL SESSION SUMMARY ({} rounds, scenario={}) ===",
        summaries.len(),
        scenario.tag()
    );
    for s in summaries {
        match scenario {
            DuelScenario::Escape => println!(
                "  Round {:02} (Cor {}) | {:<14} | Ticks={:3} | EndHP={:2}/{} | BobDmg={:3} | Swaps={:2} (OffP={:2}) | MatchPray={:5.1}% | DualInfer={:.1} µs/tick",
                s.round,
                s.corridor,
                s.outcome,
                s.ticks,
                s.final_alice_hp,
                s.alice_max_hp,
                s.bob_dmg_dealt,
                s.bob_swaps,
                s.bob_off_pray_swaps,
                s.alice_match_pct,
                s.mean_infer_us
            ),
            DuelScenario::Deathmatch => println!(
                "  Round {:02} | {:<13} | Ticks={:3} | HP A={:2}/{} B={:2}/{} | Dmg A={:3} B={:3} | Swaps A={:2}(Off={:2}) B={:2}(Off={:2}) | MatchP A={:5.1}% B={:5.1}% | DualInfer={:.1} µs/tick",
                s.round,
                s.outcome,
                s.ticks,
                s.final_alice_hp,
                s.alice_max_hp,
                s.final_bob_hp,
                s.bob_max_hp,
                s.alice_dmg_dealt,
                s.bob_dmg_dealt,
                s.alice_swaps,
                s.alice_off_pray_swaps,
                s.bob_swaps,
                s.bob_off_pray_swaps,
                s.alice_match_pct,
                s.bob_match_pct,
                s.mean_infer_us
            ),
        }
    }
}

fn clean_disconnect(alice: &mut LiveDuelSlot, bob: &mut LiveDuelSlot) {
    if alice.client.ingame() || alice.client.as_raw().stream.is_some() {
        alice.client.logout();
    }
    if bob.client.ingame() || bob.client.as_raw().stream.is_some() {
        bob.client.logout();
    }
}
