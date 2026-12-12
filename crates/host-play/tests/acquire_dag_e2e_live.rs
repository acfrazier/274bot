//! Live end-to-end self-sufficient recipe-DAG qualification suite on 289.
//!
//! Exercises `Provisioner` (`MustHave` -> `SourceSet::SELF_SUFFICIENT`),
//! `acquire::plan::plan` -> `dag::plan_dag`, and `AcquireRun` -> `DagExecutor`
//! against stock 289 Engine A across four real-world scenarios:
//! 1. `acquire_dag_e2e_iron_bar_chance_resilience`
//! 2. `acquire_dag_e2e_dragon_slayer_nails_and_woodplanks`
//! 3. `acquire_dag_e2e_yew_shortbow_fletch_and_spin`
//! 4. `acquire_dag_e2e_missing_skill_fail_fast_negative_proof`

#![cfg(all(feature = "live-harness", feature = "test-support"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use api::interact;
use api::snapshot::{GameSnapshot, ItemView, WorldTile};
use client::client::Client;
use host::Pump;
use host_play::{ProfileOptions, SharedClientTemplate, SlotArm};
use script::native::NativePhase;
use serde_json::{json, Map, Value};
use vault::{Profile, ProfileSettings};

const PREP_DEADLINE: Duration = Duration::from_secs(180);
const RUN_DEADLINE: Duration = Duration::from_secs(900);
const POLL_INTERVAL: Duration = Duration::from_millis(40);
const SETTLE_AFTER_STOP: Duration = Duration::from_millis(500);
const CLEAN_LOGOUT_DEADLINE: Duration = Duration::from_secs(30);

// CONTENT: content/pack/obj.pack item ids for 289 recipe-DAG targets and inputs.
const COINS_ID: i32 = 995;
const IRON_ORE_ID: i32 = 440;
const COAL_ID: i32 = 453;
const IRON_BAR_ID: i32 = 2351;
const NAILS_ID: i32 = 1539;
const WOODPLANK_ID: i32 = 960;
const YEW_SHORTBOW_ID: i32 = 857;

include!("../src/clean_logout_guard.inc.rs");
define_clean_logout_guard!(host_play::Play, CLEAN_LOGOUT_DEADLINE);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScenarioKind {
    IronBarChance,
    DragonSlayerKit,
    YewShortbow,
    MissingSkillNegative,
}

#[derive(Clone)]
struct ScenarioSpec {
    name: &'static str,
    start_tile: WorldTile,
    stats: &'static [(&'static str, i32)],
    inv_seed: &'static [(&'static str, i32)],
    must_have: &'static [(&'static str, i32, i32)],
    expect_block_substr: Option<&'static str>,
}

fn scenario_spec(kind: ScenarioKind) -> ScenarioSpec {
    match kind {
        ScenarioKind::IronBarChance => ScenarioSpec {
            name: "acquire_dag_e2e_iron_bar_chance_resilience",
            start_tile: WorldTile::new(3222, 3218, 0),
            stats: &[("mining", 15), ("smithing", 15), ("hitpoints", 30)],
            inv_seed: &[("coins", 10)],
            must_have: &[("iron_bar", IRON_BAR_ID, 2)],
            expect_block_substr: None,
        },
        ScenarioKind::DragonSlayerKit => ScenarioSpec {
            name: "acquire_dag_e2e_dragon_slayer_nails_and_woodplanks",
            start_tile: WorldTile::new(2946, 3368, 0),
            stats: &[("mining", 30), ("smithing", 34), ("hitpoints", 40)],
            inv_seed: &[("coins", 20)],
            must_have: &[("nails", NAILS_ID, 12), ("woodplank", WOODPLANK_ID, 3)],
            expect_block_substr: None,
        },
        ScenarioKind::YewShortbow => ScenarioSpec {
            name: "acquire_dag_e2e_yew_shortbow_fletch_and_spin",
            start_tile: WorldTile::new(2725, 3491, 0),
            stats: &[
                ("woodcutting", 60),
                ("fletching", 65),
                ("crafting", 10),
                ("hitpoints", 40),
            ],
            inv_seed: &[("coins", 250)],
            must_have: &[("yew_shortbow", YEW_SHORTBOW_ID, 1)],
            expect_block_substr: None,
        },
        ScenarioKind::MissingSkillNegative => ScenarioSpec {
            name: "acquire_dag_e2e_missing_skill_fail_fast_negative_proof",
            start_tile: WorldTile::new(2946, 3368, 0),
            stats: &[("mining", 30), ("smithing", 20), ("hitpoints", 30)],
            inv_seed: &[("coins", 20)],
            must_have: &[("nails", NAILS_ID, 12)],
            expect_block_substr: Some("train smithing to 34 (have 20)"),
        },
    }
}

fn build_must_have_cook_path(spec: &ScenarioSpec) -> Value {
    let items: Vec<Value> = spec
        .must_have
        .iter()
        .map(|(alias, _, qty)| {
            json!({
                "obj": alias,
                "qty": qty,
                "kind": "must_have",
                "from_stage": "cook:0",
            })
        })
        .collect();
    let checks: Vec<Value> = spec
        .must_have
        .iter()
        .map(|(alias, _, qty)| {
            json!({
                "Fact": {
                    "kind": "has_item",
                    "version": 1,
                    "args": { "obj": alias, "qty": qty },
                }
            })
        })
        .collect();
    let predicate = if checks.len() == 1 {
        checks.into_iter().next().expect("single check")
    } else {
        json!({ "All": checks })
    };
    json!({
        "schema": 3,
        "id": "cook",
        "display_name": "Cook's Assistant",
        "required": [],
        "tested_stats": null,
        "partner": null,
        "quest": {
            "members": false,
            "quest_points": 1,
            "requirements": [],
            "items": items,
            "acquire": {},
            "bank": null,
            "coin_float": 0,
            "loadouts": {},
            "areas": {},
            "tools": [],
            "owns_inventory": false,
        },
        "roles": [{
            "role": null,
            "progress_binding": "journal:cook",
            "progress": {
                "colour": {
                    "not_started": "cook:0",
                    "in_progress": "cook:1",
                    "complete": "cook:2",
                },
                "rules": [],
                "flags": [],
                "monotonic": false,
            },
            "prelude": [],
            "sequences": [{
                "stage": "cook:0",
                "required": [],
                "terminal": true,
                "recovery_entry": null,
                "steps": [{
                    "id": "verify-must-have",
                    "kind": "wait",
                    "version": 1,
                    "advances": false,
                    "args": { "ms": 600 },
                    "skip_if": predicate,
                    "settle": predicate,
                }],
            }],
        }],
    })
}

fn json_settings(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("settings literal must be a JSON object"),
    }
}

fn send_cheat(client: &mut Client, command: &str) -> Result<(), String> {
    if interact::cheat(client, command).is_sent() {
        Ok(())
    } else {
        Err(format!("client cheat rejected: {command}"))
    }
}

fn item_counts(rows: &[ItemView]) -> BTreeMap<i32, i32> {
    let mut map = BTreeMap::new();
    for row in rows {
        if row.def.id >= 0 && row.count > 0 {
            let entry = map.entry(row.def.id).or_insert(0_i32);
            *entry = entry.saturating_add(row.count);
        }
    }
    map
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrepPhase {
    WaitIngame,
    TutSkip,
    WaitTut,
    Relog,
    WaitRelog,
    ReseedTut,
    WaitReseed,
    Seed,
    WaitSeed,
    Ready,
    Running,
}

#[derive(Debug, Clone, Default)]
struct DagObserver {
    start_tick: u32,
    latest_tick: u32,
    start_tile: (i32, i32, i32),
    end_tile: (i32, i32, i32),
    curr_inv: BTreeMap<i32, i32>,
    peak_ores_seen: i32,
    bank_opens_seen: u32,
    bank_was_open: bool,
}

struct SlotRunner {
    spec: ScenarioSpec,
    phase: PrepPhase,
    login_arm: Arc<SlotArm>,
    hop_sent: bool,
    reseed: Option<scenario::tutorial::PostRelogTutorial>,
    snapshot: GameSnapshot,
    pump: Pump,
    obs: DagObserver,
    error: Option<String>,
}

impl SlotRunner {
    fn new(kind: ScenarioKind, login_arm: Arc<SlotArm>) -> Self {
        Self {
            spec: scenario_spec(kind),
            phase: PrepPhase::WaitIngame,
            login_arm,
            hop_sent: false,
            reseed: None,
            snapshot: GameSnapshot::new(),
            pump: Pump::new(),
            obs: DagObserver::default(),
            error: None,
        }
    }

    fn on_frame(&mut self, client: &mut Client, hold: bool) {
        let drain = self.pump.drain_client(client);
        host::publish_snapshot(&mut self.snapshot, client, drain);
        if self.error.is_some() {
            return;
        }
        if self.phase == PrepPhase::Running {
            self.observe_running();
            return;
        }
        if !hold {
            if let Err(err) = self.advance_prep(client) {
                self.error = Some(err);
            }
        }
    }

    fn observe_running(&mut self) {
        if !self.snapshot.ingame() || self.snapshot.scene_state() != 2 {
            return;
        }
        self.obs.latest_tick = self.snapshot.tick();
        if let Some(tile) = self.snapshot.tile() {
            self.obs.end_tile = tile;
        }
        self.obs.curr_inv = item_counts(self.snapshot.inventory());
        let ores = self.obs.curr_inv.get(&IRON_ORE_ID).copied().unwrap_or(0)
            + self.obs.curr_inv.get(&COAL_ID).copied().unwrap_or(0);
        self.obs.peak_ores_seen = self.obs.peak_ores_seen.max(ores);
        let bank_open = self.snapshot.bank_loaded();
        if bank_open && !self.obs.bank_was_open {
            self.obs.bank_opens_seen += 1;
        }
        self.obs.bank_was_open = bank_open;
    }

    fn advance_prep(&mut self, client: &mut Client) -> Result<(), String> {
        match self.phase {
            PrepPhase::WaitIngame => {
                if self.snapshot.ingame() && self.snapshot.scene_state() == 2 {
                    self.phase = PrepPhase::TutSkip;
                }
            }
            PrepPhase::TutSkip => {
                send_cheat(client, scenario::tutorial::TUTORIAL_SETVAR)?;
                send_cheat(client, scenario::tutorial::TUTORIAL_GETVAR)?;
                self.phase = PrepPhase::WaitTut;
            }
            PrepPhase::WaitTut => {
                if scenario::tutorial::tutorial_confirmed(&self.snapshot, 0) {
                    self.phase = PrepPhase::Relog;
                }
            }
            PrepPhase::Relog => {
                let ifaces = Arc::clone(&client.ifaces);
                if !interact::logout(client, &ifaces) {
                    return Err("logout interface unavailable in prep".into());
                }
                self.login_arm.arm_explicit_login();
                self.phase = PrepPhase::WaitRelog;
            }
            PrepPhase::WaitRelog => self.advance_wait_relog(client),
            PrepPhase::ReseedTut => {
                let baseline = scenario::tutorial::chat_baseline(&self.snapshot);
                send_cheat(client, scenario::tutorial::TUTORIAL_SETVAR)?;
                send_cheat(client, scenario::tutorial::TUTORIAL_GETVAR)?;
                self.reseed = Some(scenario::tutorial::PostRelogTutorial::new(baseline));
                self.phase = PrepPhase::WaitReseed;
            }
            PrepPhase::WaitReseed => {
                let done = self
                    .reseed
                    .as_ref()
                    .ok_or("missing tutorial reseed")?
                    .check(&self.snapshot)?;
                if done {
                    self.phase = PrepPhase::Seed;
                }
            }
            PrepPhase::Seed => {
                self.send_seeds(client)?;
                self.phase = PrepPhase::WaitSeed;
            }
            PrepPhase::WaitSeed => {
                if self.capture_baseline_if_ready() {
                    self.phase = PrepPhase::Ready;
                }
            }
            PrepPhase::Ready | PrepPhase::Running => {}
        }
        Ok(())
    }

    fn advance_wait_relog(&mut self, client: &mut Client) {
        if self.snapshot.ingame() && self.snapshot.scene_state() == 2 {
            if !self.hop_sent {
                interact::mainland_hop(client);
                self.hop_sent = true;
            }
            if self
                .snapshot
                .side_tabs()
                .iter()
                .any(|tab| tab.index == 3 && tab.available)
            {
                self.phase = PrepPhase::ReseedTut;
            }
        }
    }

    fn send_seeds(&self, client: &mut Client) -> Result<(), String> {
        for &(stat, level) in self.spec.stats {
            send_cheat(client, &format!("setstat {stat} {level}"))?;
        }
        for &(alias, count) in self.spec.inv_seed {
            send_cheat(client, &format!("give {alias} {count}"))?;
        }
        let t = self.spec.start_tile;
        send_cheat(client, &interact::tele_args(t.level, t.x, t.z))
    }

    fn capture_baseline_if_ready(&mut self) -> bool {
        let ready = self.snapshot.ingame()
            && self.snapshot.scene_state() == 2
            && self.snapshot.inventory_size() > 0
            && self.snapshot.inventory_packet_generation().is_some();
        let Some((x, z, level)) = self.snapshot.tile() else {
            return false;
        };
        let near = level == self.spec.start_tile.level
            && (x - self.spec.start_tile.x)
                .abs()
                .max((z - self.spec.start_tile.z).abs())
                <= 2;
        if !ready || !near {
            return false;
        }
        let inv = item_counts(self.snapshot.inventory());
        if let Some(&(_, want_coins)) = self.spec.inv_seed.first() {
            if inv.get(&COINS_ID).copied().unwrap_or(0) < want_coins {
                return false;
            }
        }
        self.obs.start_tick = self.snapshot.tick();
        self.obs.latest_tick = self.obs.start_tick;
        self.obs.start_tile = (x, z, level);
        self.obs.end_tile = (x, z, level);
        self.obs.curr_inv = inv;
        true
    }
}

struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct EnvPaths {
    game_port: u16,
    http_port: u16,
    nav_pack: PathBuf,
    nav_flags: Option<PathBuf>,
    engine_dir: PathBuf,
    catalog_root: PathBuf,
    cache_dir: Option<PathBuf>,
    receipt_dir: PathBuf,
}

fn first_env_path(names: &[&str]) -> Option<PathBuf> {
    for &name in names {
        if let Ok(val) = std::env::var(name) {
            if !val.trim().is_empty() {
                return Some(PathBuf::from(val));
            }
        }
    }
    None
}

fn first_env_port(names: &[&str], fallback: u16) -> u16 {
    for &name in names {
        if let Ok(raw) = std::env::var(name) {
            if let Ok(port) = raw.parse::<u16>() {
                return port;
            }
        }
    }
    fallback
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|err| err.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

fn resolve_env_paths(scenario_name: &str, temp: &Path) -> Result<EnvPaths, String> {
    let nav_pack = first_env_path(&["WORLD_NAV_PACK", "BOT_NAV_PACK", "NAV_PACK"])
        .ok_or("WORLD_NAV_PACK or BOT_NAV_PACK is required")?;
    let nav_flags = first_env_path(&["WORLD_NAV_FLAGS", "NAV_FLAGS"]).filter(|p| p.is_file());
    let engine_dir = first_env_path(&["WORLD_ENGINE_DIR", "ENGINE_A_DIR", "ENGINE_DIR"])
        .ok_or("WORLD_ENGINE_DIR or ENGINE_DIR is required")?;
    let catalog_root =
        first_env_path(&["RS2B0T", "CATALOG_ROOT"]).ok_or("RS2B0T or CATALOG_ROOT is required")?;
    let cache_dir = match first_env_path(&["BOT_CACHE_DIR"]) {
        Some(src) if src.is_dir() => {
            let dst = temp.join("cache");
            copy_dir(&src, &dst)?;
            Some(dst)
        }
        _ => None,
    };
    let evidence_base =
        first_env_path(&["LIVE_EVIDENCE_DIR"]).unwrap_or_else(|| temp.join("evidence"));
    let receipt_dir = evidence_base.join(scenario_name);
    std::fs::create_dir_all(&receipt_dir).map_err(|err| err.to_string())?;
    Ok(EnvPaths {
        game_port: first_env_port(&["WORLD_GAME_PORT", "BOT_LIVE_GAME_PORT"], 44594),
        http_port: first_env_port(&["WORLD_HTTP_PORT", "BOT_LIVE_HTTP_PORT"], 1080),
        nav_pack,
        nav_flags,
        engine_dir,
        catalog_root,
        cache_dir,
        receipt_dir,
    })
}

fn bind_template(paths: &EnvPaths, temp: &Path) -> Result<Arc<SharedClientTemplate>, String> {
    let options = ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(paths.game_port),
        http_port: Some(paths.http_port),
        cache_dir: paths.cache_dir.clone(),
        nav_pack: Some(paths.nav_pack.clone()),
        nav_flags: paths.nav_flags.clone(),
        engine_dir: Some(paths.engine_dir.clone()),
        unpack_dir: Some(temp.join("unpack")),
        vault_path: Some(temp.join("vault")),
        catalog_root: Some(paths.catalog_root.clone()),
        ..ProfileOptions::default()
    };
    let profile = options.resolve_preset(None)?.bind_runtime()?;
    let template = SharedClientTemplate::load(profile)?;
    if template.world().is_none() {
        return Err("template loaded without navigation world".into());
    }
    Ok(template)
}

fn mint_account() -> Result<(String, Profile), String> {
    let names = host_play::mint_live_names(1);
    let entries = host_play::mint_live_entries(&names);
    let (username, password) = entries
        .into_iter()
        .next()
        .ok_or("failed to mint live account")?;
    let uid = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_millis()
        .checked_rem(i32::MAX as u128)
        .ok_or("uid clock overflow")? as i32;
    let profile = Profile {
        username: username.clone(),
        password: password.into(),
        uid,
        settings: ProfileSettings::default(),
    };
    Ok((username, profile))
}

fn targets_satisfied(spec: &ScenarioSpec, inv: &BTreeMap<i32, i32>) -> bool {
    spec.must_have
        .iter()
        .all(|&(_, id, qty)| inv.get(&id).copied().unwrap_or(0) >= qty)
}

fn poll_until_settled(
    spec: &ScenarioSpec,
    play: &host_play::Play,
    account: &str,
    state: &Arc<Mutex<SlotRunner>>,
) -> Result<Option<String>, String> {
    let prep_limit = Instant::now() + PREP_DEADLINE;
    let run_limit = Instant::now() + RUN_DEADLINE;
    let mut started = false;
    loop {
        if let Some(err) = play.script_last_error(account) {
            return Err(format!("{} lifecycle error: {err}", spec.name));
        }
        let native_status = play.script_native_status(account);
        if let Some(status) = &native_status {
            if status.phase == NativePhase::Blocked {
                let msg = format!("{:?}", status.failure);
                if let Some(expect) = spec.expect_block_substr {
                    if msg.contains(expect) {
                        return Ok(Some(msg));
                    }
                }
                return Err(format!("{} unexpected block: {msg}", spec.name));
            }
        }
        let (phase, slot_err, done) = {
            let slot = state.lock().map_err(|_| "slot mutex poisoned")?;
            let ok = started
                && spec.expect_block_substr.is_none()
                && targets_satisfied(spec, &slot.obs.curr_inv);
            (slot.phase, slot.error.clone(), ok)
        };
        if let Some(err) = slot_err {
            return Err(format!("{} slot error: {err}", spec.name));
        }
        if !started && phase == PrepPhase::Ready {
            state.lock().map_err(|_| "slot mutex poisoned")?.phase = PrepPhase::Running;
            play.script_start(
                account,
                script::CompiledId("Quester"),
                json_settings(json!({
                    "quests": ["cook"],
                    "include_draft_guides": true,
                })),
            )
            .map_err(|err| format!("{} Start failed: {err}", spec.name))?;
            started = true;
        }
        if done {
            return Ok(None);
        }
        let limit = if started { run_limit } else { prep_limit };
        if Instant::now() >= limit {
            let slot = state.lock().map_err(|_| "slot mutex poisoned")?;
            return Err(format!(
                "{} timed out (phase={:?}, inv={:?}, status={:?})",
                spec.name, slot.phase, slot.obs.curr_inv, native_status
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn build_receipt(
    spec: &ScenarioSpec,
    obs: &DagObserver,
    blocked_detail: Option<String>,
) -> Result<Value, String> {
    if spec.expect_block_substr.is_some() && obs.peak_ores_seen > 0 {
        return Err(format!(
            "negative proof mined ores despite failing skill gate: peak_ores={}",
            obs.peak_ores_seen
        ));
    }
    let held: Map<String, Value> = spec
        .must_have
        .iter()
        .map(|&(alias, id, _)| {
            (
                alias.to_owned(),
                json!(obs.curr_inv.get(&id).copied().unwrap_or(0)),
            )
        })
        .collect();
    Ok(json!({
        "scenario": spec.name,
        "start_tick": obs.start_tick,
        "end_tick": obs.latest_tick,
        "elapsed_ticks": obs.latest_tick.saturating_sub(obs.start_tick),
        "start_tile": obs.start_tile,
        "end_tile": obs.end_tile,
        "bank_opens_seen": obs.bank_opens_seen,
        "peak_ores_seen": obs.peak_ores_seen,
        "held_targets": held,
        "blocked_detail": blocked_detail,
        "pass": true,
    }))
}

fn run_e2e_scenario(kind: ScenarioKind) -> Result<(), String> {
    if std::env::var("LIVE").as_deref() != Ok("1") || !api::test_support::game_data_available() {
        return Ok(());
    }
    let spec = scenario_spec(kind);
    let _isolated = script::IsolatedEnv::enter(spec.name);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_nanos();
    let temp = TempRoot(std::env::temp_dir().join(format!("274bot-adag-{}-{stamp}", spec.name)));
    let paths_dir = temp.0.join("paths");
    std::fs::create_dir_all(&paths_dir).map_err(|err| err.to_string())?;
    let path_doc = build_must_have_cook_path(&spec);
    std::fs::write(
        paths_dir.join("cook.json"),
        serde_json::to_vec_pretty(&path_doc).map_err(|err| err.to_string())?,
    )
    .map_err(|err| err.to_string())?;
    scenario::quester::reload_quester_path_source("cook", Some(&paths_dir))?;

    let paths = resolve_env_paths(spec.name, &temp.0)?;
    let template = bind_template(&paths, &temp.0)?;
    let (account, profile) = mint_account()?;
    let arm = SlotArm::new(274_289_921, true);
    let state = Arc::new(Mutex::new(SlotRunner::new(kind, Arc::clone(&arm))));
    let frame_state = Arc::clone(&state);
    let frame_account = account.clone();
    // ENGINE: mainland=false prevents play_slots from re-teleporting after prep seeds.
    let mut play = host_play::run_with_template(
        template,
        false,
        Vec::new(),
        |_| (None, None),
        move |client, username, frame| {
            if username == frame_account {
                frame_state
                    .lock()
                    .expect("slot runner mutex")
                    .on_frame(client, frame.hold);
            }
        },
    )?;
    play.try_spawn_slot(profile, None, None, Some(arm))?;
    let mut logout_guard = CleanLogoutGuard {
        play: &play,
        account: &account,
        label: spec.name,
        attempted: false,
    };
    let settled = poll_until_settled(&spec, &play, &account, &state);
    play.script_stop(&account);
    std::thread::sleep(SETTLE_AFTER_STOP);
    let blocked_detail = settled?;
    let _ = scenario::quester::reload_quester_path_source("cook", None);
    let obs = state.lock().map_err(|_| "slot mutex poisoned")?.obs.clone();
    let receipt = build_receipt(&spec, &obs, blocked_detail)?;
    let receipt_path = paths.receipt_dir.join("acquire-dag-e2e-receipt.json");
    let formatted = serde_json::to_string_pretty(&receipt).map_err(|err| err.to_string())?;
    std::fs::write(&receipt_path, format!("{formatted}\n")).map_err(|err| err.to_string())?;
    logout_guard.logout()
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn acquire_dag_e2e_iron_bar_chance_resilience() {
    run_e2e_scenario(ScenarioKind::IronBarChance).expect("iron_bar x2 chance resilience pass");
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn acquire_dag_e2e_dragon_slayer_nails_and_woodplanks() {
    run_e2e_scenario(ScenarioKind::DragonSlayerKit)
        .expect("nails x12 + woodplank x3 self-sufficient pass");
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn acquire_dag_e2e_yew_shortbow_fletch_and_spin() {
    run_e2e_scenario(ScenarioKind::YewShortbow).expect("yew_shortbow x1 fletch + spin pass");
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn acquire_dag_e2e_missing_skill_fail_fast_negative_proof() {
    run_e2e_scenario(ScenarioKind::MissingSkillNegative)
        .expect("nails x12 MissingSkill fail-fast negative proof pass");
}
