//! Live end-to-end dirty-shift qualification suite for native Gatherer on 289.
//!
//! Runs four real-world multi-trip scenarios against stock Engine A without
//! spawning scene locations or requiring custom `GATHERER_*_TILE` settings:
//! 1. `gatherer_e2e_mining_dirty_pack_bank_tool_shift`
//! 2. `gatherer_e2e_fishing_supply_and_moving_spot_shift`
//! 3. `gatherer_e2e_woodcutting_shop_buy_and_relog_shift`
//! 4. `gatherer_e2e_hazard_or_multitool_upgrade_shift`
//!
//! Every scenario writes `gatherer-e2e-receipt.json` proving strict item
//! conservation across harvested items, bank deltas, inventory/worn deltas,
//! consumable supplies, shop spend, and hazard disposal/loss accounting.

#![cfg(all(feature = "live-harness", feature = "test-support"))]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use api::interact;
use api::snapshot::{ActorKind, GameSnapshot, ItemView, WorldTile};
use client_adapter::Client;
use host::Pump;
use host::{ProfileOptions, SharedClientTemplate, SlotArm};
use script::native::{NativePhase, ScriptStatus, StatusValue};
use serde_json::{json, Map, Value};
use vault::{Profile, ProfileSettings};

const PREP_DEADLINE: Duration = Duration::from_secs(180);
const RUN_DEADLINE: Duration = Duration::from_secs(1200);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const SETTLE_AFTER_STOP: Duration = Duration::from_millis(750);
const CLEAN_LOGOUT_DEADLINE: Duration = Duration::from_secs(30);
const FULL_SHIFT_DEPOSIT_MIN: i32 = 20;

// CONTENT: content/pack/obj.pack item ids for 289 resources, tools, supplies and clutter.
const FLY_FISHING_ROD_ID: i32 = 309;
const FEATHER_ID: i32 = 314;
const RAW_SALMON_ID: i32 = 331;
const RAW_TROUT_ID: i32 = 335;
const LOBSTER_ID: i32 = 379;
const CASKET_ID: i32 = 405;
const COPPER_ORE_ID: i32 = 436;
const TIN_ORE_ID: i32 = 438;
const IRON_ORE_ID: i32 = 440;
const TINDERBOX_ID: i32 = 590;
const COINS_ID: i32 = 995;
const BRONZE_PICKAXE_ID: i32 = 1265;
const STEEL_PICKAXE_ID: i32 = 1269;
const MITHRIL_PICKAXE_ID: i32 = 1273;
const RUNE_PICKAXE_ID: i32 = 1275;
const IRON_AXE_ID: i32 = 1349;
const BRONZE_AXE_ID: i32 = 1351;
const STEEL_AXE_ID: i32 = 1353;
const OAK_LOGS_ID: i32 = 1521;
const UNCUT_DIAMOND_ID: i32 = 1617;
const UNCUT_RUBY_ID: i32 = 1619;
const UNCUT_EMERALD_ID: i32 = 1621;
const UNCUT_SAPPHIRE_ID: i32 = 1623;
const BEER_ID: i32 = 1917;
const BUCKET_EMPTY_ID: i32 = 1925;
const POT_EMPTY_ID: i32 = 1931;

const MINING_PRODUCTS: &[i32] = &[
    IRON_ORE_ID,
    COPPER_ORE_ID,
    TIN_ORE_ID,
    UNCUT_SAPPHIRE_ID,
    UNCUT_EMERALD_ID,
    UNCUT_RUBY_ID,
    UNCUT_DIAMOND_ID,
];
const FISHING_PRODUCTS: &[i32] = &[RAW_TROUT_ID, RAW_SALMON_ID];
const WOODCUTTING_PRODUCTS: &[i32] = &[OAK_LOGS_ID];
const SHOP_AXES: &[i32] = &[STEEL_AXE_ID, IRON_AXE_ID, BRONZE_AXE_ID];

// CONTENT: content/scripts/player/scripts/death.rs2:44 respawns within 2 tiles of 0_50_50_21_18.
const LUMBRIDGE_RESPAWN: WorldTile = WorldTile {
    x: 3221,
    z: 3218,
    level: 0,
};

const KNOWN_ITEMS: &[(i32, &str)] = &[
    (FLY_FISHING_ROD_ID, "fly_fishing_rod"),
    (FEATHER_ID, "feather"),
    (RAW_SALMON_ID, "raw_salmon"),
    (RAW_TROUT_ID, "raw_trout"),
    (LOBSTER_ID, "lobster"),
    (CASKET_ID, "casket"),
    (COPPER_ORE_ID, "copper_ore"),
    (TIN_ORE_ID, "tin_ore"),
    (IRON_ORE_ID, "iron_ore"),
    (TINDERBOX_ID, "tinderbox"),
    (COINS_ID, "coins"),
    (BRONZE_PICKAXE_ID, "bronze_pickaxe"),
    (STEEL_PICKAXE_ID, "steel_pickaxe"),
    (MITHRIL_PICKAXE_ID, "mithril_pickaxe"),
    (RUNE_PICKAXE_ID, "rune_pickaxe"),
    (IRON_AXE_ID, "iron_axe"),
    (BRONZE_AXE_ID, "bronze_axe"),
    (STEEL_AXE_ID, "steel_axe"),
    (OAK_LOGS_ID, "oak_logs"),
    (UNCUT_DIAMOND_ID, "uncut_diamond"),
    (UNCUT_RUBY_ID, "uncut_ruby"),
    (UNCUT_EMERALD_ID, "uncut_emerald"),
    (UNCUT_SAPPHIRE_ID, "uncut_sapphire"),
    (BEER_ID, "beer"),
    (BUCKET_EMPTY_ID, "bucket_empty"),
    (POT_EMPTY_ID, "pot_empty"),
];

include!("../src/clean_logout_guard.inc.rs");
define_clean_logout_guard!(host::Play, CLEAN_LOGOUT_DEADLINE);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScenarioKind {
    MiningDirtyPack,
    FishingMovingSpot,
    WoodcuttingShopRelog,
    HazardMultitoolUpgrade,
}

#[derive(Clone)]
struct ScenarioSpec {
    name: &'static str,
    skill: &'static str,
    resource: &'static str,
    start_tile: WorldTile,
    required_level: i32,
    required_trips: u32,
    stats: &'static [(&'static str, i32)],
    inv_seed: &'static [(&'static str, i32)],
    bank_seed: &'static [(&'static str, i32)],
    clutter_ids: &'static [i32],
    product_ids: &'static [i32],
    settings: Map<String, Value>,
}

fn scenario_spec(kind: ScenarioKind) -> ScenarioSpec {
    match kind {
        ScenarioKind::MiningDirtyPack => ScenarioSpec {
            name: "gatherer_e2e_mining_dirty_pack_bank_tool_shift",
            skill: "Mining",
            resource: "iron+copper",
            // CONTENT: content/maps/m51_52.jm2:5076-5175 (Varrock East SE iron/copper rocks).
            start_tile: WorldTile {
                x: 3285,
                z: 3367,
                level: 0,
            },
            required_level: 28,
            required_trips: 2,
            stats: &[
                ("mining", 28),
                ("attack", 20),
                ("defence", 20),
                ("hitpoints", 30),
            ],
            inv_seed: &[
                ("pot_empty", 1),
                ("bucket_empty", 1),
                ("tinderbox", 1),
                ("casket", 1),
            ],
            bank_seed: &[("mithril_pickaxe", 1), ("rune_pickaxe", 1)],
            clutter_ids: &[POT_EMPTY_ID, BUCKET_EMPTY_ID, TINDERBOX_ID, CASKET_ID],
            product_ids: MINING_PRODUCTS,
            settings: json_settings(json!({
                "skill": "Mining",
                "miningResources": ["iron", "copper"],
                "woodcuttingResources": [],
                "targetPreference": "Best tier",
                "location": "Start",
                "radius": 14,
                "disposition": "Bank",
                "bank": "Nearest",
                "buyTools": false,
                "deathPolicy": "Stop",
            })),
        },
        ScenarioKind::FishingMovingSpot => ScenarioSpec {
            name: "gatherer_e2e_fishing_supply_and_moving_spot_shift",
            skill: "Fishing",
            resource: "trout+salmon",
            // CONTENT: content/scripts/skill_fishing/configs/fishing.npc:464-484 & fishing_movement.enum:270-278.
            start_tile: WorldTile {
                x: 3109,
                z: 3433,
                level: 0,
            },
            required_level: 35,
            required_trips: 1,
            stats: &[("fishing", 35), ("defence", 20), ("hitpoints", 30)],
            inv_seed: &[("pot_empty", 1), ("bucket_empty", 1), ("beer", 1)],
            bank_seed: &[("fly_fishing_rod", 1), ("feather", 160)],
            clutter_ids: &[POT_EMPTY_ID, BUCKET_EMPTY_ID, BEER_ID],
            product_ids: FISHING_PRODUCTS,
            settings: json_settings(json!({
                "skill": "Fishing",
                "fishingMethod": "fishing.freshfish.op1",
                "woodcuttingResources": [],
                "miningResources": [],
                "location": "Site",
                "site": "fishing.barbarian_village",
                "radius": 16,
                "disposition": "Bank",
                "bank": "Nearest",
                "baitTarget": 100,
                "buyTools": false,
                "deathPolicy": "Stop",
            })),
        },
        ScenarioKind::WoodcuttingShopRelog => ScenarioSpec {
            name: "gatherer_e2e_woodcutting_shop_buy_and_relog_shift",
            skill: "Woodcutting",
            resource: "oak",
            // CONTENT: content/maps/m48_50.jm2:5319,5415 (Draynor oak grove) & lumbridge.inv:1-15 (axeshop).
            start_tile: WorldTile {
                x: 3095,
                z: 3243,
                level: 0,
            },
            required_level: 25,
            required_trips: 2,
            stats: &[
                ("woodcutting", 25),
                ("attack", 5),
                ("strength", 15),
                ("defence", 99),
                ("hitpoints", 99),
            ],
            inv_seed: &[("coins", 500)],
            bank_seed: &[],
            clutter_ids: &[],
            product_ids: WOODCUTTING_PRODUCTS,
            settings: json_settings(json!({
                "skill": "Woodcutting",
                "woodcuttingResources": ["oak"],
                "miningResources": [],
                "targetPreference": "Best tier",
                "location": "Start",
                "radius": 12,
                "disposition": "Bank",
                "bank": "Nearest",
                "buyTools": true,
                "deathPolicy": "Stop",
            })),
        },
        ScenarioKind::HazardMultitoolUpgrade => ScenarioSpec {
            name: "gatherer_e2e_hazard_or_multitool_upgrade_shift",
            skill: "Mining",
            resource: "iron+copper",
            // CONTENT: content/maps/m46_50.jm2:5666-6013 (Rimmington iron/copper rocks).
            start_tile: WorldTile {
                x: 2970,
                z: 3240,
                level: 0,
            },
            required_level: 30,
            required_trips: 1,
            stats: &[
                ("mining", 30),
                ("attack", 20),
                ("defence", 20),
                ("hitpoints", 30),
            ],
            inv_seed: &[("bronze_pickaxe", 1), ("lobster", 2), ("uncut_sapphire", 1)],
            bank_seed: &[
                ("bronze_pickaxe", 1),
                ("steel_pickaxe", 1),
                ("mithril_pickaxe", 1),
                ("rune_pickaxe", 1),
                ("lobster", 6),
            ],
            clutter_ids: &[],
            product_ids: MINING_PRODUCTS,
            settings: json_settings(json!({
                "skill": "Mining",
                "miningResources": ["iron", "copper"],
                "woodcuttingResources": [],
                "targetPreference": "Best tier",
                "location": "Start",
                "radius": 16,
                "disposition": "Power",
                "bank": "Nearest",
                "food": "Lobster",
                "foodTarget": 2,
                "eatBelow": 20,
                "buyTools": false,
                "deathPolicy": "Recover",
                "maxDeaths": 2,
            })),
        },
    }
}

fn json_settings(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("settings literal must be a JSON object"),
    }
}

fn alias_to_id(alias: &str) -> i32 {
    KNOWN_ITEMS
        .iter()
        .find(|(_, name)| *name == alias)
        .map_or(-1, |(id, _)| *id)
}

fn id_to_alias(id: i32) -> String {
    KNOWN_ITEMS
        .iter()
        .find(|(known, _)| *known == id)
        .map_or_else(|| format!("item_{id}"), |(_, name)| (*name).to_owned())
}

fn item_counts(rows: &[ItemView]) -> BTreeMap<i32, i32> {
    let mut map = BTreeMap::new();
    for row in rows {
        if row.def.id >= 0 && row.count > 0 {
            let entry = map.entry(row.def.id).or_insert(0_i32);
            *entry = (*entry).saturating_add(row.count);
        }
    }
    map
}

fn skill_xp(snapshot: &GameSnapshot, skill: &str) -> i32 {
    snapshot
        .stats()
        .iter()
        .find(|stat| stat.name.eq_ignore_ascii_case(skill))
        .map_or(0, |stat| stat.xp)
}

fn stat_current(snapshot: &GameSnapshot, skill: &str) -> i32 {
    snapshot
        .stats()
        .iter()
        .find(|stat| stat.name.eq_ignore_ascii_case(skill))
        .map_or(0, |stat| stat.effective)
}

fn near_tile(actual: Option<(i32, i32, i32)>, target: WorldTile, radius: i32) -> bool {
    let Some((x, z, level)) = actual else {
        return false;
    };
    level == target.level && (x - target.x).abs().max((z - target.z).abs()) <= radius
}

// CONTENT: mining.rs2:152,173,199,210; fishing.struct:27,33; woodcut.rs2:180.
fn harvest_item_from_chat(text: &str) -> Option<i32> {
    let lower = text.to_ascii_lowercase();
    for (needle, id) in [
        ("you manage to mine some iron.", IRON_ORE_ID),
        ("you manage to mine some copper.", COPPER_ORE_ID),
        ("you manage to mine some tin.", TIN_ORE_ID),
        ("you just found a sapphire!", UNCUT_SAPPHIRE_ID),
        ("you just found an emerald!", UNCUT_EMERALD_ID),
        ("you just found a ruby!", UNCUT_RUBY_ID),
        ("you just found a diamond!", UNCUT_DIAMOND_ID),
        ("you catch a trout.", RAW_TROUT_ID),
        ("you catch a salmon.", RAW_SALMON_ID),
        ("you get some oak logs.", OAK_LOGS_ID),
    ] {
        if lower.contains(needle) {
            return Some(id);
        }
    }
    None
}

fn status_int(status: &ScriptStatus, key: &str) -> i64 {
    status
        .fields
        .iter()
        .find(|field| field.key == key)
        .and_then(|field| match &field.value {
            StatusValue::Integer(value) => Some(*value),
            _ => None,
        })
        .unwrap_or(0)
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
struct FishSpotTracker {
    active_npc: Option<(usize, (i32, i32, i32))>,
    moved_xp: Option<i32>,
    moves: u32,
    recovered: bool,
}

#[derive(Debug, Clone, Default)]
struct HazardPhaseTracker {
    hit_sent: bool,
    ate_food: bool,
    mode_switch_sent: bool,
    death_sent: bool,
    awaiting_respawn: bool,
    respawned: bool,
}

#[derive(Debug, Clone, Default)]
struct ShiftLedger {
    start_tile: (i32, i32, i32),
    end_tile: (i32, i32, i32),
    last_session_tick: Option<u32>,
    elapsed_ticks: u64,
    last_session: u64,
    relogs: u32,
    initial_xp: i32,
    final_xp: i32,
    initial_inv: BTreeMap<i32, i32>,
    initial_worn: BTreeMap<i32, i32>,
    initial_bank: BTreeMap<i32, i32>,
    curr_inv: BTreeMap<i32, i32>,
    curr_worn: BTreeMap<i32, i32>,
    prev_inv: BTreeMap<i32, i32>,
    last_known_bank: BTreeMap<i32, i32>,
    bank_before_open: BTreeMap<i32, i32>,
    bank_was_loaded: bool,
    was_transfer_modal: bool,
    bank_open_now: bool,
    modal_open_now: bool,
    ingame_ready: bool,
    last_chat_seq: i32,
    chat_harvested: BTreeMap<i32, i32>,
    inv_harvested: BTreeMap<i32, i32>,
    power_dropped: BTreeMap<i32, i32>,
    death_lost: BTreeMap<i32, i32>,
    status_trips: u32,
    status_yielded: u32,
    status_dropped: u32,
    status_deaths: u32,
    status_recoveries: u32,
    pending_full_deposit: bool,
    product_bank_trips: u32,
    harvested_at_last_return: i32,
    fish: FishSpotTracker,
    hazard: HazardPhaseTracker,
}

impl ShiftLedger {
    fn total_inv_harvested(&self) -> i32 {
        self.inv_harvested.values().copied().sum()
    }

    fn curr_product_count(&self, product_ids: &[i32]) -> i32 {
        product_ids
            .iter()
            .map(|id| self.curr_inv.get(id).copied().unwrap_or(0))
            .sum()
    }

    fn carried(&self, id: i32) -> i32 {
        self.curr_inv
            .get(&id)
            .copied()
            .unwrap_or(0)
            .saturating_add(self.curr_worn.get(&id).copied().unwrap_or(0))
    }
}

struct SlotRunner {
    kind: ScenarioKind,
    spec: ScenarioSpec,
    phase: PrepPhase,
    login_arm: Arc<SlotArm>,
    hop_sent: bool,
    reseed: Option<scenario::tutorial::PostRelogTutorial>,
    relog_cut_sent: bool,
    snapshot: GameSnapshot,
    pump: Pump,
    ledger: ShiftLedger,
    error: Option<String>,
}

impl SlotRunner {
    fn new(kind: ScenarioKind, login_arm: Arc<SlotArm>) -> Self {
        Self {
            kind,
            spec: scenario_spec(kind),
            phase: PrepPhase::WaitIngame,
            login_arm,
            hop_sent: false,
            reseed: None,
            relog_cut_sent: false,
            snapshot: GameSnapshot::new(),
            pump: Pump::new(),
            ledger: ShiftLedger::default(),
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
            self.on_running(client, hold);
            return;
        }
        if !hold {
            if let Err(err) = self.advance_prep(client) {
                self.error = Some(err);
            }
        }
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
                let ifaces = Arc::clone(client.ifaces());
                if !client_adapter::logout(client, &ifaces) {
                    return Err("logout interface unavailable in prep".into());
                }
                self.login_arm.arm_explicit_login();
                self.phase = PrepPhase::WaitRelog;
            }
            PrepPhase::WaitRelog => {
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
                if self.capture_baseline_if_ready(client.api_gens().session) {
                    self.phase = PrepPhase::Ready;
                }
            }
            PrepPhase::Ready | PrepPhase::Running => {}
        }
        Ok(())
    }

    fn send_seeds(&self, client: &mut Client) -> Result<(), String> {
        for &(stat, level) in self.spec.stats {
            send_cheat(client, &format!("setstat {stat} {level}"))?;
        }
        for &(alias, count) in self.spec.inv_seed {
            send_cheat(client, &format!("give {alias} {count}"))?;
        }
        for &(alias, count) in self.spec.bank_seed {
            send_cheat(client, &format!("givebank {alias} {count}"))?;
        }
        let tile = self.spec.start_tile;
        send_cheat(client, &interact::tele_args(tile.level, tile.x, tile.z))
    }

    fn capture_baseline_if_ready(&mut self, session: u64) -> bool {
        let inv_ready = self.snapshot.ingame()
            && self.snapshot.scene_state() == 2
            && self.snapshot.inventory_size() > 0
            && self.snapshot.inventory_packet_generation().is_some();
        if !inv_ready || !near_tile(self.snapshot.tile(), self.spec.start_tile, 5) {
            return false;
        }
        if stat_current(&self.snapshot, self.spec.skill) < self.spec.required_level {
            return false;
        }
        let inv = item_counts(self.snapshot.inventory());
        let expected_inv: i32 = self.spec.inv_seed.iter().map(|(_, c)| *c).sum();
        let actual_inv: i32 = inv.values().copied().sum();
        if actual_inv != expected_inv {
            return false;
        }
        let mut seeded_bank = BTreeMap::new();
        for &(alias, count) in self.spec.bank_seed {
            seeded_bank.insert(alias_to_id(alias), count);
        }
        let tile = self.snapshot.tile().unwrap_or((0, 0, 0));
        self.ledger.start_tile = tile;
        self.ledger.end_tile = tile;
        self.ledger.last_session_tick = Some(self.snapshot.tick());
        self.ledger.last_session = session;
        self.ledger.initial_xp = skill_xp(&self.snapshot, self.spec.skill);
        self.ledger.final_xp = self.ledger.initial_xp;
        self.ledger.initial_inv.clone_from(&inv);
        self.ledger.curr_inv.clone_from(&inv);
        self.ledger.prev_inv = inv;
        self.ledger.initial_worn = item_counts(self.snapshot.equipment());
        self.ledger.curr_worn.clone_from(&self.ledger.initial_worn);
        self.ledger.initial_bank.clone_from(&seeded_bank);
        self.ledger.last_known_bank.clone_from(&seeded_bank);
        self.ledger.bank_before_open = seeded_bank;
        self.ledger.last_chat_seq = self
            .snapshot
            .chat_lines()
            .iter()
            .map(|line| line.sequence)
            .max()
            .unwrap_or(0);
        true
    }

    fn on_running(&mut self, client: &mut Client, hold: bool) {
        if client.ingame() && client.api_gens().session > self.ledger.last_session {
            self.ledger.relogs = self.ledger.relogs.saturating_add(1);
            self.ledger.last_session = client.api_gens().session;
            self.ledger.last_session_tick = None;
            self.ledger.last_chat_seq = 0;
        }
        self.ledger.ingame_ready = client.ingame() && self.snapshot.scene_state() == 2;
        if !client.ingame() {
            return;
        }
        let tick = self.snapshot.tick();
        if let Some(prev_tick) = self.ledger.last_session_tick {
            if tick > prev_tick {
                self.ledger.elapsed_ticks = self
                    .ledger
                    .elapsed_ticks
                    .saturating_add(u64::from(tick - prev_tick));
            }
        }
        self.ledger.last_session_tick = Some(tick);
        if let Some(tile) = self.snapshot.tile() {
            self.ledger.end_tile = tile;
        }
        self.observe_chat();
        self.observe_bank_and_inv();
        if self.kind == ScenarioKind::FishingMovingSpot {
            self.observe_fish_movement();
        }
        self.inject_running_events(client, hold);
    }

    fn observe_chat(&mut self) {
        let mut newest = self.ledger.last_chat_seq;
        for line in self.snapshot.chat_lines() {
            if line.sequence <= self.ledger.last_chat_seq {
                continue;
            }
            newest = newest.max(line.sequence);
            if let Some(id) = harvest_item_from_chat(&line.text) {
                if self.spec.product_ids.contains(&id) {
                    let count = self.ledger.chat_harvested.entry(id).or_insert(0);
                    *count = count.saturating_add(1);
                }
            }
        }
        self.ledger.last_chat_seq = newest;
    }

    fn observe_bank_and_inv(&mut self) {
        let bank_open = self.snapshot.bank_loaded() || self.snapshot.bank_component_id() >= 0;
        let modal_open = bank_open || self.snapshot.modals().main >= 0;
        self.ledger.bank_open_now = bank_open;
        self.ledger.modal_open_now = modal_open;
        if self.snapshot.bank_loaded() {
            if !self.ledger.bank_was_loaded {
                self.ledger
                    .bank_before_open
                    .clone_from(&self.ledger.last_known_bank);
                self.ledger.bank_was_loaded = true;
            }
            self.ledger.last_known_bank = item_counts(self.snapshot.bank());
            let mut gained = 0_i32;
            for &pid in self.spec.product_ids {
                let before = self.ledger.bank_before_open.get(&pid).copied().unwrap_or(0);
                let after = self.ledger.last_known_bank.get(&pid).copied().unwrap_or(0);
                gained = gained.saturating_add(after.saturating_sub(before));
            }
            if gained >= FULL_SHIFT_DEPOSIT_MIN {
                self.ledger.pending_full_deposit = true;
            }
        } else if !bank_open {
            self.ledger.bank_was_loaded = false;
        }
        let inv_ready = self.snapshot.scene_state() == 2
            && self.snapshot.inventory_size() > 0
            && self.snapshot.inventory_packet_generation().is_some();
        if !inv_ready {
            return;
        }
        self.ledger.final_xp = skill_xp(&self.snapshot, self.spec.skill);
        let curr_inv = item_counts(self.snapshot.inventory());
        self.ledger.curr_worn = item_counts(self.snapshot.equipment());
        self.record_product_deltas(&curr_inv, modal_open);
        self.ledger.curr_inv.clone_from(&curr_inv);
        self.ledger.prev_inv = curr_inv;
        self.ledger.was_transfer_modal = modal_open;
        if self.ledger.hazard.hit_sent
            && self.ledger.curr_inv.get(&LOBSTER_ID).copied().unwrap_or(0) < 2
            && stat_current(&self.snapshot, "hitpoints") > 20
        {
            self.ledger.hazard.ate_food = true;
        }
        if self.ledger.hazard.awaiting_respawn
            && near_tile(self.snapshot.tile(), LUMBRIDGE_RESPAWN, 10)
            && self.ledger.carried(BRONZE_PICKAXE_ID) == 0
        {
            self.ledger.hazard.awaiting_respawn = false;
            self.ledger.hazard.respawned = true;
        }
    }

    fn record_product_deltas(&mut self, curr_inv: &BTreeMap<i32, i32>, modal_open: bool) {
        let in_transfer = modal_open || self.ledger.was_transfer_modal;
        for &pid in self.spec.product_ids {
            let prev = self.ledger.prev_inv.get(&pid).copied().unwrap_or(0);
            let curr = curr_inv.get(&pid).copied().unwrap_or(0);
            let delta = curr - prev;
            if delta > 0 {
                let entry = self.ledger.inv_harvested.entry(pid).or_insert(0);
                *entry = entry.saturating_add(delta);
            } else if delta < 0 && !in_transfer {
                let target = if self.ledger.hazard.awaiting_respawn {
                    &mut self.ledger.death_lost
                } else {
                    &mut self.ledger.power_dropped
                };
                let entry = target.entry(pid).or_insert(0);
                *entry = entry.saturating_add(-delta);
            }
        }
    }

    fn observe_fish_movement(&mut self) {
        if !near_tile(self.snapshot.tile(), self.spec.start_tile, 20) {
            self.ledger.fish.active_npc = None;
            return;
        }
        let mut lure_spots = BTreeMap::new();
        for npc in self.snapshot.npcs() {
            let mut has_lure = false;
            for action in npc.actions.iter().flatten() {
                if action.eq_ignore_ascii_case("Lure") {
                    has_lure = true;
                }
            }
            if has_lure {
                lure_spots.insert(npc.index, (npc.network.x, npc.network.z, npc.network.level));
            }
        }
        let xp = self.ledger.final_xp;
        if let Some((worked_idx, old_tile)) = self.ledger.fish.active_npc {
            if let Some(&new_tile) = lure_spots.get(&worked_idx) {
                if new_tile != old_tile {
                    self.ledger.fish.moves = self.ledger.fish.moves.saturating_add(1);
                    self.ledger.fish.moved_xp.get_or_insert(xp);
                    self.ledger.fish.active_npc = Some((worked_idx, new_tile));
                }
            }
        }
        let target_idx = self.targeted_lure_npc(&lure_spots);
        if let Some(idx) = target_idx {
            self.ledger.fish.active_npc = Some((idx, lure_spots[&idx]));
            if let Some(moved_xp) = self.ledger.fish.moved_xp {
                if xp > moved_xp {
                    self.ledger.fish.recovered = true;
                }
            }
        }
    }

    fn targeted_lure_npc(&self, lure_spots: &BTreeMap<usize, (i32, i32, i32)>) -> Option<usize> {
        let local = self.snapshot.local_player()?;
        let target = local.player.actor.target?;
        if target.kind != ActorKind::Npc || !lure_spots.contains_key(&target.index) {
            return None;
        }
        Some(target.index)
    }

    fn inject_running_events(&mut self, client: &mut Client, hold: bool) {
        if hold || self.ledger.modal_open_now {
            return;
        }
        if self.kind == ScenarioKind::WoodcuttingShopRelog
            && !self.relog_cut_sent
            && self.ledger.product_bank_trips >= 1
            && self.ledger.curr_product_count(self.spec.product_ids) >= 4
        {
            self.relog_cut_sent = true;
            // CLIENT: vendor/fr-client-rust/crates/client/src/client/client.rs:6047-6053 T2 disconnect.
            let mut payload = client_adapter::io::Packet::new(Vec::new());
            client.as_raw_mut().ptype = 74;
            client.as_raw_mut().psize = 0;
            client.as_raw_mut().handle_packet(74, &mut payload);
            return;
        }
        if self.kind != ScenarioKind::HazardMultitoolUpgrade
            || !near_tile(self.snapshot.tile(), self.spec.start_tile, 18)
        {
            return;
        }
        if !self.ledger.hazard.hit_sent && self.ledger.total_inv_harvested() >= 2 {
            // CONTENT: content/scripts/_test/scripts/cheats/cheat_other.rs2:22-23 (~hit 15).
            if interact::cheat(client, "~hit 15").is_sent() {
                self.ledger.hazard.hit_sent = true;
            }
        } else if self.ledger.hazard.mode_switch_sent
            && !self.ledger.hazard.death_sent
            && self.ledger.curr_product_count(self.spec.product_ids) >= 3
        {
            // CONTENT: content/scripts/_test/scripts/cheats/cheat_other.rs2:25-26 (~death).
            if interact::cheat(client, "~death").is_sent() {
                self.ledger.hazard.death_sent = true;
                self.ledger.hazard.awaiting_respawn = true;
            }
        }
    }

    fn apply_status(&mut self, status: &ScriptStatus) {
        let trips = u32::try_from(status_int(status, "trips")).unwrap_or(0);
        self.ledger.status_yielded = u32::try_from(status_int(status, "yielded")).unwrap_or(0);
        self.ledger.status_dropped = u32::try_from(status_int(status, "dropped")).unwrap_or(0);
        self.ledger.status_deaths = u32::try_from(status_int(status, "deaths")).unwrap_or(0);
        self.ledger.status_recoveries =
            u32::try_from(status_int(status, "recoveries")).unwrap_or(0);
        if trips > self.ledger.status_trips {
            self.ledger.status_trips = trips;
            if self.ledger.pending_full_deposit {
                self.ledger.pending_full_deposit = false;
                self.ledger.product_bank_trips = self.ledger.product_bank_trips.saturating_add(1);
                self.ledger.harvested_at_last_return = self.ledger.total_inv_harvested();
            }
        }
    }
}

fn send_cheat(client: &mut Client, command: &str) -> Result<(), String> {
    if interact::cheat(client, command).is_sent() {
        Ok(())
    } else {
        Err(format!("cheat {command:?} refused"))
    }
}

fn scenario_ready_to_stop(kind: ScenarioKind, spec: &ScenarioSpec, ledger: &ShiftLedger) -> bool {
    if !ledger.ingame_ready
        || ledger.modal_open_now
        || ledger.product_bank_trips < spec.required_trips
        || ledger.total_inv_harvested() <= ledger.harvested_at_last_return
    {
        return false;
    }
    match kind {
        ScenarioKind::MiningDirtyPack => {
            ledger.carried(MITHRIL_PICKAXE_ID) == 1 && ledger.status_deaths == 0
        }
        ScenarioKind::FishingMovingSpot => {
            ledger.fish.recovered
                && ledger.carried(FLY_FISHING_ROD_ID) == 1
                && ledger.status_deaths == 0
        }
        ScenarioKind::WoodcuttingShopRelog => {
            ledger.relogs >= 1
                && SHOP_AXES.iter().any(|&id| ledger.carried(id) == 1)
                && ledger.status_deaths == 0
        }
        ScenarioKind::HazardMultitoolUpgrade => {
            ledger.hazard.ate_food
                && ledger.hazard.respawned
                && ledger.status_deaths == 1
                && ledger.status_recoveries == 1
                && ledger.carried(MITHRIL_PICKAXE_ID) == 1
                && ledger.carried(BRONZE_PICKAXE_ID) == 0
        }
    }
}

fn compute_deltas(ledger: &ShiftLedger) -> (BTreeMap<i32, i32>, BTreeMap<i32, i32>, BTreeSet<i32>) {
    let mut ids = BTreeSet::new();
    for map in [
        &ledger.initial_bank,
        &ledger.last_known_bank,
        &ledger.initial_inv,
        &ledger.initial_worn,
        &ledger.curr_inv,
        &ledger.curr_worn,
        &ledger.inv_harvested,
    ] {
        ids.extend(map.keys().copied());
    }
    let mut bank_d = BTreeMap::new();
    let mut inv_d = BTreeMap::new();
    for &id in &ids {
        let b0 = ledger.initial_bank.get(&id).copied().unwrap_or(0);
        let b1 = ledger.last_known_bank.get(&id).copied().unwrap_or(0);
        if b1 != b0 {
            bank_d.insert(id, b1 - b0);
        }
        let i0 = ledger.initial_inv.get(&id).copied().unwrap_or(0)
            + ledger.initial_worn.get(&id).copied().unwrap_or(0);
        let i1 = ledger.carried(id);
        if i1 != i0 {
            inv_d.insert(id, i1 - i0);
        }
    }
    (bank_d, inv_d, ids)
}

fn verify_product_conservation(
    kind: ScenarioKind,
    spec: &ScenarioSpec,
    ledger: &ShiftLedger,
    bank_d: &BTreeMap<i32, i32>,
    inv_d: &BTreeMap<i32, i32>,
) -> Result<(), String> {
    let total_harvested = ledger.total_inv_harvested();
    if total_harvested <= 0 {
        return Err("zero products harvested".into());
    }
    if kind != ScenarioKind::WoodcuttingShopRelog && ledger.chat_harvested != ledger.inv_harvested {
        return Err(format!(
            "chat harvest oracle {:?} != inventory harvest oracle {:?}",
            ledger.chat_harvested, ledger.inv_harvested
        ));
    }
    if kind == ScenarioKind::WoodcuttingShopRelog {
        // CONTENT: woodcut.rs2:181-182 & trees.dbrow:89 (375 tenths XP per oak_logs, UpdateStatEncoder.ts:11).
        let xp_delta = i64::from(ledger.final_xp.saturating_sub(ledger.initial_xp));
        let xp_oaks = i32::try_from((xp_delta * 10 + 9) / 375).unwrap_or(-1);
        if xp_oaks != total_harvested {
            return Err(format!(
                "authoritative XP oak count {xp_oaks} != harvested count {total_harvested}"
            ));
        }
    }
    for &pid in spec.product_ids {
        let harvested = ledger.inv_harvested.get(&pid).copied().unwrap_or(0);
        let b_delta = bank_d.get(&pid).copied().unwrap_or(0);
        let i_delta = inv_d.get(&pid).copied().unwrap_or(0);
        let dropped = ledger.power_dropped.get(&pid).copied().unwrap_or(0);
        let lost = ledger.death_lost.get(&pid).copied().unwrap_or(0);
        if kind != ScenarioKind::HazardMultitoolUpgrade && (dropped != 0 || lost != 0) {
            return Err(format!(
                "unexpected drop/loss on {} ({}): dropped={dropped}, lost={lost}",
                id_to_alias(pid),
                spec.name
            ));
        }
        if b_delta + i_delta + dropped + lost != harvested {
            return Err(format!(
                "conservation mismatch for {}: bank_delta({b_delta}) + inv_delta({i_delta}) + dropped({dropped}) + lost({lost}) != harvested({harvested})",
                id_to_alias(pid)
            ));
        }
    }
    for &cid in spec.clutter_ids {
        let b_delta = bank_d.get(&cid).copied().unwrap_or(0);
        let i_delta = inv_d.get(&cid).copied().unwrap_or(0);
        if b_delta != 1 || i_delta != -1 || ledger.carried(cid) != 0 {
            return Err(format!(
                "clutter {} was not cleanly banked: bank_delta={b_delta}, inv_delta={i_delta}",
                id_to_alias(cid)
            ));
        }
    }
    Ok(())
}

fn verify_scenario_rules(
    kind: ScenarioKind,
    ledger: &ShiftLedger,
    bank_d: &BTreeMap<i32, i32>,
    inv_d: &BTreeMap<i32, i32>,
) -> Result<String, String> {
    match kind {
        ScenarioKind::MiningDirtyPack => {
            if bank_d.get(&MITHRIL_PICKAXE_ID) != Some(&-1)
                || inv_d.get(&MITHRIL_PICKAXE_ID) != Some(&1)
                || bank_d.get(&RUNE_PICKAXE_ID).copied().unwrap_or(0) != 0
            {
                return Err(
                    "mithril_pickaxe bank withdrawal / rune_pickaxe exclusion failed".into(),
                );
            }
            Ok("mithril_pickaxe (bank)".into())
        }
        ScenarioKind::FishingMovingSpot => {
            let total_fish = ledger.total_inv_harvested();
            let feather_net = bank_d.get(&FEATHER_ID).copied().unwrap_or(0)
                + inv_d.get(&FEATHER_ID).copied().unwrap_or(0);
            if bank_d.get(&FLY_FISHING_ROD_ID) != Some(&-1)
                || inv_d.get(&FLY_FISHING_ROD_ID) != Some(&1)
                || -feather_net != total_fish
                || !ledger.fish.recovered
                || ledger.fish.moves == 0
            {
                return Err(format!(
                    "fishing supply/spot proof failed: feather_net={feather_net}, fish={total_fish}, moves={}",
                    ledger.fish.moves
                ));
            }
            Ok("fly_fishing_rod+feather (bank)".into())
        }
        ScenarioKind::WoodcuttingShopRelog => {
            let bought = SHOP_AXES
                .iter()
                .copied()
                .find(|&id| inv_d.get(&id) == Some(&1) && bank_d.get(&id).is_none())
                .ok_or("no shop axe provisioned with zero bank delta")?;
            let coins_net = bank_d.get(&COINS_ID).copied().unwrap_or(0)
                + inv_d.get(&COINS_ID).copied().unwrap_or(0);
            if !(-500..0).contains(&coins_net) || ledger.relogs < 1 {
                return Err(format!(
                    "shop/relog proof failed: coins_net={coins_net}, relogs={}",
                    ledger.relogs
                ));
            }
            Ok(format!("{} (shop)", id_to_alias(bought)))
        }
        ScenarioKind::HazardMultitoolUpgrade => {
            let dropped_sum: i32 = ledger.power_dropped.values().copied().sum();
            let lobster_net = bank_d.get(&LOBSTER_ID).copied().unwrap_or(0)
                + inv_d.get(&LOBSTER_ID).copied().unwrap_or(0);
            if bank_d.get(&MITHRIL_PICKAXE_ID) != Some(&-1)
                || inv_d.get(&MITHRIL_PICKAXE_ID) != Some(&1)
                || inv_d.get(&BRONZE_PICKAXE_ID) != Some(&-1)
                || bank_d.get(&RUNE_PICKAXE_ID).copied().unwrap_or(0) != 0
                || dropped_sum < 25
                || lobster_net >= 0
            {
                return Err(format!(
                    "hazard/upgrade proof failed: dropped={dropped_sum}, lobster_net={lobster_net}, bank_d={bank_d:?}, inv_d={inv_d:?}"
                ));
            }
            Ok("bronze_pickaxe -> mithril_pickaxe (bank upgrade after recovery)".into())
        }
    }
}

fn named_map(raw: &BTreeMap<i32, i32>) -> Map<String, Value> {
    let mut out = Map::new();
    for (&id, &count) in raw {
        out.insert(id_to_alias(id), json!(count));
    }
    out
}

fn build_receipt(
    kind: ScenarioKind,
    spec: &ScenarioSpec,
    ledger: &ShiftLedger,
) -> Result<Value, String> {
    let (bank_d, inv_d, _) = compute_deltas(ledger);
    verify_product_conservation(kind, spec, ledger, &bank_d, &inv_d)?;
    let tool = verify_scenario_rules(kind, ledger, &bank_d, &inv_d)?;
    Ok(json!({
        "scenario": spec.name,
        "skill": spec.skill,
        "resource": spec.resource,
        "start_tile": {
            "x": ledger.start_tile.0,
            "z": ledger.start_tile.1,
            "level": ledger.start_tile.2,
        },
        "end_tile": {
            "x": ledger.end_tile.0,
            "z": ledger.end_tile.1,
            "level": ledger.end_tile.2,
        },
        "elapsed_ticks": ledger.elapsed_ticks,
        "bank_trips": ledger.product_bank_trips,
        "deaths": ledger.status_deaths,
        "relogs": ledger.relogs,
        "tool_provisioned": tool,
        "harvested_counts": named_map(&ledger.inv_harvested),
        "bank_deltas": named_map(&bank_d),
        "inv_deltas": named_map(&inv_d),
        "power_dropped_counts": named_map(&ledger.power_dropped),
        "death_lost_counts": named_map(&ledger.death_lost),
        "fish_spot_moves": ledger.fish.moves,
        "recoveries": ledger.status_recoveries,
        "conservation_ok": true,
        "pass": true,
    }))
}

fn configure_power_to_bank(
    play: &host::Play,
    account: &str,
    base_settings: &Map<String, Value>,
) -> Result<(), String> {
    let run = play
        .script_native_run(account)
        .ok_or("missing native run for Power->Bank switch")?;
    let rev = play
        .script_native_settings_revision(account)
        .and_then(|r| r.checked_add(1))
        .ok_or("missing settings revision for Power->Bank switch")?;
    let mut next = base_settings.clone();
    next.insert("disposition".into(), json!("Bank"));
    let prep = play
        .script_prepare_config(script::CompiledId("Gatherer"), rev, Arc::new(next))
        .map_err(|err| format!("prepare Power->Bank failed: {err}"))?;
    let identity = prep.identity();
    let config = prep
        .join()
        .map_err(|_| "Power->Bank join panicked".to_owned())?
        .map_err(|err| format!("Power->Bank prepare error: {err}"))?
        .commit(identity)
        .map_err(|err| format!("Power->Bank commit error: {err}"))?;
    let delivery = play.script_configure_compiled(account, config, run);
    if !matches!(
        delivery,
        script::CompiledDelivery::Applied | script::CompiledDelivery::PendingBoundary
    ) {
        return Err(format!("unexpected Power->Bank delivery: {delivery:?}"));
    }
    Ok(())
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
    let receipt_dir = if evidence_base
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == scenario_name)
    {
        evidence_base
    } else {
        evidence_base.join(scenario_name)
    };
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
    let names = host::mint_live_names(1);
    let entries = host::mint_live_entries(&names);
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

fn poll_until_done(
    kind: ScenarioKind,
    spec: &ScenarioSpec,
    play: &host::Play,
    account: &str,
    state: &Arc<Mutex<SlotRunner>>,
) -> Result<(), String> {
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
                return Err(format!("{} blocked: {:?}", spec.name, status.failure));
            }
        }
        let (phase, slot_err, switch_due, ready_to_stop) = {
            let mut slot = state.lock().map_err(|_| "slot mutex poisoned")?;
            if let Some(status) = &native_status {
                slot.apply_status(status);
            }
            let switch_due = kind == ScenarioKind::HazardMultitoolUpgrade
                && slot.ledger.hazard.ate_food
                && slot.ledger.status_dropped >= 25
                && !slot.ledger.hazard.mode_switch_sent;
            let done = started && scenario_ready_to_stop(kind, spec, &slot.ledger);
            (slot.phase, slot.error.clone(), switch_due, done)
        };
        if let Some(err) = slot_err {
            return Err(format!("{} slot error: {err}", spec.name));
        }
        if !started && phase == PrepPhase::Ready {
            {
                let mut slot = state.lock().map_err(|_| "slot mutex poisoned")?;
                slot.phase = PrepPhase::Running;
            }
            play.script_start(
                account,
                script::CompiledId("Gatherer"),
                spec.settings.clone(),
            )
            .map_err(|err| format!("{} Start failed: {err}", spec.name))?;
            started = true;
        }
        if switch_due {
            configure_power_to_bank(play, account, &spec.settings)?;
            let mut slot = state.lock().map_err(|_| "slot mutex poisoned")?;
            slot.ledger.hazard.mode_switch_sent = true;
        }
        if ready_to_stop {
            return Ok(());
        }
        let limit = if started { run_limit } else { prep_limit };
        if Instant::now() >= limit {
            let slot = state.lock().map_err(|_| "slot mutex poisoned")?;
            return Err(format!(
                "{} timed out (phase={:?}, trips={}, yielded={}, fish_moves={}, relogs={}, deaths={}, status={:?})",
                spec.name,
                slot.phase,
                slot.ledger.product_bank_trips,
                slot.ledger.total_inv_harvested(),
                slot.ledger.fish.moves,
                slot.ledger.relogs,
                slot.ledger.status_deaths,
                native_status.as_ref().map(|s| (s.phase, &s.fields)),
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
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
    let temp = TempRoot(std::env::temp_dir().join(format!("274bot-ge2e-{}-{stamp}", spec.name)));
    std::fs::create_dir_all(&temp.0).map_err(|err| err.to_string())?;
    let paths = resolve_env_paths(spec.name, &temp.0)?;
    let template = bind_template(&paths, &temp.0)?;
    let (account, profile) = mint_account()?;
    let arm = SlotArm::new(274_289_901, true);
    let state = Arc::new(Mutex::new(SlotRunner::new(kind, Arc::clone(&arm))));
    let frame_state = Arc::clone(&state);
    let frame_account = account.clone();
    // ENGINE: pass mainland=false so play_slots does not re-teleport on Scenario 3's mid-shift relog.
    let mut play = host::run_with_template(
        template,
        false,
        Vec::new(),
        |_| (None, None),
        move |client, username, frame| {
            if username != frame_account {
                return;
            }
            let mut slot = frame_state.lock().expect("slot runner mutex");
            slot.on_frame(client, frame.hold);
        },
    )?;
    play.try_spawn_slot(profile, None, None, Some(arm))?;
    let mut logout_guard = CleanLogoutGuard {
        play: &play,
        account: &account,
        label: spec.name,
        attempted: false,
    };
    let outcome = poll_until_done(kind, &spec, &play, &account, &state);
    play.script_stop(&account);
    std::thread::sleep(SETTLE_AFTER_STOP);
    outcome?;
    let ledger = state
        .lock()
        .map_err(|_| "slot mutex poisoned")?
        .ledger
        .clone();
    let receipt = build_receipt(kind, &spec, &ledger)?;
    let receipt_path = paths.receipt_dir.join("gatherer-e2e-receipt.json");
    let formatted = serde_json::to_string_pretty(&receipt).map_err(|err| err.to_string())?;
    std::fs::write(&receipt_path, format!("{formatted}\n")).map_err(|err| err.to_string())?;
    println!(
        "GATHERER_E2E_RECEIPT path={} receipt={}",
        receipt_path.display(),
        receipt
    );
    logout_guard.logout()
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn gatherer_e2e_mining_dirty_pack_bank_tool_shift() {
    run_e2e_scenario(ScenarioKind::MiningDirtyPack).expect("mining dirty-pack shift pass");
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn gatherer_e2e_fishing_supply_and_moving_spot_shift() {
    run_e2e_scenario(ScenarioKind::FishingMovingSpot).expect("fishing moving-spot shift pass");
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn gatherer_e2e_woodcutting_shop_buy_and_relog_shift() {
    run_e2e_scenario(ScenarioKind::WoodcuttingShopRelog).expect("woodcutting shop+relog pass");
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn gatherer_e2e_hazard_or_multitool_upgrade_shift() {
    run_e2e_scenario(ScenarioKind::HazardMultitoolUpgrade)
        .expect("hazard + multitool upgrade shift pass");
}
