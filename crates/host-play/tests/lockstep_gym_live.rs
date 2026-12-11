#![cfg(all(unix, feature = "live-harness", feature = "test-support"))]

//! Live E2E proof for [`host_play::lockstep_gym`] over a real lockstep-patched Lost City 289
//! engine and two persistent headless `274bot` Rust `Client` + `GameSnapshot` slots.
//!
//! Run explicitly via `lab-run` with `LOCKSTEP_ENGINE_DIR` and `LIVE_EVIDENCE_DIR` (or `BOT_EVIDENCE_DIR`):
//! `LOCKSTEP_ENGINE_DIR=/path/to/lockstep-engine-289 LIVE_EVIDENCE_DIR=/path/to/evidence LIVE=1 BOT_CPU=1 BOT_NAV_BUILD=skip cargo test --locked -p host-play --features "live-harness test-support" --test lockstep_gym_live -- --ignored --nocapture --test-threads=1`

use std::fs::{self, File};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use host_play::lockstep_gym::{
    GymAction, LockstepGymEnv, LockstepSlotConfig, OBS_BYTE_LEN, OBS_F32_LEN, OBS_I32_LEN,
};
use host_play::{ProfileOptions, SharedClientTemplate};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const DEFAULT_GAME_PORT: u16 = 47894;
const DEFAULT_WEB_PORT: u16 = 1790;
const DEFAULT_MGMT_PORT: u16 = 10790;
const NPC_RADIUS: i32 = 64;
const DETERMINISM_TICKS: usize = 200;
const CHAOS_TICKS: usize = 37;
const THROUGHPUT_TICKS: usize = 500;
const RESET_BENCH_SAMPLES: usize = 25;

#[derive(Debug, Clone, Copy, Serialize)]
struct PortSet {
    game: u16,
    web: u16,
    mgmt: u16,
}

#[derive(Debug, Clone, Serialize)]
struct LatencyStatsMs {
    count: usize,
    min_ms: f64,
    p50_ms: f64,
    mean_ms: f64,
    p95_ms: f64,
    max_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
struct EpisodeDigest {
    seed: u64,
    ticks: usize,
    episode_obs2196_sha256: String,
    slot_final_obs2196_sha256: [String; 2],
    tick_hashes: Vec<String>,
    distinct_tick_hashes: usize,
    prayer_activations_observed: usize,
    food_consumptions_observed: usize,
    tile_moves_observed: usize,
    total_outbound_wire_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
struct DeterminismReceipt {
    seed_primary: u64,
    seed_intervening_chaos: u64,
    ticks_verified: usize,
    matched_ticks: usize,
    all_200_ticks_identical: bool,
    non_tautological_chaos_diverged: bool,
    episode_a_obs2196_sha256: String,
    episode_b_obs2196_sha256: String,
    chaos_37_obs2196_sha256: String,
    slot0_final_obs2196_sha256: String,
    slot1_final_obs2196_sha256: String,
    distinct_tick_hashes_in_episode: usize,
    prayer_activations_observed: usize,
    food_consumptions_observed: usize,
    tile_moves_observed: usize,
}

#[derive(Debug, Clone, Serialize)]
struct ThroughputReceipt {
    ticks_measured: usize,
    connected_rust_clients: usize,
    elapsed_ms: f64,
    ticks_per_sec: f64,
    agent_steps_per_sec: f64,
    tick_latency_ms: LatencyStatsMs,
    reset_wall_latency_ms: LatencyStatsMs,
    reset_engine_latency_ms: LatencyStatsMs,
}

#[derive(Debug, Clone, Serialize)]
struct LogoutRecoveryReceipt {
    logout_step_ok: bool,
    slot0_terminated: bool,
    slot1_terminated: bool,
    slot0_escape_reward: f32,
    relogin_reset_ok: bool,
    post_relogin_step_tick: u64,
}

#[derive(Debug, Clone, Serialize)]
struct LockstepGymReceipt {
    schema: &'static str,
    engine_pid: u32,
    npc_radius: i32,
    ports: PortSet,
    obs_layout: Value,
    boot_ms: f64,
    ports_free_before_boot: bool,
    ports_free_after_teardown: bool,
    determinism: DeterminismReceipt,
    logout_recovery: LogoutRecoveryReceipt,
    throughput: ThroughputReceipt,
}

struct StagedLockstepEngine {
    child: Option<Child>,
    pid: u32,
    ports: PortSet,
    runtime_dir: PathBuf,
    sock_path: PathBuf,
    stdout_log: PathBuf,
    stderr_log: PathBuf,
    boot_ms: f64,
}

impl StagedLockstepEngine {
    fn boot(source_engine_dir: &Path, evidence_dir: &Path, ports: PortSet) -> Self {
        assert_ports_free(ports, "pre-boot");
        let runtime_dir = evidence_dir.join("runtime-engine");
        stage_runtime_engine_dir(source_engine_dir, &runtime_dir, ports);

        let sock_path = std::env::temp_dir().join(format!("lg-{}.sock", std::process::id()));
        let _ = fs::remove_file(&sock_path);
        let stdout_log = evidence_dir.join("engine.stdout.log");
        let stderr_log = evidence_dir.join("engine.stderr.log");
        let out_file = File::create(&stdout_log).expect("create engine stdout log");
        let err_file = File::create(&stderr_log).expect("create engine stderr log");

        let boot_t0 = Instant::now();
        let node_bin = std::env::var("NODE_BIN").unwrap_or_else(|_| "node".to_owned());
        let child = Command::new(node_bin)
            .args(["--import", "tsx", "src/app.ts"])
            .current_dir(&runtime_dir)
            .env("LOCKSTEP_SOCK", &sock_path)
            .env("LOCKSTEP_NPC_RADIUS", NPC_RADIUS.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::from(out_file))
            .stderr(Stdio::from(err_file))
            .spawn()
            .expect("spawn lockstep Lost City 289 engine");
        let pid = child.id();

        let mut handle = Self {
            child: Some(child),
            pid,
            ports,
            runtime_dir,
            sock_path,
            stdout_log,
            stderr_log,
            boot_ms: 0.0,
        };
        handle.wait_until_ready(boot_t0);
        handle
    }

    fn wait_until_ready(&mut self, boot_t0: Instant) {
        let deadline = Instant::now() + Duration::from_secs(45);
        while Instant::now() < deadline {
            if let Some(child) = self.child.as_mut() {
                if let Some(status) = child.try_wait().expect("poll engine child") {
                    let err_tail = fs::read_to_string(&self.stderr_log).unwrap_or_default();
                    let out_tail = fs::read_to_string(&self.stdout_log).unwrap_or_default();
                    panic!(
                        "lockstep engine PID {} exited early ({status}):\nSTDOUT:\n{out_tail}\nSTDERR:\n{err_tail}",
                        self.pid
                    );
                }
            }
            if self.sock_path.exists()
                && is_port_listening(self.ports.game)
                && is_port_listening(self.ports.web)
            {
                self.boot_ms = round3(boot_t0.elapsed().as_secs_f64() * 1000.0);
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        let err_tail = fs::read_to_string(&self.stderr_log).unwrap_or_default();
        panic!(
            "timed out waiting for lockstep engine PID {} on ports {}/{}\nSTDERR:\n{err_tail}",
            self.pid, self.ports.game, self.ports.web
        );
    }

    fn shutdown_and_verify_ports_free(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_file(&self.sock_path);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if !is_port_listening(self.ports.game)
                && !is_port_listening(self.ports.web)
                && !is_port_listening(self.ports.mgmt)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_ports_free(self.ports, "post-teardown");
    }
}

impl Drop for StagedLockstepEngine {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_file(&self.sock_path);
    }
}

fn is_port_listening(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(60)).is_ok()
}

fn assert_ports_free(ports: PortSet, phase: &str) {
    for port in [ports.game, ports.web, ports.mgmt] {
        assert!(
            !is_port_listening(port),
            "[{phase}] isolated lockstep port {port} is already in use"
        );
    }
}

fn symlink_if_exists(src: &Path, dst: &Path) {
    if src.exists() {
        symlink(src, dst).expect("create runtime-engine symlink");
    }
}

fn stage_runtime_engine_dir(source_dir: &Path, runtime_dir: &Path, ports: PortSet) {
    if runtime_dir.exists() {
        fs::remove_dir_all(runtime_dir).expect("clean previous runtime-engine staging dir");
    }
    fs::create_dir_all(runtime_dir.join("data/config")).expect("create data/config");
    fs::create_dir_all(runtime_dir.join("data/players")).expect("create data/players");

    for entry in [
        "src",
        "node_modules",
        "package.json",
        "tsconfig.json",
        "tools",
        "public",
        "view",
        "prisma",
    ] {
        symlink_if_exists(&source_dir.join(entry), &runtime_dir.join(entry));
    }
    for data_entry in ["pack", "raw", "symbols"] {
        symlink_if_exists(
            &source_dir.join("data").join(data_entry),
            &runtime_dir.join("data").join(data_entry),
        );
    }
    let src_db = source_dir.join("db.sqlite");
    if src_db.exists() {
        fs::copy(&src_db, runtime_dir.join("db.sqlite")).expect("copy isolated db.sqlite");
    }
    stage_config_dir(
        &source_dir.join("data/config"),
        &runtime_dir.join("data/config"),
        ports,
    );
}

fn stage_config_dir(src_cfg: &Path, dst_cfg: &Path, ports: PortSet) {
    for entry in fs::read_dir(src_cfg).expect("read source data/config") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        if name.to_string_lossy() == "world.json" {
            continue;
        }
        symlink_if_exists(&entry.path(), &dst_cfg.join(name));
    }
    let raw_world = fs::read_to_string(src_cfg.join("world.json")).expect("read source world.json");
    let mut world: Value = serde_json::from_str(&raw_world).expect("parse source world.json");
    world["easyStartup"] = json!(false);
    world["node"]["port"] = json!(ports.game);
    world["node"]["members"] = json!(true);
    world["web"]["port"] = json!(ports.web);
    world["web"]["managementPort"] = json!(ports.mgmt);
    world["build"]["startup"] = json!(false);
    world["build"]["liveReload"] = json!(false);
    fs::write(
        dst_cfg.join("world.json"),
        serde_json::to_vec_pretty(&world).expect("serialize staged world.json"),
    )
    .expect("write staged world.json");
}

fn load_lockstep_template(
    runtime_engine_dir: &Path,
    evidence_dir: &Path,
    ports: PortSet,
) -> Arc<SharedClientTemplate> {
    let unpack_dir = evidence_dir.join("unpack-289");
    let empty_content = evidence_dir.join("empty-content");
    fs::create_dir_all(&unpack_dir).expect("create unpack-289 dir");
    fs::create_dir_all(&empty_content).expect("create empty-content dir");
    let opts = ProfileOptions {
        profile: Some("local-289".to_owned()),
        revision: Some("289".to_owned()),
        rs2b2t: false,
        host: Some("127.0.0.1".to_owned()),
        port: Some(ports.game),
        asset_host: Some("127.0.0.1".to_owned()),
        http_port: Some(ports.web),
        engine_dir: Some(runtime_engine_dir.to_path_buf()),
        cache_dir: None,
        unpack_dir: Some(unpack_dir),
        nav_pack: None,
        nav_flags: None,
        content_dir: Some(empty_content),
        vault_path: Some(evidence_dir.join("lockstep-test.274v")),
        catalog_root: None,
        world_members: None,
    };
    let selection = opts
        .resolve_preset(Some(289))
        .expect("resolve local-289 profile selection");
    selection
        .prepare_template()
        .expect("prepare SharedClientTemplate against staged lockstep 289 engine")
}

fn arena_spec() -> Value {
    let pack = json!([
        [0, "lobster", 1],
        [1, "lobster", 1],
        [2, "lobster", 1],
        [3, 3144, 1],
        [4, "4doseprayerrestore", 1],
        [5, "dragon_dagger", 1],
        [6, "maple_shortbow", 1],
        [7, "rune_scimitar", 1]
    ]);
    let worn = json!([
        [3, "rune_scimitar", 1],
        [4, "leather_body", 1],
        [13, "rune_arrow", 50]
    ]);
    json!({
        "players": [
            {
                "x": 2907,
                "z": 3293,
                "level": 0,
                "combatStats": 70,
                "prayerLevel": 43,
                "levels": { "3": 42, "5": 30 },
                "run": 1,
                "saEnergy": 1000,
                "worn": worn,
                "inv": pack
            },
            {
                "x": 2909,
                "z": 3293,
                "level": 0,
                "combatStats": 70,
                "prayerLevel": 43,
                "levels": { "3": 44, "5": 28 },
                "run": 1,
                "saEnergy": 1000,
                "worn": worn,
                "inv": pack
            }
        ]
    })
}

fn deterministic_policy_action(slot_idx: usize, tick: usize) -> GymAction {
    if tick == 0 {
        let pray = if slot_idx == 0 { 1 } else { 5 };
        return GymAction::new(0, 0, pray, 0, 5).expect("tick 0 action");
    }
    if tick == 18 {
        return GymAction::new(0, 1, 6, 0, 5).expect("eat + offensive prayer + re-attack");
    }
    if tick == 32 {
        return GymAction::new(0, 0, 0, 4, 5).expect("1-tick spec dagger + arm + attack");
    }
    if tick == 44 {
        return GymAction::new(0, 2, 0, 1, 0).expect("combo eat + switch melee primary");
    }
    if tick == 65 {
        return GymAction::new(0, 3, 0, 0, 0).expect("drink prayer restore dose");
    }
    if tick % 25 == 10 {
        let dir = 1 + (((tick / 25) + slot_idx) % 8) as u8;
        return GymAction::new(dir, 0, 0, 0, 0).expect("1-tile tactical step");
    }
    if tick % 25 == 14 {
        let npc_rank = 5 + (((tick / 25) + slot_idx) % 2) as u8;
        return GymAction::new(0, 0, 0, 0, npc_rank).expect("re-engage nearby hobgoblin");
    }
    GymAction::NOOP
}

fn chaotic_policy_action(slot_idx: usize, tick: usize) -> GymAction {
    let move_op = (((tick * 3 + slot_idx * 5) % 16) + 1) as u8;
    let consume_op = if tick % 7 == 1 { 1 } else { 0 };
    let pray_op = ((tick + slot_idx) % 6) as u8;
    let combat_op = if tick.is_multiple_of(4) {
        5 + (slot_idx as u8)
    } else {
        0
    };
    GymAction::new(move_op, consume_op, pray_op, 0, combat_op).expect("chaos action")
}

fn hash_joint_tick_obs(obs0: &[u8], obs1: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(obs0);
    hasher.update(obs1);
    hex_digest(&hasher.finalize())
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn run_policy_episode(
    env: &mut LockstepGymEnv,
    seed: u64,
    ticks: usize,
    spec: &Value,
    chaos: bool,
) -> EpisodeDigest {
    let reset_batch = env.reset(seed, Some(spec)).expect("lockstep reset");
    assert_eq!(reset_batch.observations.len(), 2);
    let mut prev_tiles = [
        reset_batch.observations[0].tile,
        reset_batch.observations[1].tile,
    ];

    let mut rolling = Sha256::new();
    rolling.update(reset_batch.observations[0].obs.as_bytes());
    rolling.update(reset_batch.observations[1].obs.as_bytes());

    let mut tick_hashes = Vec::with_capacity(ticks);
    let mut prayer_activations = 0usize;
    let mut food_consumptions = 0usize;
    let mut tile_moves = 0usize;
    let mut total_wire_bytes = 0u64;
    let mut final_slot_hashes = [String::new(), String::new()];

    for t in 0..ticks {
        let actions = if chaos {
            [chaotic_policy_action(0, t), chaotic_policy_action(1, t)]
        } else {
            [
                deterministic_policy_action(0, t),
                deterministic_policy_action(1, t),
            ]
        };
        let step = env.step(&actions).expect("lockstep step");
        total_wire_bytes += step.outbound_wire_bytes.iter().sum::<u64>();
        for (idx, rep) in step.dispatch_reports.iter().enumerate() {
            prayer_activations += usize::from(rep.pray_sent);
            food_consumptions += usize::from(rep.consume_sent);
            if step.observations[idx].tile != prev_tiles[idx] {
                tile_moves += 1;
                prev_tiles[idx] = step.observations[idx].tile;
            }
        }
        let b0 = step.observations[0].obs.as_bytes();
        let b1 = step.observations[1].obs.as_bytes();
        rolling.update(b0);
        rolling.update(b1);
        tick_hashes.push(hash_joint_tick_obs(b0, b1));
        if t + 1 == ticks {
            final_slot_hashes = [
                step.observations[0].obs.sha256_hex(),
                step.observations[1].obs.sha256_hex(),
            ];
        }
    }

    let mut unique = tick_hashes.clone();
    unique.sort();
    unique.dedup();
    EpisodeDigest {
        seed,
        ticks,
        episode_obs2196_sha256: hex_digest(&rolling.finalize()),
        slot_final_obs2196_sha256: final_slot_hashes,
        distinct_tick_hashes: unique.len(),
        tick_hashes,
        prayer_activations_observed: prayer_activations,
        food_consumptions_observed: food_consumptions,
        tile_moves_observed: tile_moves,
        total_outbound_wire_bytes: total_wire_bytes,
    }
}

fn verify_clean_logout_and_relogin_reset(
    env: &mut LockstepGymEnv,
    spec: &Value,
) -> LogoutRecoveryReceipt {
    let pre = env.reset(2026, Some(spec)).expect("pre-logout reset");
    assert!(
        pre.observations[0].action_mask[50],
        "clean logout action must be unmasked out of combat"
    );
    let logout_action = GymAction::new(0, 0, 0, 0, 15).expect("clean logout GymAction");
    let logout_batch = env
        .step(&[logout_action, GymAction::NOOP])
        .expect("clean logout step must return Ok(batch), not Err(missing outBytes)");
    assert!(logout_batch.terminated[0]);
    assert!(!logout_batch.terminated[1]);
    assert!(logout_batch.any_terminated());
    assert!(logout_batch.observations[0].logged_out);
    assert!(logout_batch.observations[0].tile.is_none());
    assert!(!logout_batch.observations[1].logged_out);
    assert!(logout_batch.observations[1].tile.is_some());
    assert!(logout_batch.rewards[0] > 0.0);

    let relog = env
        .reset(2027, Some(spec))
        .expect("reset after clean logout must re-login disconnected slot");
    assert!(!relog.observations[0].logged_out && relog.observations[0].tile.is_some());
    assert_eq!(relog.observations[0].hp_eff, 42);
    assert_eq!(relog.observations[1].hp_eff, 44);

    let resume_action = GymAction::new(1, 0, 1, 0, 0).expect("post-relogin move+pray action");
    let post_step = env
        .step(&[resume_action, GymAction::NOOP])
        .expect("step after relogin reset must succeed");
    assert_eq!(post_step.terminated, vec![false, false]);
    assert!(post_step.dispatch_reports[0].pray_sent);
    assert!(post_step.dispatch_reports[0].terminal_op_sent);

    LogoutRecoveryReceipt {
        logout_step_ok: true,
        slot0_terminated: logout_batch.terminated[0],
        slot1_terminated: logout_batch.terminated[1],
        slot0_escape_reward: logout_batch.rewards[0],
        relogin_reset_ok: true,
        post_relogin_step_tick: post_step.engine_tick,
    }
}

fn measure_throughput_and_resets(env: &mut LockstepGymEnv, spec: &Value) -> ThroughputReceipt {
    let mut reset_wall_samples = Vec::with_capacity(RESET_BENCH_SAMPLES);
    let mut reset_engine_samples = Vec::with_capacity(RESET_BENCH_SAMPLES);
    for idx in 0..RESET_BENCH_SAMPLES {
        let t0 = Instant::now();
        let batch = env
            .reset(10_000 + idx as u64, Some(spec))
            .expect("reset bench sample");
        reset_wall_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
        reset_engine_samples.push(batch.rpc.reset_ms);
    }

    let _ = env.reset(777, Some(spec)).expect("pre-throughput reset");
    let mut tick_samples = Vec::with_capacity(THROUGHPUT_TICKS);
    let bench_t0 = Instant::now();
    for t in 0..THROUGHPUT_TICKS {
        let actions = [
            deterministic_policy_action(0, t % 100),
            deterministic_policy_action(1, t % 100),
        ];
        let step_t0 = Instant::now();
        let batch = env.step(&actions).expect("throughput step");
        assert_eq!(batch.observations[0].obs.as_bytes().len(), OBS_BYTE_LEN);
        tick_samples.push(step_t0.elapsed().as_secs_f64() * 1000.0);
    }
    let elapsed_s = bench_t0.elapsed().as_secs_f64();
    let ticks_per_sec = round3(THROUGHPUT_TICKS as f64 / elapsed_s);
    let agent_steps_per_sec = round3((THROUGHPUT_TICKS * 2) as f64 / elapsed_s);

    ThroughputReceipt {
        ticks_measured: THROUGHPUT_TICKS,
        connected_rust_clients: 2,
        elapsed_ms: round3(elapsed_s * 1000.0),
        ticks_per_sec,
        agent_steps_per_sec,
        tick_latency_ms: summarize_ms(&tick_samples),
        reset_wall_latency_ms: summarize_ms(&reset_wall_samples),
        reset_engine_latency_ms: summarize_ms(&reset_engine_samples),
    }
}

fn summarize_ms(samples: &[f64]) -> LatencyStatsMs {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let count = sorted.len();
    let sum: f64 = sorted.iter().sum();
    LatencyStatsMs {
        count,
        min_ms: round3(sorted[0]),
        p50_ms: round3(percentile(&sorted, 50.0)),
        mean_ms: round3(sum / count as f64),
        p95_ms: round3(percentile(&sorted, 95.0)),
        max_ms: round3(sorted[count - 1]),
    }
}

fn percentile(sorted: &[f64], pct: f64) -> f64 {
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

fn round3(val: f64) -> f64 {
    (val * 1000.0).round() / 1000.0
}

fn read_port_env(key: &str, default_port: u16) -> u16 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(default_port)
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
}

fn resolve_paths() -> (PathBuf, PathBuf) {
    let engine_dir = non_empty_env_path("LOCKSTEP_ENGINE_DIR")
        .expect("LOCKSTEP_ENGINE_DIR must point to a lockstep-patched Lost City 289 engine");
    assert!(
        engine_dir.join("src/app.ts").exists(),
        "LOCKSTEP_ENGINE_DIR missing src/app.ts: {}",
        engine_dir.display()
    );
    let evidence_dir = non_empty_env_path("LIVE_EVIDENCE_DIR")
        .or_else(|| non_empty_env_path("BOT_EVIDENCE_DIR"))
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/lockstep-gym-evidence")
        });
    fs::create_dir_all(&evidence_dir).expect("create evidence output directory");
    (engine_dir, evidence_dir)
}

#[test]
#[ignore = "requires LOCKSTEP_ENGINE_DIR pointing at a lockstep-patched Lost City 289 checkout"]
fn lockstep_gym_live_determinism_and_throughput() {
    let (source_engine_dir, evidence_dir) = resolve_paths();
    let ports = PortSet {
        game: read_port_env("LOCKSTEP_GAME_PORT", DEFAULT_GAME_PORT),
        web: read_port_env("LOCKSTEP_WEB_PORT", DEFAULT_WEB_PORT),
        mgmt: read_port_env("LOCKSTEP_MGMT_PORT", DEFAULT_MGMT_PORT),
    };

    let mut engine = StagedLockstepEngine::boot(&source_engine_dir, &evidence_dir, ports);
    let engine_pid = engine.pid;
    let boot_ms = engine.boot_ms;

    let template = load_lockstep_template(&engine.runtime_dir, &evidence_dir, ports);
    let slot_configs = [
        LockstepSlotConfig {
            username: "lsgym1".to_owned(),
            password: "locksteppass1".to_owned(),
            uid: 10_101,
        },
        LockstepSlotConfig {
            username: "lsgym2".to_owned(),
            password: "locksteppass2".to_owned(),
            uid: 20_202,
        },
    ];

    let spec = arena_spec();
    let (ep_a, ep_chaos, ep_b, logout_recovery, throughput) = {
        let mut env = LockstepGymEnv::connect_slots(&engine.sock_path, &template, &slot_configs)
            .expect("connect 2 real Rust Client slots to lockstep engine");
        let inspect = env.state().expect("lockstep inspect RPC");
        assert_eq!(inspect.total_players, 2);

        let ep_a = run_policy_episode(&mut env, 42, DETERMINISM_TICKS, &spec, false);
        let ep_chaos = run_policy_episode(&mut env, 9999, CHAOS_TICKS, &spec, true);
        let ep_b = run_policy_episode(&mut env, 42, DETERMINISM_TICKS, &spec, false);
        let logout_recovery = verify_clean_logout_and_relogin_reset(&mut env, &spec);
        let throughput = measure_throughput_and_resets(&mut env, &spec);
        (ep_a, ep_chaos, ep_b, logout_recovery, throughput)
    };

    engine.shutdown_and_verify_ports_free();

    let matched_ticks = ep_a
        .tick_hashes
        .iter()
        .zip(ep_b.tick_hashes.iter())
        .filter(|(a, b)| a == b)
        .count();
    let chaos_diverged = ep_a.tick_hashes[..CHAOS_TICKS] != ep_chaos.tick_hashes[..];
    assert!(
        ep_a.distinct_tick_hashes >= 25,
        "expected dynamic combat/movement Obs2196 trajectory, got only {} distinct hashes",
        ep_a.distinct_tick_hashes
    );
    assert!(ep_a.prayer_activations_observed >= 2);
    assert!(ep_a.food_consumptions_observed >= 4);
    assert!(ep_a.tile_moves_observed >= 4);
    assert!(
        chaos_diverged,
        "seed=9999 chaos trajectory failed to diverge from seed=42"
    );
    assert_eq!(
        matched_ticks, DETERMINISM_TICKS,
        "expected 200/200 identical Obs2196 hashes on real Rust Client + GameSnapshot, got {matched_ticks}/{DETERMINISM_TICKS}"
    );
    assert_eq!(ep_a.episode_obs2196_sha256, ep_b.episode_obs2196_sha256);

    let receipt = LockstepGymReceipt {
        schema: "lockstep-gym-rust-live-v1",
        engine_pid,
        npc_radius: NPC_RADIUS,
        ports,
        obs_layout: json!({
            "f32_len": OBS_F32_LEN,
            "i32_len": OBS_I32_LEN,
            "byte_len": OBS_BYTE_LEN,
        }),
        boot_ms,
        ports_free_before_boot: true,
        ports_free_after_teardown: true,
        determinism: DeterminismReceipt {
            seed_primary: 42,
            seed_intervening_chaos: 9999,
            ticks_verified: DETERMINISM_TICKS,
            matched_ticks,
            all_200_ticks_identical: matched_ticks == DETERMINISM_TICKS,
            non_tautological_chaos_diverged: chaos_diverged,
            episode_a_obs2196_sha256: ep_a.episode_obs2196_sha256,
            episode_b_obs2196_sha256: ep_b.episode_obs2196_sha256,
            chaos_37_obs2196_sha256: ep_chaos.episode_obs2196_sha256,
            slot0_final_obs2196_sha256: ep_b.slot_final_obs2196_sha256[0].clone(),
            slot1_final_obs2196_sha256: ep_b.slot_final_obs2196_sha256[1].clone(),
            distinct_tick_hashes_in_episode: ep_a.distinct_tick_hashes,
            prayer_activations_observed: ep_a.prayer_activations_observed,
            food_consumptions_observed: ep_a.food_consumptions_observed,
            tile_moves_observed: ep_a.tile_moves_observed,
        },
        logout_recovery,
        throughput,
    };

    let receipt_path = evidence_dir.join("lockstep-gym-receipt.json");
    fs::write(
        &receipt_path,
        serde_json::to_vec_pretty(&receipt).expect("serialize lockstep-gym-receipt.json"),
    )
    .expect("write lockstep-gym-receipt.json");
    eprintln!(
        "[lockstep_gym_live] PASS receipt={} ticks/sec={} reset_p50_ms={} reset_p95_ms={} obs2196_sha256={}",
        receipt_path.display(),
        receipt.throughput.ticks_per_sec,
        receipt.throughput.reset_wall_latency_ms.p50_ms,
        receipt.throughput.reset_wall_latency_ms.p95_ms,
        receipt.determinism.episode_b_obs2196_sha256,
    );
}
