//! CLI argument parser, spectator banner, corridor selector, and server template builder for
//! `neural_wildy_duel`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use api::interact;
use api::snapshot::WorldTile;
use host_play::{ProfileOptions, SharedClientTemplate};

use super::loaded_policy::{DuelScenario, LoadedPolicy};

const SPECTATOR_TILE: WorldTile = WorldTile {
    x: 3128,
    z: 3555,
    level: 0,
};

/// Policy action selection strategy (`greedy` argmax vs `stochastic` categorical sample).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InferenceMode {
    /// Deterministic per-head argmax.
    Greedy,
    /// Categorical sampling via deterministic `MlpRng`.
    Stochastic,
}

impl InferenceMode {
    /// Lowercase CLI tag.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Greedy => "greedy",
            Self::Stochastic => "stochastic",
        }
    }
}

/// Escape corridor choice (`A`, `B`, `C`, or round-robin `rotate`).
#[derive(Clone, Copy)]
pub enum CorridorChoice {
    /// Pin to corridor `'A'`, `'B'`, or `'C'`.
    Fixed(char),
    /// Rotate `'A' -> 'B' -> 'C'` across rounds.
    Rotate,
}

/// Parsed CLI configuration for `neural_wildy_duel`.
pub struct DuelCliConfig {
    /// Path to Alice `.rlp` or `.rlg` policy file.
    pub alice_policy: Option<PathBuf>,
    /// Path to Bob `.rlp` or `.rlg` policy file.
    pub bob_policy: Option<PathBuf>,
    /// Selected duel scenario (`escape` or `deathmatch`).
    pub scenario: DuelScenario,
    /// Optional golden parity JSON path (`golden_parity.json` or `golden_gru_parity.json`).
    pub verify_parity: Option<PathBuf>,
    /// Iteration count for `--verify-parity` microsecond benchmark.
    pub bench_iters: usize,
    /// Target rev-289 server host.
    pub host: String,
    /// Target rev-289 game TCP port.
    pub port: u16,
    /// Target rev-289 HTTP cache port.
    pub web_port: u16,
    /// Optional local engine root directory.
    pub engine_dir: Option<PathBuf>,
    /// Optional navigation pack path.
    pub nav_pack: Option<PathBuf>,
    /// Account username for Alice.
    pub alice_name: String,
    /// Account username for Bob.
    pub bob_name: String,
    /// Shared password for Alice and Bob.
    pub password: String,
    /// Number of rounds to execute when `--loop` is not set.
    pub rounds: usize,
    /// Run duel rounds indefinitely until interrupted.
    pub loop_forever: bool,
    /// Action sampling mode (`greedy` or `stochastic`).
    pub mode: InferenceMode,
    /// Escape corridor selection.
    pub corridor: CorridorChoice,
    /// Explicit `--max-ticks` override, if provided.
    pub max_ticks_override: Option<u32>,
    /// PRNG seed for stochastic sampling.
    pub seed: u64,
    /// Print 3D `panel-play` live spectator teleport banner.
    pub spectator_hint: bool,
}

impl DuelCliConfig {
    /// Effective episode tick limit.
    pub const fn max_ticks(&self) -> u32 {
        match self.max_ticks_override {
            Some(v) => v,
            None => self.scenario.default_max_ticks(),
        }
    }
}

/// Print the 3D `panel-play` live spectator teleport instructions.
pub fn print_spectator_banner(
    cfg: &DuelCliConfig,
    alice_pol: &LoadedPolicy,
    bob_pol: &LoadedPolicy,
) {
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
    match cfg.scenario {
        DuelScenario::Escape => println!(
            " Watch `{}` (Lvl 81 Prey {}) vs `{}` (Lvl 81 Hybrid PKer {}) live in 3D!",
            cfg.alice_name,
            alice_pol.arch_label(),
            cfg.bob_name,
            bob_pol.arch_label()
        ),
        DuelScenario::Deathmatch => println!(
            " Watch `{}` (Lvl 81 Pure Hybrid {}) vs `{}` (Lvl 81 Pure Hybrid {}) live in 3D!",
            cfg.alice_name,
            alice_pol.arch_label(),
            cfg.bob_name,
            bob_pol.arch_label()
        ),
    }
    println!("================================================================================");
}

/// Choose corridor label and spawn tile for an `escape` round.
pub fn spawn_for_round(choice: CorridorChoice, round: usize) -> (char, WorldTile) {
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

/// Prepare a rev-289 [`SharedClientTemplate`] pointing at `cfg.host:cfg.port`.
pub fn build_server_template(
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

/// Parse CLI flags from `std::env::args()`.
pub fn parse_cli_args() -> Result<DuelCliConfig, String> {
    let mut cfg = DuelCliConfig {
        alice_policy: None,
        bob_policy: None,
        scenario: DuelScenario::Escape,
        verify_parity: None,
        bench_iters: 2000,
        host: "127.0.0.1".to_owned(),
        port: 43594,
        web_port: 80,
        engine_dir: first_env_path(&["ENGINE_DIR"]),
        nav_pack: first_env_path(&["NAV_PACK", "BOT_NAV_PACK"]),
        alice_name: "alice".to_owned(),
        bob_name: "bob".to_owned(),
        password: "rlduelpass1".to_owned(),
        rounds: 3,
        loop_forever: false,
        mode: InferenceMode::Greedy,
        corridor: CorridorChoice::Fixed('A'),
        max_ticks_override: None,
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
        "--alice-rlp" | "--alice-policy" => cfg.alice_policy = Some(PathBuf::from(val)),
        "--bob-rlp" | "--bob-policy" => cfg.bob_policy = Some(PathBuf::from(val)),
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
        "--scenario" => cfg.scenario = parse_scenario(val)?,
        "--bench-iters" => cfg.bench_iters = parse_num(flag, val)?,
        "--alice-name" => val.clone_into(&mut cfg.alice_name),
        "--bob-name" => val.clone_into(&mut cfg.bob_name),
        "--rounds" => cfg.rounds = parse_num(flag, val)?,
        "--max-ticks" => cfg.max_ticks_override = Some(parse_num(flag, val)?),
        "--seed" => cfg.seed = parse_num(flag, val)?,
        "--mode" => cfg.mode = parse_mode(val)?,
        "--corridor" => cfg.corridor = parse_corridor(val)?,
        _ => return Err(format!("unrecognized CLI flag `{flag}`")),
    }
    Ok(())
}

fn parse_scenario(val: &str) -> Result<DuelScenario, String> {
    match val {
        "escape" => Ok(DuelScenario::Escape),
        "deathmatch" => Ok(DuelScenario::Deathmatch),
        _ => Err(format!(
            "invalid --scenario `{val}` (expected `escape` or `deathmatch`)"
        )),
    }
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
