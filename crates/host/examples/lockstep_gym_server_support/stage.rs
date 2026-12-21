//! Isolated Lost City rev-289 engine staging, child process lifecycle, and CLI flag parsing for
//! `examples/lockstep_gym_server.rs`.

use std::env;
use std::fs::{self, File};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use host::lockstep_gym::LockstepSlotConfig;
use host::{ProfileOptions, SharedClientTemplate};
use serde::Serialize;
use serde_json::{json, Value};

const STAGE_TOP_LINKS: &[&str] = &[
    "src",
    "node_modules",
    "package.json",
    "tsconfig.json",
    "tools",
    "public",
    "view",
    "prisma",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TeamMode {
    None,
    #[serde(rename = "2v2")]
    TwoVsTwo,
    Coop,
}

impl TeamMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "none" | "1v1" | "ffa" => Ok(Self::None),
            "2v2" => Ok(Self::TwoVsTwo),
            "coop" | "4v0" | "pvm" => Ok(Self::Coop),
            other => Err(format!(
                "invalid --team-mode `{other}` (expected none, 2v2, or coop)"
            )),
        }
    }
}

#[derive(Clone, Copy, Serialize)]
pub struct ServerPorts {
    pub game: u16,
    pub web: u16,
    pub mgmt: u16,
}

pub struct ServerConfig {
    pub engine_dir: PathBuf,
    pub work_dir: PathBuf,
    pub ipc_sock: PathBuf,
    pub nav_pack: Option<PathBuf>,
    pub ports: ServerPorts,
    pub slots: usize,
    pub npc_radius: i32,
    pub obs_version: u8,
    pub team_mode: TeamMode,
}

pub struct ManagedEngine {
    child: Option<Child>,
    pub pid: u32,
    ports: ServerPorts,
    pub stage_dir: PathBuf,
    pub engine_sock: PathBuf,
}

impl ManagedEngine {
    pub fn launch(cfg: &ServerConfig) -> Result<Self, String> {
        verify_isolated_ports(cfg.ports)?;
        let stage_dir = cfg.work_dir.join("staged-289");
        prepare_engine_stage(&cfg.engine_dir, &stage_dir, cfg.ports)?;
        let pid_tag = std::process::id();
        let engine_sock = env::temp_dir().join(format!("ls289-eng-{pid_tag}.sock"));
        let _ = fs::remove_file(&engine_sock);
        let out_path = cfg.work_dir.join("lockstep_engine.stdout.log");
        let err_path = cfg.work_dir.join("lockstep_engine.stderr.log");
        let child = spawn_node_engine(
            &stage_dir,
            &engine_sock,
            cfg.npc_radius,
            &out_path,
            &err_path,
        )?;
        let pid = child.id();
        let mut managed = Self {
            child: Some(child),
            pid,
            ports: cfg.ports,
            stage_dir,
            engine_sock,
        };
        managed.await_listen(&out_path, &err_path)?;
        Ok(managed)
    }

    fn await_listen(&mut self, out_path: &Path, err_path: &Path) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(45);
        while Instant::now() < deadline {
            if let Some(proc_ref) = self.child.as_mut() {
                if let Some(code) = proc_ref.try_wait().map_err(|e| e.to_string())? {
                    let out = fs::read_to_string(out_path).unwrap_or_default();
                    let err = fs::read_to_string(err_path).unwrap_or_default();
                    return Err(format!(
                        "engine PID {} exited ({code}): {out}\n{err}",
                        self.pid
                    ));
                }
            }
            if self.engine_sock.exists() && port_open(self.ports.game) && port_open(self.ports.web)
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(35));
        }
        let err = fs::read_to_string(err_path).unwrap_or_default();
        Err(format!("engine PID {} startup timed out: {err}", self.pid))
    }

    fn stop_child(&mut self) {
        if let Some(mut proc_handle) = self.child.take() {
            let _ = proc_handle.kill();
            let _ = proc_handle.wait();
        }
        let _ = fs::remove_file(&self.engine_sock);
    }

    pub fn terminate(&mut self) -> Result<(), String> {
        self.stop_child();
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if !port_open(self.ports.game)
                && !port_open(self.ports.web)
                && !port_open(self.ports.mgmt)
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err("isolated engine ports remained bound after child teardown".to_owned())
    }
}

impl Drop for ManagedEngine {
    fn drop(&mut self) {
        self.stop_child();
    }
}

pub fn build_slot_configs(slots: usize) -> Vec<LockstepSlotConfig> {
    [
        ("alice", "gymsecret1", 11_001),
        ("bob", "gymsecret2", 22_002),
        ("carol", "gymsecret3", 33_003),
        ("dave", "gymsecret4", 44_004),
    ]
    .into_iter()
    .take(slots)
    .map(|(u, p, uid)| LockstepSlotConfig {
        username: u.to_owned(),
        password: p.to_owned(),
        uid,
    })
    .collect()
}

pub fn build_template(
    stage_dir: &Path,
    cfg: &ServerConfig,
) -> Result<Arc<SharedClientTemplate>, String> {
    let unpack = cfg.work_dir.join("unpack-289");
    let content = cfg.work_dir.join("empty-content");
    fs::create_dir_all(&unpack).map_err(|e| e.to_string())?;
    fs::create_dir_all(&content).map_err(|e| e.to_string())?;
    let opts = ProfileOptions {
        profile: Some("local-289".to_owned()),
        revision: Some("289".to_owned()),
        host: Some("127.0.0.1".to_owned()),
        port: Some(cfg.ports.game),
        asset_host: Some("127.0.0.1".to_owned()),
        http_port: Some(cfg.ports.web),
        engine_dir: Some(stage_dir.to_path_buf()),
        unpack_dir: Some(unpack),
        nav_pack: cfg.nav_pack.clone(),
        content_dir: Some(content),
        ..ProfileOptions::default()
    };
    opts.resolve_preset(Some(289))?
        .prepare_template()
        .map_err(|e| format!("prepare_template: {e}"))
}

fn verify_isolated_ports(ports: ServerPorts) -> Result<(), String> {
    if ports.game == ports.web || ports.game == ports.mgmt || ports.web == ports.mgmt {
        return Err("isolated game, web, and mgmt ports must be distinct".to_owned());
    }
    for p in [ports.game, ports.web, ports.mgmt] {
        if port_open(p) {
            return Err(format!("port {p} is already listening on 127.0.0.1"));
        }
    }
    Ok(())
}

fn port_open(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(50)).is_ok()
}

fn prepare_engine_stage(
    src_root: &Path,
    dst_root: &Path,
    ports: ServerPorts,
) -> Result<(), String> {
    if !src_root.join("src/app.ts").is_file() {
        return Err(format!(
            "LOCKSTEP_ENGINE_DIR missing src/app.ts: {}",
            src_root.display()
        ));
    }
    if dst_root.exists() {
        fs::remove_dir_all(dst_root).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(dst_root.join("data/config")).map_err(|e| e.to_string())?;
    fs::create_dir_all(dst_root.join("data/players")).map_err(|e| e.to_string())?;
    link_optional_entries(src_root, dst_root, STAGE_TOP_LINKS)?;
    link_optional_entries(
        &src_root.join("data"),
        &dst_root.join("data"),
        &["pack", "raw", "symbols"],
    )?;
    let db = src_root.join("db.sqlite");
    if db.is_file() {
        fs::copy(&db, dst_root.join("db.sqlite")).map_err(|e| e.to_string())?;
    }
    write_isolated_world_config(
        &src_root.join("data/config"),
        &dst_root.join("data/config"),
        ports,
    )
}

fn link_optional_entries(src_base: &Path, dst_base: &Path, names: &[&str]) -> Result<(), String> {
    for name in names {
        let src = src_base.join(name);
        if src.exists() {
            symlink(&src, dst_base.join(name)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn write_isolated_world_config(
    src_cfg: &Path,
    dst_cfg: &Path,
    ports: ServerPorts,
) -> Result<(), String> {
    for entry in fs::read_dir(src_cfg).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let fname = entry.file_name();
        if fname.to_string_lossy() != "world.json" {
            symlink(entry.path(), dst_cfg.join(fname)).map_err(|e| e.to_string())?;
        }
    }
    let raw = fs::read_to_string(src_cfg.join("world.json")).map_err(|e| e.to_string())?;
    let mut doc: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    doc["easyStartup"] = json!(false);
    doc["node"]["port"] = json!(ports.game);
    doc["node"]["members"] = json!(true);
    doc["web"]["port"] = json!(ports.web);
    doc["web"]["managementPort"] = json!(ports.mgmt);
    doc["build"]["startup"] = json!(false);
    doc["build"]["liveReload"] = json!(false);
    let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
    fs::write(dst_cfg.join("world.json"), bytes).map_err(|e| e.to_string())
}

fn spawn_node_engine(
    stage_dir: &Path,
    engine_sock: &Path,
    npc_radius: i32,
    out_path: &Path,
    err_path: &Path,
) -> Result<Child, String> {
    let out_file = File::create(out_path).map_err(|e| e.to_string())?;
    let err_file = File::create(err_path).map_err(|e| e.to_string())?;
    let node_bin = env::var("NODE_BIN").unwrap_or_else(|_| "node".to_owned());
    Command::new(node_bin)
        .args(["--import", "tsx", "src/app.ts"])
        .current_dir(stage_dir)
        .env("LOCKSTEP_SOCK", engine_sock)
        .env("LOCKSTEP_NPC_RADIUS", npc_radius.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file))
        .spawn()
        .map_err(|e| format!("spawn node: {e}"))
}

struct RawArgs {
    engine_dir: Option<PathBuf>,
    work_dir: Option<PathBuf>,
    ipc_sock: Option<PathBuf>,
    slots: usize,
    ports: ServerPorts,
    npc_radius: i32,
    obs_version: u8,
    team_mode: TeamMode,
}

pub fn parse_config() -> Result<ServerConfig, String> {
    let mut raw = RawArgs {
        engine_dir: env_path("LOCKSTEP_ENGINE_DIR"),
        work_dir: env_path("LOCKSTEP_WORK_DIR"),
        ipc_sock: env_path("LOCKSTEP_IPC_SOCK"),
        slots: env_num("LOCKSTEP_SLOTS", 2usize),
        ports: ServerPorts {
            game: env_num("LOCKSTEP_GAME_PORT", 47994u16),
            web: env_num("LOCKSTEP_WEB_PORT", 1890u16),
            mgmt: env_num("LOCKSTEP_MGMT_PORT", 10890u16),
        },
        npc_radius: env_num("LOCKSTEP_NPC_RADIUS", 64i32),
        obs_version: env_num("LOCKSTEP_OBS_VERSION", 2u8),
        team_mode: env::var("LOCKSTEP_TEAM_MODE")
            .ok()
            .map(|v| TeamMode::parse(&v))
            .transpose()?
            .unwrap_or(TeamMode::None),
    };
    apply_cli_overrides(&mut raw)?;
    finalize_config(raw)
}

fn apply_cli_overrides(raw: &mut RawArgs) -> Result<(), String> {
    let mut args = env::args().skip(1);
    while let Some(flag) = args.next() {
        let val = args
            .next()
            .ok_or_else(|| format!("missing value after `{flag}`"))?;
        apply_one_flag(raw, &flag, &val)?;
    }
    Ok(())
}

fn apply_port_flag(ports: &mut ServerPorts, flag: &str, val: &str) -> Result<bool, String> {
    match flag {
        "--game-port" => ports.game = val.parse().map_err(|_| "invalid --game-port")?,
        "--web-port" => ports.web = val.parse().map_err(|_| "invalid --web-port")?,
        "--mgmt-port" => ports.mgmt = val.parse().map_err(|_| "invalid --mgmt-port")?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_one_flag(raw: &mut RawArgs, flag: &str, val: &str) -> Result<(), String> {
    if apply_port_flag(&mut raw.ports, flag, val)? {
        return Ok(());
    }
    match flag {
        "--engine-dir" => raw.engine_dir = Some(PathBuf::from(val)),
        "--work-dir" => raw.work_dir = Some(PathBuf::from(val)),
        "--ipc-sock" => raw.ipc_sock = Some(PathBuf::from(val)),
        "--slots" => raw.slots = val.parse().map_err(|_| "invalid --slots".to_owned())?,
        "--npc-radius" => raw.npc_radius = val.parse().map_err(|_| "invalid --npc-radius")?,
        "--obs-version" => raw.obs_version = val.parse().map_err(|_| "invalid --obs-version")?,
        "--team-mode" => raw.team_mode = TeamMode::parse(val)?,
        _ => return Err(format!("unrecognized argument `{flag}`")),
    }
    Ok(())
}

fn finalize_config(raw: RawArgs) -> Result<ServerConfig, String> {
    if !(1..=4).contains(&raw.slots) {
        return Err(format!("slots must be 1..=4, got {}", raw.slots));
    }
    if !matches!(raw.obs_version, 2 | 3) {
        return Err(format!(
            "obs-version must be 2 or 3, got {}",
            raw.obs_version
        ));
    }
    let pid = std::process::id();
    let engine_dir = raw
        .engine_dir
        .ok_or_else(|| "LOCKSTEP_ENGINE_DIR or --engine-dir is required".to_owned())?;
    let work_dir = raw
        .work_dir
        .unwrap_or_else(|| env::temp_dir().join(format!("ls289-work-{pid}")));
    let ipc_sock = raw
        .ipc_sock
        .unwrap_or_else(|| env::temp_dir().join(format!("ls289-ipc-{pid}.sock")));
    Ok(ServerConfig {
        engine_dir,
        work_dir,
        ipc_sock,
        nav_pack: env_path("BOT_NAV_PACK"),
        ports: raw.ports,
        slots: raw.slots,
        npc_radius: raw.npc_radius,
        obs_version: raw.obs_version,
        team_mode: raw.team_mode,
    })
}

fn env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn env_num<T: std::str::FromStr>(key: &str, default: T) -> T {
    env::var(key)
        .ok()
        .and_then(|v| v.parse::<T>().ok())
        .unwrap_or(default)
}
