//! End-to-end live 289 proof for the shipped 4-bot `kalphite_queen.luau` team script
//! and bundled `pve` neural combat policy:
//! - Seeds 4 fresh accounts at Shantay Bank `(3308, 3120, 0)` with 99 combat stats and full kit.
//! - Starts `docs/examples/kalphite_queen.luau` simultaneously on all 4 slots.
//! - Verifies zero watchdog hung-loop stalls, synchronized banking/entry, and a live KQ kill.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use api::interact;
use api::snapshot::{GameSnapshot, WorldTile};
use client_adapter::Client;
use client_adapter::SnapshotExt;
use host_play::{
    mint_live_entries, mint_live_names, run_with_template, Play, ProfileOptions, SlotArm,
};
use script::native::SettingsBag;
use script::RunState;
use serde_json::json;
use vault::{Profile, ProfileSettings};

const KALPHITE_QUEEN: &str = include_str!("../../../docs/examples/kalphite_queen.luau");

const SHANTAY_BANK: WorldTile = WorldTile {
    x: 3308,
    z: 3120,
    level: 0,
};

const SEED_COMMANDS: &[&str] = &[
    "setvar tutorial 1000",
    "setvar heroquest 15",
    "setvar dragonquest 10",
    "setvar zanaris 15",
    "setvar death_equiproom 80",
    "setstat attack 99",
    "setstat strength 99",
    "setstat defence 99",
    "setstat ranged 99",
    "setstat hitpoints 99",
    "setstat prayer 99",
    "setstat magic 99",
    "setstat agility 99",
    "~clearinv inv",
    "~clearinv worn",
    "~clearinv bank",
    "givebank rune_full_helm 2",
    "givebank amulet_of_glory_4 2",
    "givebank black_dragonhide_body 2",
    "givebank black_dragonhide_chaps 2",
    "givebank black_dragon_vambraces 2",
    "givebank death_climbingboots 2",
    "givebank dragon_mace 2",
    "givebank ring_of_recoil 10",
    "givebank rune_arrow 2000",
    "givebank magic_shortbow 2",
    "givebank 4doseprayerrestore 20",
    "givebank 4dose2antipoison 10",
    "givebank 4dose2strength 10",
    "givebank 4dose2attack 10",
    "givebank 4dose2defense 10",
    "givebank 4doserangerspotion 10",
    "givebank tbwt_cooked_karambwan 50",
    "givebank shark 200",
    "givebank shantay_pass 10",
    "givebank ring_of_dueling_8 10",
    "givebank airrune 1000",
    "givebank lawrune 200",
    "givebank rope 10",
    "givebank coins 5000",
    "~energy",
];

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum SeedPhase {
    #[default]
    CheckTutorial,
    WaitMainland,
    Relog,
    SendCommands,
    WaitBank,
}

struct SlotSeed {
    phase: SeedPhase,
    cmd_idx: usize,
    last_sent_tick: u32,
    ready: bool,
    error: Option<String>,
    tile: Option<WorldTile>,
    snapshot: GameSnapshot,
    arm: Option<Arc<SlotArm>>,
}

impl Default for SlotSeed {
    fn default() -> Self {
        Self {
            phase: SeedPhase::CheckTutorial,
            cmd_idx: 0,
            last_sent_tick: 0,
            ready: false,
            error: None,
            tile: None,
            snapshot: GameSnapshot::new(),
            arm: None,
        }
    }
}

struct FightProgress {
    logs_by_acc: HashMap<String, Vec<String>>,
    hung_warnings: Vec<String>,
    killed: bool,
    left_bank: HashSet<String>,
    in_chamber: HashSet<String>,
}

impl FightProgress {
    fn new(accounts: &[String]) -> Self {
        Self {
            logs_by_acc: accounts.iter().map(|a| (a.clone(), Vec::new())).collect(),
            hung_warnings: Vec::new(),
            killed: false,
            left_bank: HashSet::new(),
            in_chamber: HashSet::new(),
        }
    }
}

fn env_port(primary: &str, fallback: &str, default: u16) -> u16 {
    std::env::var(primary)
        .ok()
        .or_else(|| std::env::var(fallback).ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn asset_path(primary: &str, fallback: &str, description: &str) -> PathBuf {
    api::test_support::local_asset_path(primary, "", description)
        .or_else(|| {
            (fallback != primary)
                .then(|| api::test_support::local_asset_path(fallback, "", description))
                .flatten()
        })
        .unwrap_or_else(|| panic!("missing {primary}/{fallback}: {description}"))
}

fn evidence_dir(home: &Path) -> PathBuf {
    let dir = std::env::var_os("LIVE_EVIDENCE_DIR")
        .or_else(|| std::env::var_os("BOT_EVIDENCE_DIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("kq-team-e2e"));
    std::fs::create_dir_all(&dir).expect("create evidence dir");
    dir
}

fn build_profile_options(home: &Path) -> ProfileOptions {
    let port = env_port("WORLD_GAME_PORT", "BOT_GAME_PORT", 44_594);
    let http_port = env_port("WORLD_HTTP_PORT", "BOT_HTTP_PORT", 1_080);
    ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(port),
        http_port: Some(http_port),
        cache_dir: Some(asset_path("BOT_CACHE_DIR", "BOT_CACHE_DIR", "R289 cache")),
        unpack_dir: Some(home.join(".274bot/unpack-289")),
        vault_path: Some(home.join("vault")),
        nav_pack: Some(asset_path(
            "WORLD_NAV_PACK",
            "BOT_NAV_PACK",
            "R289 nav pack",
        )),
        engine_dir: Some(asset_path(
            "WORLD_ENGINE_DIR",
            "BOT_ENGINE_DIR",
            "R289 engine",
        )),
        ..ProfileOptions::default()
    }
}

fn seed_send_commands(client: &mut Client, seed: &mut SlotSeed, tick: u32) {
    let mut sent = 0;
    while seed.cmd_idx < SEED_COMMANDS.len() && sent < 3 {
        let cmd = SEED_COMMANDS[seed.cmd_idx];
        if !interact::cheat(client, cmd).is_sent() {
            seed.error = Some(format!("cheat `{cmd}` refused"));
            return;
        }
        seed.cmd_idx += 1;
        sent += 1;
    }
    if seed.cmd_idx >= SEED_COMMANDS.len() {
        let tele = interact::tele_args(SHANTAY_BANK.level, SHANTAY_BANK.x, SHANTAY_BANK.z);
        if !interact::cheat(client, &tele).is_sent() {
            seed.error = Some(format!("tele `{tele}` refused"));
            return;
        }
        seed.phase = SeedPhase::WaitBank;
    }
    seed.last_sent_tick = tick;
}

fn seed_step_ingame(client: &mut Client, seed: &mut SlotSeed, here: WorldTile, tick: u32) {
    match seed.phase {
        SeedPhase::CheckTutorial => {
            if here.x < 3160 && here.z < 3160 {
                interact::mainland_hop(client);
                seed.phase = SeedPhase::WaitMainland;
                seed.last_sent_tick = tick;
            } else {
                seed.phase = SeedPhase::SendCommands;
            }
        }
        SeedPhase::WaitMainland => {
            if here.x >= 3160 || here.z >= 3160 {
                if let Some(arm) = seed.arm.as_ref() {
                    arm.request_logout();
                }
                seed.phase = SeedPhase::Relog;
                seed.last_sent_tick = tick;
            }
        }
        SeedPhase::Relog => {}
        SeedPhase::SendCommands => seed_send_commands(client, seed, tick),
        SeedPhase::WaitBank => {
            if (here.x - SHANTAY_BANK.x).abs() <= 2 && (here.z - SHANTAY_BANK.z).abs() <= 2 {
                seed.ready = true;
            }
            seed.last_sent_tick = tick;
        }
    }
}

fn seed_frame(client: &mut Client, hold: bool, state: &Mutex<SlotSeed>) {
    let mut seed = state.lock().expect("slot seed lock");
    if !client.ingame {
        if seed.phase == SeedPhase::Relog {
            if let Some(arm) = seed.arm.as_ref() {
                arm.arm_explicit_login();
            }
            seed.phase = SeedPhase::SendCommands;
        }
        return;
    }
    if client.scene_state != 2 {
        return;
    }
    seed.snapshot.rebuild(client);
    let tick = seed.snapshot.tick();
    let Some((x, z, level)) = seed.snapshot.tile() else {
        return;
    };
    let here = WorldTile { x, z, level };
    seed.tile = Some(here);
    if seed.ready || seed.error.is_some() || hold || tick == seed.last_sent_tick {
        return;
    }
    seed_step_ingame(client, &mut seed, here, tick);
}

/// Spawns slot 0 first, constructs two throwaway `SlotArm`s to guard against
/// `NEXT_SLOT_KEY` vs `NEXT_INCARNATION` drift, then dynamically spawns slots 1..3.
fn spawn_team_slots(
    play: &mut Play,
    entries: &[(String, String)],
    seeds: &HashMap<String, Arc<Mutex<SlotSeed>>>,
) {
    for (i, (user, pass)) in entries.iter().enumerate() {
        let uid = 274_289_600 + i as i32;
        let arm = SlotArm::new(uid, true);
        seeds[user].lock().expect("seed lock").arm = Some(Arc::clone(&arm));
        play.try_spawn_slot(
            Profile {
                username: user.clone(),
                password: pass.clone().into(),
                uid,
                settings: ProfileSettings::default(),
            },
            None,
            None,
            Some(arm),
        )
        .expect("spawn KQ account");
        if i == 0 {
            let _stray = SlotArm::new(999_001, false);
            let _stray2 = SlotArm::new(999_001, false);
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

fn wait_all_seeded(accounts: &[String], seeds: &HashMap<String, Arc<Mutex<SlotSeed>>>) {
    let seed_deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let mut all_ready = true;
        for acc in accounts {
            let s = seeds[acc].lock().expect("seed lock");
            assert!(s.error.is_none(), "seed error on {acc}: {:?}", s.error);
            if !s.ready {
                all_ready = false;
            }
        }
        if all_ready {
            return;
        }
        assert!(
            Instant::now() < seed_deadline,
            "timed out seeding 4 KQ accounts"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn kq_settings_bag(team_csv: &str) -> SettingsBag {
    let mut bag = SettingsBag::new();
    bag.insert("team".into(), json!(team_csv));
    bag.insert("policy_path".into(), json!("pve"));
    bag.insert("food".into(), json!("Shark"));
    bag.insert("foodCount".into(), json!(12));
    bag.insert("loot".into(), json!("Dragon,Kalphite"));
    bag.insert("finish".into(), json!(false));
    bag
}

fn poll_account_progress(
    play: &Play,
    acc: &str,
    seed: &Mutex<SlotSeed>,
    progress: &mut FightProgress,
) {
    for line in play.script_take_pending_logs(acc) {
        if line.contains("hung loop") {
            progress.hung_warnings.push(format!("{acc}: {line}"));
        }
        if line.contains("target_npc_dead") {
            progress.killed = true;
        }
        eprintln!("[{acc}] {line}");
        if let Some(logs) = progress.logs_by_acc.get_mut(acc) {
            logs.push(line);
        }
    }
    let tile = seed.lock().expect("seed lock").tile;
    if let Some(tile) = tile {
        if (tile.x - SHANTAY_BANK.x).abs() > 15 || (tile.z - SHANTAY_BANK.z).abs() > 15 {
            progress.left_bank.insert(acc.to_owned());
        }
        if (3456..3520).contains(&tile.x) && (9472..9536).contains(&tile.z) && tile.level == 0 {
            progress.in_chamber.insert(acc.to_owned());
        }
    }
}

fn report_team_status(
    play: &Play,
    accounts: &[String],
    seeds: &HashMap<String, Arc<Mutex<SlotSeed>>>,
) {
    for acc in accounts {
        let tile = seeds[acc].lock().expect("seed lock").tile;
        let state = play.script_state(acc);
        let err = play.script_last_error(acc);
        eprintln!("[status] {acc} tile={tile:?} state={state:?} err={err:?}");
    }
}

fn observe_fight(
    play: &Play,
    accounts: &[String],
    seeds: &HashMap<String, Arc<Mutex<SlotSeed>>>,
) -> FightProgress {
    let mut progress = FightProgress::new(accounts);
    let started = Instant::now();
    let fight_deadline = started + Duration::from_secs(360);
    let mut last_report = started;
    let mut saw_active = false;
    while Instant::now() < fight_deadline {
        for acc in accounts {
            poll_account_progress(play, acc, &seeds[acc], &mut progress);
        }
        if !progress.hung_warnings.is_empty() || progress.killed {
            break;
        }
        let states: Vec<RunState> = accounts.iter().map(|a| play.script_state(a)).collect();
        if states
            .iter()
            .any(|s| matches!(s, RunState::Starting | RunState::Running))
        {
            saw_active = true;
        }
        let all_stopped = states
            .iter()
            .all(|s| matches!(s, RunState::Idle | RunState::Error));
        if all_stopped && (saw_active || started.elapsed() >= Duration::from_secs(5)) {
            report_team_status(play, accounts, seeds);
            break;
        }
        if last_report.elapsed() >= Duration::from_secs(10) {
            report_team_status(play, accounts, seeds);
            last_report = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    progress
}

fn clean_logout_team(play: &Play, accounts: &[String]) {
    for acc in accounts {
        play.script_stop(acc);
    }
    for acc in accounts {
        if let Some(arm) = play.arm(acc) {
            arm.request_logout();
            play.wake(acc);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline
        && accounts.iter().any(|acc| {
            play.slot_connected(acc) || play.arm(acc).is_some_and(|arm| arm.session_key().is_some())
        })
    {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn write_receipt(home: &Path, accounts: &[String], progress: &FightProgress) {
    let receipt = json!({
        "team": accounts,
        "killed": progress.killed,
        "left_bank_count": progress.left_bank.len(),
        "in_chamber_count": progress.in_chamber.len(),
        "hung_warnings": progress.hung_warnings,
        "logs": progress.logs_by_acc,
    });
    let receipt_path = evidence_dir(home).join("kq-team-e2e.json");
    let body = serde_json::to_vec_pretty(&receipt).expect("serialize kq-team receipt");
    std::fs::write(&receipt_path, body).expect("write kq-team receipt");
    eprintln!("receipt={}", receipt_path.display());
}

#[test]
#[ignore = "requires LIVE=1, disposable HOME/cache, a local 289 engine and real R289 nav pack"]
fn kq_team_four_bots_bank_enter_and_kill_queen_without_watchdog_stall() {
    assert_eq!(
        std::env::var("LIVE").as_deref(),
        Ok("1"),
        "ignored live cells require LIVE=1"
    );
    let home = PathBuf::from(std::env::var_os("HOME").expect("throwaway HOME"));
    let template = build_profile_options(&home)
        .resolve_preset(None)
        .expect("local-289 preset")
        .prepare_template()
        .expect("cached client template");

    let entries = mint_live_entries(&mint_live_names(4));
    let accounts: Vec<String> = entries.iter().map(|e| e.0.clone()).collect();
    let team_csv = accounts.join(",");
    let seeds: Arc<HashMap<String, Arc<Mutex<SlotSeed>>>> = Arc::new(
        accounts
            .iter()
            .map(|a| (a.clone(), Arc::new(Mutex::new(SlotSeed::default()))))
            .collect(),
    );
    let frame_seeds = Arc::clone(&seeds);
    let mut play = run_with_template(
        template,
        false,
        vec![],
        |_| (None, None),
        move |client, name, input| {
            if let Some(seed) = frame_seeds.get(name) {
                seed_frame(client, input.hold, seed);
            }
        },
    )
    .expect("start Play");

    spawn_team_slots(&mut play, &entries, &seeds);
    wait_all_seeded(&accounts, &seeds);
    eprintln!("[kq_team_live] all 4 accounts seeded at Shantay Bank: {team_csv}");

    let bag = kq_settings_bag(&team_csv);
    for acc in &accounts {
        play.script_start_luau(acc, KALPHITE_QUEEN.to_owned(), Some(bag.clone()))
            .unwrap_or_else(|e| panic!("start kalphite_queen on {acc}: {e}"));
    }

    let progress = observe_fight(&play, &accounts, &seeds);
    write_receipt(&home, &accounts, &progress);
    clean_logout_team(&play, &accounts);
    drop(play);

    assert!(
        progress.hung_warnings.is_empty(),
        "watchdog hung loop fired on KQ team: {:?}",
        progress.hung_warnings
    );
    assert_eq!(
        progress.left_bank.len(),
        4,
        "expected all 4 bots to leave Shantay Bank, got {}",
        progress.left_bank.len()
    );
    assert_eq!(
        progress.in_chamber.len(),
        4,
        "expected all 4 bots to reach KQ chamber, got {}",
        progress.in_chamber.len()
    );
    assert!(
        progress.killed,
        "KQ team did not record target_npc_dead within deadline; left_bank={} in_chamber={}",
        progress.left_bank.len(),
        progress.in_chamber.len()
    );
}
