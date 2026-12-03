//! Gatherer tool-buy and park cells use R289; the Knife pickaxe cell uses Engine A.
//!
//! G1 prepares only the account's bank, stats and starting position. A native
//! bank open establishes `Session` memory; the account then teleports to a
//! real resource site and the ordinary Gatherer card performs its shop, wear
//! and gather actions. No NPC, shop stock, tree, fishing spot, XP or product
//! is spawned. Fishing catches and woodcutting products are recorded when
//! naturally observed but are not pass criteria: the content's random success
//! roll is never an oracle.
//!
//! The Harpoon cells use Catherby's real Harpoon spot and a real R289 fishing
//! gear shop: Harry in Catherby, or Gerrant in Port Sarim when the product's
//! designed placement fallback moves there. The axe cell uses the existing
//! Draynor bank-trip origin, Bob's stocked axe shop and nearby real normal
//! trees. `buyTools` is omitted to exercise its default-on value.
//! The Knife pickaxe cell uses a real Copper rock in the Dwarven Mine and Nurmof's shop.
//! The two G2 cells first park a no-coins Gatherer, then exercise account-only
//! supply arrival plus Resume, or an explicit relog with no wake and no trip.
//!
//! `LIVE=1 BOT_CPU=1 BOT_LIVE_NAME_PREFIX=gsh GATHERER_GAME_PORT=47594 GATHERER_HTTP_PORT=3080 GATHERER_NAV_PACK=<pack> GATHERER_ENGINE_DIR=<engine> GATHERER_CATALOG_ROOT=<catalog> BOT_CACHE_DIR=<unpack-root>/<version> CLIENT_UNPACK_DIR=<unpack-root> LIVE_EVIDENCE_DIR=/Volumes/dev-scratch/274bot-evidence/GATHERER-SHOP isohome cargo test -p host-play --features live-harness,test-support --lib gather_tool_buy_live:: -- --ignored --nocapture --test-threads=1`

//! Bob's 5 Iron axes at baseline stock (lumbridge.inv stock3) cost 56 gp each
//! (axes.obj [iron_axe]); Bob sells at 1000 with delta 20 (lumbridge.npc).
//! With Attack 1, steel is not wieldable (tier5.rs2) while Iron is (tier1.rs2);
//! Woodcutting has no axe-use level gate. At stock 5, Iron axe quote is 56 gp;
//! after one unit, stock 4 quotes 57 gp, so the two-chunk reserve is 113 gp.
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::task::Poll;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use api::bank_memory::Origin;
use api::game_data::SelectedGameData;
use api::named_banks::{BankPreferences, NamedBankFacts};
use api::service_pick::ShopKeeperFacts;
use api::snapshot::{GameSnapshot, WorldTile};
use api::tick_health::{TickHealth, TickHealthReceipt};
use parking_lot::Mutex;
use script::bank::{Close, Open, OpenArgs, Select, SelectArgs};
use script::native::{
    ActionHandle, NativePhase, NativeTick, Script, ScriptFailure, ScriptFlow, ScriptStatus,
    StatusValue, WalkOptions,
};
use serde_json::{json, Value};
use vault::{Profile, ProfileSettings};

use super::bank_core_live::{
    check_prerequisites, frame, live_profile, Cell, Prep, DRAYNOR, PREPARATION_DEADLINE,
};
use super::combat_proof::{
    self, CaptureRegistration, CombatCapture, DriverPacketCounts, MAX_DRIVER_PACKETS_PER_TICK,
};
use super::{run_with_template, tele_args, SharedClientTemplate};

const PROFILE: &str = "local-289";
const ENGINE_L_GAME_PORT: u16 = 47_594;
const ENGINE_L_HTTP_PORT: u16 = 3_080;
const ENGINE_A_GAME_PORT: u16 = 44_594;
const ENGINE_A_HTTP_PORT: u16 = 1_080;
const CELL_BOUND: Duration = Duration::from_secs(600);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const COIN_ID: i32 = 995;
const HARPOON_ID: i32 = 311;
const IRON_AXE_ID: i32 = 1349;
const PICKAXE_KNIFE_SEED: &[&str] = &[
    "setstat mining 41",
    "setstat attack 40",
    "setstat defence 99",
    "setstat hitpoints 99",
    "give knife 1",
    "give logs 3",
    "givebank coins 50000",
];
const HARPOON_SEED: &[&str] = &[
    "setstat fishing 35",
    "setstat defence 99",
    "setstat hitpoints 99",
    "givebank coins 50",
];
const NO_COINS_SEED: &[&str] = &[
    "setstat fishing 35",
    "setstat defence 99",
    "setstat hitpoints 99",
];
const AXE_SEED: &[&str] = &[
    "setstat woodcutting 1",
    "setstat attack 1",
    "setstat defence 99",
    "setstat hitpoints 99",
    "givebank coins 500",
];
const HARRY_CATHERBY: WorldTile = WorldTile {
    x: 2_834,
    z: 3_445,
    level: 0,
};
/// Existing live Gatherer bank-trip origin; no tree is seeded at this site.
const TREE_START: WorldTile = WorldTile {
    x: 3_017,
    z: 3_170,
    level: 0,
};
const CATHERBY_HARPOON_START: WorldTile = WorldTile {
    x: 2_840,
    z: 3_436,
    level: 0,
};
const NURMOF_DWARVEN_MINE: WorldTile = WorldTile {
    x: 2_998,
    z: 9_844,
    level: 0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
enum Case {
    Harpoon,
    NoCoins,
    AxeWear,
    PickaxeKnife,
}

impl Case {
    const fn name(self) -> &'static str {
        match self {
            Self::Harpoon => "gatherer_tool_buy_harpoon",
            Self::NoCoins => "gatherer_tool_buy_no_coins",
            Self::AxeWear => "gatherer_tool_buy_axe_wear",
            Self::PickaxeKnife => "gatherer_tool_buy_pickaxe_knife",
        }
    }

    const fn is_axe(self) -> bool {
        matches!(self, Self::AxeWear)
    }

    const fn is_mining(self) -> bool {
        matches!(self, Self::PickaxeKnife)
    }

    const fn uses_loc(self) -> bool {
        self.is_axe() || self.is_mining()
    }

    const fn needs_wield(self) -> bool {
        self.uses_loc()
    }

    const fn skill(self) -> &'static str {
        match self {
            Self::Harpoon | Self::NoCoins => "Fishing",
            Self::AxeWear => "Woodcutting",
            Self::PickaxeKnife => "Mining",
        }
    }

    fn start(self, data: &SelectedGameData) -> WorldTile {
        match self {
            Self::Harpoon | Self::NoCoins => CATHERBY_HARPOON_START,
            Self::AxeWear => TREE_START,
            Self::PickaxeKnife => {
                let region = data
                    .gather_site("Mining", "mining.dwarven_mine.underground")
                    .expect("R289 selected data has the Dwarven Mine site")
                    .region;
                WorldTile {
                    x: i32::try_from((i64::from(region.min_x) + i64::from(region.max_x)) / 2)
                        .expect("Dwarven Mine site x is a world coordinate"),
                    z: i32::try_from((i64::from(region.min_z) + i64::from(region.max_z)) / 2)
                        .expect("Dwarven Mine site z is a world coordinate"),
                    level: region.level,
                }
            }
        }
    }

    const fn coin_seed(self) -> i32 {
        match self {
            Self::Harpoon => 50,
            Self::NoCoins => 0,
            Self::AxeWear => 500,
            Self::PickaxeKnife => 50_000,
        }
    }

    const fn seed(self) -> &'static [&'static str] {
        match self {
            Self::Harpoon => HARPOON_SEED,
            Self::NoCoins => NO_COINS_SEED,
            Self::AxeWear => AXE_SEED,
            Self::PickaxeKnife => PICKAXE_KNIFE_SEED,
        }
    }

    const fn content_window(self) -> u64 {
        match self {
            // rarefish.rs2:123-138 sets action_delay to map_clock + 5.
            Self::Harpoon | Self::NoCoins => 5,
            // woodcut.rs2:55-61 sets the first tree chop delay to +3.
            Self::AxeWear => 3,
            // Adamant mining_rate is 3 (`pickaxes.obj:104-129`); copper succeeds
            // at 128/400 (`mine.dbrow:23-34`), so 20 rolls leave under 0.1% miss.
            Self::PickaxeKnife => 60,
        }
    }

    const fn method(self) -> &'static str {
        match self {
            Self::AxeWear => "woodcutting.normal",
            Self::PickaxeKnife => "Knife",
            Self::Harpoon | Self::NoCoins => "fishing.rarefish.op3",
        }
    }

    const fn item_alias(self) -> &'static str {
        match self {
            Self::AxeWear => "iron_axe",
            Self::PickaxeKnife => "adamant_pickaxe",
            Self::Harpoon | Self::NoCoins => "harpoon",
        }
    }

    const fn keeper(self) -> &'static str {
        match self {
            Self::AxeWear => "bob",
            Self::PickaxeKnife => "nurmof",
            Self::Harpoon | Self::NoCoins => "harry",
        }
    }

    const fn keeper_tile(self) -> Option<WorldTile> {
        match self {
            Self::Harpoon | Self::NoCoins => Some(HARRY_CATHERBY),
            Self::PickaxeKnife => Some(NURMOF_DWARVEN_MINE),
            Self::AxeWear => None,
        }
    }

    const fn gather_action(self) -> &'static str {
        match self {
            Self::AxeWear => "Chop down",
            Self::PickaxeKnife => "Mine",
            Self::Harpoon | Self::NoCoins => "Harpoon",
        }
    }

    const fn gather_object(self) -> &'static str {
        match self {
            Self::AxeWear => "Tree",
            Self::PickaxeKnife => "Rocks",
            Self::Harpoon | Self::NoCoins => "Fishing spot",
        }
    }

    const fn engine_name(self) -> &'static str {
        if self.is_mining() {
            "A"
        } else {
            "L"
        }
    }

    const fn game_port(self) -> u16 {
        if self.is_mining() {
            ENGINE_A_GAME_PORT
        } else {
            ENGINE_L_GAME_PORT
        }
    }

    const fn http_port(self) -> u16 {
        if self.is_mining() {
            ENGINE_A_HTTP_PORT
        } else {
            ENGINE_L_HTTP_PORT
        }
    }

    const fn game_port_text(self) -> &'static str {
        if self.is_mining() {
            "44594"
        } else {
            "47594"
        }
    }

    const fn http_port_text(self) -> &'static str {
        if self.is_mining() {
            "1080"
        } else {
            "3080"
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
struct ItemFact {
    alias: String,
    id: i32,
    name: String,
}

#[derive(Debug, Clone, serde::Serialize)]
struct KeeperFact {
    config: String,
    name: String,
    id: i32,
    placement_tile: WorldTile,
    access_tiles: Vec<WorldTile>,
}

/// One accessible pinned placement that stocks the cell's tool. The product's
/// own candidate set (`ShopKeeperFacts::candidates_for`, the same rows
/// `vendor::eligible_indices` ranks) picks among exactly these, so a Trade
/// that resolves to any of them is a real vendor rather than a guess at a
/// wandering keeper's tile.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct ShopPlacement {
    keeper_config: String,
    keeper_name: String,
    keeper_id: i32,
    placement_tile: WorldTile,
    access_tiles: Vec<WorldTile>,
    baseline: i32,
    cost: i32,
    sell: i32,
    delta: i32,
    quote: i64,
    reserve: i64,
}

#[derive(Debug, Clone)]
struct Fixture {
    coins: ItemFact,
    tool: ItemFact,
    /// The cell's pinned keeper (Harry for the fishing cells, Bob for the axe).
    keeper: KeeperFact,
    /// The pinned keeper's placement row; the receipt's shop facts.
    primary: ShopPlacement,
    /// Every accessible placement stocking the tool, in candidate order.
    placements: Vec<ShopPlacement>,
}

fn item_fact(data: &SelectedGameData, alias: &str) -> Result<ItemFact, String> {
    let item = data
        .item_by_alias(alias)
        .ok_or_else(|| format!("R289 selected data has no item alias {alias:?}"))?;
    let name = item
        .name
        .as_deref()
        .ok_or_else(|| format!("R289 selected item alias {alias:?} has no name"))?;
    Ok(ItemFact {
        alias: alias.to_owned(),
        id: item.id,
        name: name.to_owned(),
    })
}

fn keeper_fact(
    keepers: &ShopKeeperFacts,
    config: &str,
    required_tile: Option<WorldTile>,
) -> Result<KeeperFact, String> {
    let row = keepers
        .rows()
        .iter()
        .find(|row| {
            row.keeper.keeper_config == config
                && required_tile.is_none_or(|tile| row.tile == tile)
                && !row.access().is_empty()
        })
        .ok_or_else(|| format!("R289 selected shop facts have no accessible {config} placement"))?;
    Ok(KeeperFact {
        config: row.keeper.keeper_config.to_owned(),
        name: row.keeper.keeper_name.to_owned(),
        id: row.keeper.keeper_id,
        placement_tile: row.tile,
        access_tiles: row.access().to_vec(),
    })
}

fn fixture(
    case: Case,
    data: &SelectedGameData,
    keepers: &ShopKeeperFacts,
) -> Result<Fixture, String> {
    let coins = item_fact(data, "coins")?;
    let tool = item_fact(data, case.item_alias())?;
    let keeper = keeper_fact(keepers, case.keeper(), case.keeper_tile())?;
    let vendor = api::shop_facts::vendor_by_keeper_config(data, case.keeper(), tool.id)
        .map_err(|error| format!("shop facts: {error:?}"))?
        .ok_or_else(|| format!("pinned {} shop has no {} row", case.keeper(), tool.alias))?;
    if vendor.keeper_id != keeper.id || vendor.keeper_name != keeper.name {
        return Err(format!(
            "selected {} placement and shop keeper identity disagree",
            case.keeper()
        ));
    }
    // The product's eligible set: every accessible placement whose shop
    // stocks the tool (`ShopKeeperFacts::candidates_for`). A designed vendor
    // fallback moves between these placements, so the oracle accepts exactly
    // this set and never a single keeper's wander tile.
    let mut placements = Vec::new();
    for candidate in keepers.candidates_for(data, tool.id, false) {
        let row = &keepers.rows()[usize::from(candidate.index)];
        let item = row
            .keeper
            .record
            .items
            .iter()
            .find(|item| item.obj == tool.alias)
            .ok_or_else(|| {
                format!(
                    "candidate {} placement has no {} stock row",
                    row.keeper.keeper_config, tool.alias
                )
            })?;
        let quote = api::shop_facts::quote(row.keeper.record, item, 1, item.baseline);
        placements.push(ShopPlacement {
            keeper_config: row.keeper.keeper_config.to_owned(),
            keeper_name: row.keeper.keeper_name.to_owned(),
            keeper_id: row.keeper.keeper_id,
            placement_tile: row.tile,
            access_tiles: row.access().to_vec(),
            baseline: item.baseline,
            cost: item.cost,
            sell: row.keeper.record.sell,
            delta: row.keeper.record.delta,
            quote,
            reserve: quote.saturating_add(api::shop_facts::quote(
                row.keeper.record,
                item,
                1,
                item.baseline.saturating_sub(1),
            )),
        });
    }
    let primary = placements
        .iter()
        .find(|placement| {
            placement.keeper_id == keeper.id && placement.placement_tile == keeper.placement_tile
        })
        .cloned()
        .ok_or_else(|| {
            format!(
                "pinned {} placement {:?} is not among the product's {} candidates: {placements:?}",
                keeper.name, keeper.placement_tile, tool.alias
            )
        })?;
    Ok(Fixture {
        coins,
        tool,
        keeper,
        primary,
        placements,
    })
}

fn settings(case: Case) -> serde_json::Map<String, Value> {
    let Value::Object(mut bag) = json!({
        "skill": case.skill(),
        "woodcuttingResources": if case.is_axe() { vec!["normal"] } else { Vec::<&str>::new() },
        "fishingMethod": case.method(),
        "targetPreference": "Nearest",
        "location": "Start",
        "radius": 12,
        "disposition": "Bank",
        "bank": "Nearest",
        "coinTarget": 0,
        "allowTeleports": false,
        "allowWilderness": false,
        "deathPolicy": "Stop",
    }) else {
        unreachable!("a JSON object literal")
    };
    if case.is_axe() || case.is_mining() {
        bag.remove("fishingMethod");
    }
    if case.is_mining() {
        bag.insert("miningResources".into(), json!(["copper"]));
        bag.insert("tickMethod".into(), json!("Knife"));
    }
    // Omit this field: the default-on value is the subject of these cells.
    bag.remove("buyTools");
    bag
}

#[test]
fn tick_health_receipt_accepts_engine_l_cadence_and_rejects_engine_q() {
    for (milliseconds, accepted) in [(600_u64, true), (300_u64, false)] {
        let start = Instant::now();
        let mut health = TickHealth::default();
        for generation in 1..=12_u64 {
            health.observe(
                1,
                generation,
                0,
                start + Duration::from_millis((generation - 1) * milliseconds),
                None,
            );
        }
        let receipt = health.receipt();
        assert_eq!(receipt.clean_interval_samples, 11);
        assert_eq!(receipt.median_ms, Some(milliseconds));
        assert_eq!(
            receipt
                .median_ms
                .is_some_and(|median| (570..=630).contains(&median)),
            accepted
        );
    }
}

#[test]
fn tick_health_receipt_keeps_batched_coverage_separate_from_clean_intervals() {
    let start = Instant::now();
    let mut health = TickHealth::default();
    health.observe(1, 1, 0, start, None);
    health.observe(1, 3, 0, start + Duration::from_millis(1_200), None);
    let batch = health.receipt();
    assert_eq!(batch.packet_delta, 2);
    assert_eq!(batch.coalesced_observations, 1);
    assert_eq!(batch.clean_interval_samples, 0);
    assert_eq!(batch.median_ms, None);

    for offset in 1..=11_u64 {
        health.observe(
            1,
            3 + offset,
            0,
            start + Duration::from_millis(1_200 + offset * 600),
            None,
        );
    }
    let receipt = health.receipt();
    assert_eq!(receipt.clean_interval_samples, 11);
    assert_eq!(receipt.median_ms, Some(600));
    assert_eq!(receipt.total_coalesced_observations, 1);
}

#[test]
fn tick_health_receipt_does_not_publish_median_before_eleven_clean_intervals() {
    for clean_intervals in 0..11_u64 {
        let start = Instant::now();
        let mut health = TickHealth::default();
        health.observe(1, 1, 0, start, None);
        for offset in 1..=clean_intervals {
            health.observe(
                1,
                1 + offset,
                0,
                start + Duration::from_millis(offset * 600),
                None,
            );
        }
        let receipt = health.receipt();
        assert_eq!(receipt.clean_interval_samples, clean_intervals as usize);
        assert_eq!(receipt.median_ms, None);
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
struct PrimeTrace {
    before_origin: Option<String>,
    before_rows: Option<Vec<(i32, i32)>>,
    opened_origin: Option<String>,
    opened_rows: Option<Vec<(i32, i32)>>,
    open_generation: Option<u64>,
    closed: bool,
    complete: bool,
    failure: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
enum ParkTransition {
    None,
    Resume,
    Relog,
}

impl ParkTransition {
    const fn scenario_name(self, case: Case) -> &'static str {
        match (case, self) {
            (Case::NoCoins, Self::Resume) => "gatherer_park_then_resume",
            (Case::NoCoins, Self::Relog) => "gatherer_park_relog",
            (_, Self::None) => case.name(),
            _ => "invalid_gatherer_park_transition",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
struct ParkObservation {
    run_slot: Option<u64>,
    run_generation: Option<u64>,
    run_session: Option<u64>,
    phase: Option<String>,
    phase_label: Option<String>,
    slot_state: Option<String>,
    slot_running: Option<bool>,
    want_run: Option<bool>,
    host_up: Option<bool>,
    failure: Option<String>,
    block_reason: Option<String>,
    bank_seen: Option<String>,
    bank_origin: Option<String>,
    bank_rows: Option<Vec<(i32, i32)>>,
    bank_open: Option<bool>,
    session_generation: Option<u64>,
    tool_in_pack: Option<i64>,
    coins_in_pack: Option<i64>,
    no_walk: Option<bool>,
    no_bank_trip: Option<bool>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
struct ParkLifecycleTrace {
    initial: Option<ParkObservation>,
    pause_requested: bool,
    pause_observed: bool,
    supply_command: Option<String>,
    supply_observed: bool,
    resume_requested: bool,
    resume_observed: bool,
    logout_requested: bool,
    logout_observed: bool,
    relog_requested: bool,
    relog_observed: bool,
    after_relog: Option<ParkObservation>,
    relog_observations: Vec<ParkObservation>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
struct LiveTrace {
    clock: TickHealthReceipt,
    frames: Vec<Value>,
    prime: PrimeTrace,
    park_lifecycle: ParkLifecycleTrace,
    start_requested: bool,
    finish_requested: bool,
    start_session: Option<u64>,
    start_player_info: Option<u64>,
    start_game_tick: Option<u32>,
    start_tile: Option<(i32, i32, i32)>,
    start_bank_origin: Option<String>,
    start_bank_rows: Option<Vec<(i32, i32)>>,
    start_inventory: Option<Value>,
    start_equipment: Option<Value>,
    start_server_closes: Option<u64>,
    start_action_index: Option<usize>,
    start_baseline_recorded: bool,
    final_phase: Option<String>,
    final_phase_label: Option<String>,
    final_slot_state: Option<String>,
    final_slot_running: Option<bool>,
    final_failure: Option<String>,
    final_block_reason: Option<String>,
    final_bank_open: Option<bool>,
    final_shop_open: Option<bool>,
    final_bank_origin: Option<String>,
    final_bank_rows: Option<Vec<(i32, i32)>>,
    park_no_walk: Option<bool>,
    gather_action: Option<Value>,
    content_window_end_tick: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrimeStep {
    Record,
    Select,
    Open,
    Close,
    Done,
}

struct BankPrimer {
    facts: Arc<NamedBankFacts>,
    bank_name: Arc<str>,
    expected_rows: Vec<(i32, i32)>,
    trace: Arc<Mutex<LiveTrace>>,
    cell: Arc<Mutex<Cell>>,
    step: PrimeStep,
    select: Option<ActionHandle<Select>>,
    open: Option<ActionHandle<Open>>,
    close: Option<ActionHandle<Close>>,
    access: Option<Arc<script::bank::BankStandAccess>>,
}

impl BankPrimer {
    fn blocked(&mut self, message: impl Into<String>) -> ScriptFlow {
        let message = message.into();
        self.trace.lock().prime.failure = Some(message.clone());
        self.cell.lock().fail(message.clone());
        ScriptFlow::Blocked(ScriptFailure {
            code: "gatherer-tool-buy-bank-prime".into(),
            message: message.into(),
        })
    }
}

fn origin_name(origin: Origin) -> String {
    format!("{origin:?}")
}

impl Script for BankPrimer {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        match self.step {
            PrimeStep::Done => Ok(ScriptFlow::Complete),
            PrimeStep::Record => {
                let Some(memory) = tick.cx.snapshot().bank_memory() else {
                    return Ok(self.blocked("the initial frame carries no bank memory"));
                };
                let origin = memory.origin();
                let rows = memory.rows().to_vec();
                self.trace.lock().prime.before_origin = Some(origin_name(origin));
                self.trace.lock().prime.before_rows = Some(rows.clone());
                if origin != Origin::Unknown || !rows.is_empty() {
                    return Ok(self.blocked(format!(
                        "fresh account did not begin Unknown/empty: {origin:?} {rows:?}"
                    )));
                }
                self.step = PrimeStep::Select;
                Ok(ScriptFlow::Continue)
            }
            PrimeStep::Select => {
                if self.select.is_none() {
                    let args = SelectArgs {
                        facts: Arc::clone(&self.facts),
                        from: DRAYNOR,
                        preferences: BankPreferences {
                            use_mage_bank: false,
                            use_zanaris_bank: false,
                        },
                        options: WalkOptions::default(),
                        explicit: Some(Arc::clone(&self.bank_name)),
                        allow_air_fallback: false,
                        return_to: None,
                    };
                    match tick.actions.begin::<Select>(args, &mut tick.cx) {
                        Ok(handle) => self.select = Some(handle),
                        Err(error) => return Ok(self.blocked(format!("Select begin: {error:?}"))),
                    }
                    return Ok(ScriptFlow::Continue);
                }
                match tick
                    .actions
                    .poll(self.select.as_ref().expect("Select handle"), &mut tick.cx)
                {
                    Poll::Pending => Ok(ScriptFlow::Continue),
                    Poll::Ready(Err(error)) => Ok(self.blocked(format!("Select: {error:?}"))),
                    Poll::Ready(Ok(selected)) => {
                        self.select = None;
                        let Some(access) = selected.access else {
                            return Ok(self.blocked("Select returned no bank access"));
                        };
                        self.access = Some(access);
                        self.step = PrimeStep::Open;
                        Ok(ScriptFlow::Continue)
                    }
                }
            }
            PrimeStep::Open => {
                if self.open.is_none() {
                    let Some(access) = self.access.clone() else {
                        return Ok(self.blocked("Open has no selected stand"));
                    };
                    match tick
                        .actions
                        .begin::<Open>(OpenArgs { access }, &mut tick.cx)
                    {
                        Ok(handle) => self.open = Some(handle),
                        Err(error) => return Ok(self.blocked(format!("Open begin: {error:?}"))),
                    }
                    return Ok(ScriptFlow::Continue);
                }
                match tick
                    .actions
                    .poll(self.open.as_ref().expect("Open handle"), &mut tick.cx)
                {
                    Poll::Pending => Ok(ScriptFlow::Continue),
                    Poll::Ready(Err(error)) => Ok(self.blocked(format!("Open: {error:?}"))),
                    Poll::Ready(Ok(())) => {
                        self.open = None;
                        let snapshot = tick.cx.snapshot();
                        let Some(memory) = snapshot.bank_memory() else {
                            return Ok(self.blocked("open frame carries no bank memory"));
                        };
                        let origin = memory.origin();
                        let rows = memory.rows().to_vec();
                        self.trace.lock().prime.opened_origin = Some(origin_name(origin));
                        self.trace.lock().prime.opened_rows = Some(rows.clone());
                        self.trace.lock().prime.open_generation = Some(memory.generation());
                        if origin != Origin::Session || rows != self.expected_rows {
                            return Ok(self.blocked(format!(
                                "open did not observe the exact Session seed: {origin:?} {rows:?}, expected {:?}",
                                self.expected_rows
                            )));
                        }
                        self.step = PrimeStep::Close;
                        Ok(ScriptFlow::Continue)
                    }
                }
            }
            PrimeStep::Close => {
                if self.close.is_none() {
                    match tick.actions.begin::<Close>((), &mut tick.cx) {
                        Ok(handle) => self.close = Some(handle),
                        Err(error) => return Ok(self.blocked(format!("Close begin: {error:?}"))),
                    }
                    return Ok(ScriptFlow::Continue);
                }
                match tick
                    .actions
                    .poll(self.close.as_ref().expect("Close handle"), &mut tick.cx)
                {
                    Poll::Pending => Ok(ScriptFlow::Continue),
                    Poll::Ready(Err(error)) => Ok(self.blocked(format!("Close: {error:?}"))),
                    Poll::Ready(Ok(())) => {
                        self.close = None;
                        let closed = tick
                            .cx
                            .snapshot()
                            .bank_session()
                            .is_some_and(|session| !session.value.open);
                        self.trace.lock().prime.closed = closed;
                        self.trace.lock().prime.complete = closed;
                        if !closed {
                            return Ok(self.blocked("the bank remained open after Close"));
                        }
                        self.step = PrimeStep::Done;
                        Ok(ScriptFlow::Complete)
                    }
                }
            }
        }
    }
}

fn frame_value(snapshot: &GameSnapshot, session: u64, player_info: u64) -> Value {
    let mut value = combat_proof::snapshot_facts(snapshot, None);
    let shop = snapshot.shop();
    value["session_generation"] = json!(session);
    value["player_info_generation"] = json!(player_info);
    value["bank_open"] = json!(snapshot.bank_component_id() >= 0);
    value["shop_open"] = json!(shop.open);
    value["shop_server_closes"] = json!(shop.server_closes);
    value["nearby_locs"] = json!(snapshot
        .locs()
        .iter()
        .filter(|loc| loc.distance <= 12)
        .map(|loc| json!({
            "id": loc.id,
            "name": loc.name,
            "tile": loc.tile,
            "distance": loc.distance,
            "actions": loc.actions,
        }))
        .collect::<Vec<_>>());
    value
}

fn count_rows(rows: &Value, item_id: i64) -> i64 {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["id"].as_i64() == Some(item_id))
        .map(|row| row["count"].as_i64().unwrap_or(0))
        .sum()
}

fn held_total(snapshot: &Value, item_id: i64) -> i64 {
    count_rows(&snapshot["inventory"], item_id) + count_rows(&snapshot["equipment"], item_id)
}

fn debug_field<'a>(debug: &'a str, field: &str) -> Option<&'a str> {
    let marker = format!("{field}: ");
    let start = debug.find(&marker)?.checked_add(marker.len())?;
    let rest = &debug[start..];
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(rest[..end].trim())
}

fn debug_number(debug: &str, field: &str) -> Option<i64> {
    debug_field(debug, field)?.parse().ok()
}

#[derive(Debug, Clone)]
struct BuyButton {
    sequence: u64,
    tick: u64,
    item_id: i64,
    chunk: i64,
    accepted: bool,
    decoded: bool,
    wire_opcodes: Vec<i64>,
    action_index: usize,
    before: i64,
    coins_before: i64,
}

fn buy_button(action: &Value, action_index: usize) -> Option<BuyButton> {
    let debug = action["request"]["debug"].as_str()?;
    if !debug.starts_with("ShopButton {") || !debug.contains("kind: \"buy\"") {
        return None;
    }
    Some(BuyButton {
        sequence: action["sequence"].as_u64()?,
        tick: action["snapshot_tick"]
            .as_u64()
            .or_else(|| action["tick"].as_u64())?,
        item_id: debug_number(debug, "id")?,
        chunk: debug_number(debug, "chunk")?,
        accepted: action["accepted"].as_bool().unwrap_or(false),
        decoded: action["wire_decoded"].as_bool().unwrap_or(false),
        wire_opcodes: action["wire_opcodes"]
            .as_array()
            .map(|rows| rows.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default(),
        action_index,
        before: count_rows(&action["snapshot"]["inventory"], debug_number(debug, "id")?),
        coins_before: count_rows(&action["snapshot"]["inventory"], i64::from(COIN_ID)),
    })
}

fn button_analysis(
    actions: &[Value],
    frames: &[Value],
    tool_id: i32,
    expected_buttons: usize,
) -> (Vec<Value>, Vec<String>, usize, Option<u64>) {
    let buttons = actions
        .iter()
        .enumerate()
        .filter_map(|(index, action)| buy_button(action, index))
        .collect::<Vec<_>>();
    let all_shop_buttons = actions
        .iter()
        .filter(|action| {
            action["request"]["debug"]
                .as_str()
                .is_some_and(|debug| debug.starts_with("ShopButton {"))
        })
        .count();
    let mut rows = Vec::with_capacity(buttons.len());
    let mut failures = Vec::new();
    let mut reconciled = 0usize;
    let mut maximum_reply_edges = None::<u64>;
    if all_shop_buttons != buttons.len() {
        failures.push(format!(
            "every ShopButton must be the one buy dispatch: observed {all_shop_buttons} buttons and {} buys",
            buttons.len()
        ));
    }
    if buttons.len() != expected_buttons {
        failures.push(format!(
            "expected {expected_buttons} buy ShopButtons, saw {}",
            buttons.len()
        ));
    }
    for (position, button) in buttons.iter().enumerate() {
        let next = buttons.get(position + 1);
        let next_tick = next.map_or(u64::MAX, |next| next.tick);
        let mut observations = Vec::<(u64, u64, i64, i64, &'static str)>::new();
        for frame in frames {
            let tick = frame["snapshot_tick"].as_u64().unwrap_or(0);
            if tick > button.tick && tick < next_tick {
                observations.push((
                    tick,
                    0,
                    count_rows(&frame["inventory"], i64::from(tool_id)),
                    count_rows(&frame["inventory"], i64::from(COIN_ID)),
                    "frame",
                ));
            }
        }
        for action in actions.iter().skip(button.action_index + 1) {
            let sequence = action["sequence"].as_u64().unwrap_or(0);
            if next.is_some_and(|next| sequence >= next.sequence) {
                break;
            }
            let tick = action["snapshot_tick"]
                .as_u64()
                .or_else(|| action["tick"].as_u64())
                .unwrap_or(0);
            if tick >= button.tick {
                observations.push((
                    tick,
                    sequence,
                    count_rows(&action["snapshot"]["inventory"], i64::from(tool_id)),
                    count_rows(&action["snapshot"]["inventory"], i64::from(COIN_ID)),
                    "action-snapshot",
                ));
            }
        }
        observations.sort_by_key(|(tick, sequence, _, _, _)| (*tick, *sequence));
        let response = observations
            .iter()
            .find(|(_, _, held, _, _)| *held > button.before);
        let target_held = button.before.saturating_add(button.chunk);
        let resolved = observations
            .iter()
            .find(|(_, _, held, _, _)| *held >= target_held);
        let transferred = resolved.map(|(_, _, held, _, _)| held.saturating_sub(button.before));
        let coins_after = resolved.map(|(_, _, _, coins, _)| *coins);
        let response_tick = response.map(|(tick, _, _, _, _)| *tick);
        let reply_edges = response_tick.map(|tick| tick.saturating_sub(button.tick));
        if !button.accepted || !button.decoded || button.wire_opcodes.is_empty() {
            failures.push(format!(
                "ShopButton sequence {} lacks accepted, decoded Driver packet evidence",
                button.sequence
            ));
        }
        if button.item_id != i64::from(tool_id) || button.chunk != 1 {
            failures.push(format!(
                "buy dispatch targeted item {} chunk {}, expected tool {} chunk 1",
                button.item_id, button.chunk, tool_id
            ));
        }
        if transferred == Some(button.chunk) {
            reconciled += 1;
        } else {
            failures.push(format!(
                "ShopButton sequence {} did not resolve exactly {} units: {transferred:?}",
                button.sequence, button.chunk
            ));
        }
        if let Some(edges) = reply_edges {
            maximum_reply_edges = Some(maximum_reply_edges.map_or(edges, |old| old.max(edges)));
            if edges > script::acquire::buy::BUY_REPLY_TICKS {
                failures.push(format!(
                    "ShopButton sequence {} reply used {edges} observed ticks, above BUY_REPLY_TICKS={}",
                    button.sequence,
                    script::acquire::buy::BUY_REPLY_TICKS
                ));
            }
        } else {
            failures.push(format!(
                "ShopButton sequence {} has no observed reply",
                button.sequence
            ));
        }
        if next.is_some_and(|next| {
            count_rows(
                &actions[next.action_index]["snapshot"]["inventory"],
                i64::from(tool_id),
            ) < target_held
        }) {
            failures.push(format!(
                "another buy dispatch followed sequence {} before its held target resolved",
                button.sequence
            ));
        }
        rows.push(json!({
            "sequence": button.sequence,
            "dispatch_game_tick": button.tick,
            "item_id": button.item_id,
            "chunk": button.chunk,
            "accepted": button.accepted,
            "wire_decoded": button.decoded,
            "wire_opcodes": button.wire_opcodes,
            "held_before": button.before,
            "coins_before": button.coins_before,
            "observed_reply_game_tick": response_tick,
            "observed_reply_edges": reply_edges,
            "reply_tick_cap": script::acquire::buy::BUY_REPLY_TICKS,
            "resolved_game_tick": resolved.map(|(tick, _, _, _, _)| *tick),
            "resolved_by": resolved.map(|(_, _, _, _, source)| *source),
            "observed_transfer": transferred,
            "coins_after": coins_after,
            "observed_payment": coins_after.map(|coins| button.coins_before.saturating_sub(coins)),
        }));
    }
    (rows, failures, reconciled, maximum_reply_edges)
}

fn is_close_modal(action: &Value) -> bool {
    action["request"]["debug"].as_str() == Some("CloseModal")
}

fn close_analysis(
    actions: &[Value],
    frames: &[Value],
    baseline: Option<u64>,
) -> (Value, Vec<String>, Option<u64>) {
    let close_actions = actions
        .iter()
        .filter(|action| is_close_modal(action))
        .collect::<Vec<_>>();
    let mut failures = Vec::new();
    let mut previous_count = baseline.unwrap_or(0);
    let mut resolutions = Vec::new();
    for action in &close_actions {
        let action_tick = action["snapshot_tick"].as_u64().unwrap_or(0);
        let resolved = frames.iter().find(|frame| {
            frame["snapshot_tick"]
                .as_u64()
                .is_some_and(|tick| tick >= action_tick)
                && frame["shop_server_closes"]
                    .as_u64()
                    .is_some_and(|count| count > previous_count)
                && frame["shop_open"].as_bool() == Some(false)
        });
        if let Some(frame) = resolved {
            let count = frame["shop_server_closes"]
                .as_u64()
                .unwrap_or(previous_count);
            previous_count = count;
            resolutions.push(json!({
                "close_sequence": action["sequence"],
                "dispatch_game_tick": action_tick,
                "resolved_game_tick": frame["snapshot_tick"],
                "server_close_count": count,
            }));
        } else {
            failures.push(format!(
                "CloseModal sequence {} has no later server-counted close with the shop shut",
                action["sequence"].as_u64().unwrap_or(0)
            ));
        }
        if !action["accepted"].as_bool().unwrap_or(false)
            || !action["wire_decoded"].as_bool().unwrap_or(false)
            || action["wire_opcodes"].as_array().is_none_or(Vec::is_empty)
        {
            failures.push("CloseModal lacks accepted, decoded Driver packet evidence".into());
        }
    }
    if close_actions.is_empty() {
        failures.push("the purchased shop was never closed".into());
    }
    let final_count = frames
        .last()
        .and_then(|frame| frame["shop_server_closes"].as_u64());
    let final_open = frames.last().and_then(|frame| frame["shop_open"].as_bool());
    if final_count.is_none_or(|count| count <= baseline.unwrap_or(0)) {
        failures.push(format!(
            "server close count did not advance beyond Start baseline {:?}: {final_count:?}",
            baseline
        ));
    }
    if final_open != Some(false) {
        failures.push(format!("shop not closed at completion: {final_open:?}"));
    }
    (
        json!({
            "baseline_server_closes": baseline,
            "final_server_closes": final_count,
            "server_close_delta": final_count.map(|count| count.saturating_sub(baseline.unwrap_or(0))),
            "close_modal_actions": close_actions.len(),
            "counted_closes": resolutions.len(),
            "resolutions": resolutions,
            "final_shop_open": final_open,
        }),
        failures,
        final_count,
    )
}

/// Keeper wander range that still belongs to one pinned placement: the
/// `NpcType` default of 5 (`NpcType.ts:101`, cited by `buy.rs`'s recovery
/// message) around the placement tile.
const KEEPER_WANDER_RANGE: i32 = 5;

fn npc_tile(value: &Value) -> Option<WorldTile> {
    Some(WorldTile {
        x: i32::try_from(value["x"].as_i64()?).ok()?,
        z: i32::try_from(value["z"].as_i64()?).ok()?,
        level: i32::try_from(value["level"].as_i64()?).ok()?,
    })
}

fn within_wander(placement: WorldTile, observed: WorldTile) -> bool {
    placement.level == observed.level
        && (placement.x - observed.x)
            .abs()
            .max((placement.z - observed.z).abs())
            <= KEEPER_WANDER_RANGE
}

/// The accessible placement one observed keeper row belongs to. Identity is
/// the pinned NPC type joined by `ShopKeeperFacts`, never a display name, and
/// the observed tile must remain inside that placement's wander range.
fn observed_placement<'a>(
    npc: &Value,
    placements: &'a [ShopPlacement],
) -> Option<&'a ShopPlacement> {
    let npc_type = npc["type"].as_i64()?;
    let name = npc["name"].as_str()?;
    let tile = npc_tile(&npc["tile"])?;
    placements
        .iter()
        .filter(|placement| {
            i64::from(placement.keeper_id) == npc_type
                && placement.keeper_name == name
                && within_wander(placement.placement_tile, tile)
        })
        .min_by_key(|placement| {
            (placement.placement_tile.x - tile.x)
                .abs()
                .max((placement.placement_tile.z - tile.z).abs())
        })
}

/// A Trade is the product's shop attempt; the cells pin several real vendors
/// (Harry and Gerrant for the fishing tool, the accessible axe sellers for the
/// axe), so every attempt must resolve to one of those accessible placements
/// and be accepted with Driver evidence. The product's own per-open Trade
/// budget and its placement fallback bound how many attempts a run may make;
/// the last attempt names the shop the purchase must happen in.
fn trade_analysis(
    actions: &[Value],
    fixture: &Fixture,
    expect_purchase: bool,
) -> (Vec<Value>, Vec<String>, Option<ShopPlacement>) {
    let mut records = Vec::new();
    let mut failures = Vec::new();
    let mut matched = Vec::new();
    for action in actions {
        let request = &action["request"];
        if request["op"] != "npc"
            || !request["action"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("trade"))
        {
            continue;
        }
        let requested_index = request["index"].as_i64();
        let npc = action["snapshot"]["nearby_npcs"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["index"].as_i64() == requested_index);
        let npc_type = npc.and_then(|row| row["type"].as_i64());
        let npc_name = npc.and_then(|row| row["name"].as_str());
        let placement = npc
            .and_then(|row| observed_placement(row, &fixture.placements))
            .cloned();
        if !action["accepted"].as_bool().unwrap_or(false)
            || !action["wire_decoded"].as_bool().unwrap_or(false)
            || action["wire_opcodes"].as_array().is_none_or(Vec::is_empty)
        {
            failures.push(format!(
                "Trade sequence {} lacks accepted, decoded Driver packet evidence",
                action["sequence"].as_u64().unwrap_or(0)
            ));
        }
        if placement.is_none() {
            let vendors = fixture
                .placements
                .iter()
                .map(|placement| {
                    format!(
                        "{} id {} at {:?}",
                        placement.keeper_name, placement.keeper_id, placement.placement_tile
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            failures.push(format!(
                "Trade did not resolve to an accessible {} vendor: request index={requested_index:?}, observed type={npc_type:?} name={npc_name:?}, eligible placements {vendors}",
                fixture.tool.alias
            ));
        }
        records.push(json!({
            "sequence": action["sequence"],
            "game_tick": action["snapshot_tick"],
            "requested_npc_index": requested_index,
            "observed_npc_type": npc_type,
            "observed_npc_name": npc_name,
            "observed_npc_tile": npc.map(|row| &row["tile"]),
            "pinned_keeper": fixture.keeper,
            "matched_vendor": placement,
            "accepted": action["accepted"],
            "wire_decoded": action["wire_decoded"],
            "wire_opcodes": action["wire_opcodes"],
        }));
        matched.push(placement);
    }
    if expect_purchase {
        // One open sends at most `shop_open::OPEN_ATTEMPTS` Trades
        // (`shop_open.rs:27`) and the run may try its placements
        // (`shop_run.rs:18-20`), so this is the product's own ceiling.
        let bound = fixture.placements.len().max(1) * script::shop_open::OPEN_ATTEMPTS as usize;
        if records.is_empty() {
            failures.push(format!(
                "no Trade action with an accessible {} vendor was observed",
                fixture.tool.alias
            ));
        } else if records.len() > bound {
            failures.push(format!(
                "expected at most {bound} Trade attempts ({} eligible placements x {} per open), observed {}",
                fixture.placements.len(),
                script::shop_open::OPEN_ATTEMPTS,
                records.len()
            ));
        }
    } else if !records.is_empty() {
        failures.push(format!(
            "expected no Trade actions in a no-coins cell, observed {}",
            records.len()
        ));
    }
    let last = matched.last().cloned().flatten();
    (records, failures, last)
}

/// The one bought unit must be paid for at the observed shop's baseline
/// quote: the pack's coin count falls by exactly that many coins between the
/// dispatch snapshot and the observation that resolves the unit.
fn payment_failures(buttons: &[Value], placement: Option<&ShopPlacement>) -> Vec<String> {
    let Some(placement) = placement else {
        return Vec::new();
    };
    buttons
        .iter()
        .filter_map(|row| {
            let before = row["coins_before"].as_i64()?;
            let after = row["coins_after"].as_i64()?;
            let paid = before.saturating_sub(after);
            (paid != placement.quote).then(|| {
                format!(
                    "buy at {} paid {paid} coins, expected {} at baseline stock (before={before} after={after})",
                    placement.keeper_name, placement.quote
                )
            })
        })
        .collect()
}

/// The purchase is the last shop cycle: every Trade precedes the one buy, one
/// counted close follows it, the purchase close is the last close, and the
/// resource action follows that close. Extra closes may only retire earlier
/// shop attempts, one per Trade.
fn purchase_order_failures(
    trades: &[Value],
    buttons: &[Value],
    closes: &[Value],
    wear: Option<&Value>,
    gather: Option<&Value>,
    axe: bool,
) -> Vec<String> {
    let trade_sequences = trades
        .iter()
        .filter_map(|row| row["sequence"].as_u64())
        .collect::<Vec<_>>();
    let buy = buttons.first().and_then(|row| row["sequence"].as_u64());
    let close_sequences = closes
        .iter()
        .filter_map(|row| row["close_sequence"].as_u64())
        .collect::<Vec<_>>();
    let wear_sequence = wear.and_then(|row| row["sequence"].as_u64());
    let gather_sequence = gather.and_then(|row| row["sequence"].as_u64());
    let (Some(buy), Some(gather)) = (buy, gather_sequence) else {
        return vec![format!(
            "purchase order needs a buy and a real gather dispatch: buy={buy:?} gather={gather_sequence:?}"
        )];
    };
    let mut failures = Vec::new();
    if trade_sequences.is_empty() {
        failures.push("purchase order needs at least one Trade before the buy".into());
        return failures;
    }
    let last_trade = *trade_sequences.last().expect("non-empty trades");
    if trade_sequences[0] >= buy || last_trade >= buy {
        failures.push(format!(
            "every Trade must precede the one buy: trades={trade_sequences:?} buy={buy}"
        ));
    }
    if close_sequences.len() > trade_sequences.len() {
        failures.push(format!(
            "{} counted shop closes exceed {} shop Trades",
            close_sequences.len(),
            trade_sequences.len()
        ));
    }
    for close in &close_sequences {
        if !trade_sequences.iter().any(|trade| trade < close) {
            failures.push(format!(
                "CloseModal sequence {close} has no earlier Trade that opened a shop"
            ));
        }
    }
    let purchase_closes = close_sequences
        .iter()
        .copied()
        .filter(|sequence| *sequence > buy)
        .collect::<Vec<_>>();
    if purchase_closes.len() != 1 {
        failures.push(format!(
            "expected one counted shop close after the buy, observed {purchase_closes:?} of {close_sequences:?}"
        ));
    }
    let ordered = match (purchase_closes.first().copied(), wear_sequence) {
        (Some(purchase_close), Some(wear)) if axe => {
            buy < purchase_close
                && purchase_close < wear
                && wear < gather
                && close_sequences.last() == Some(&purchase_close)
        }
        (Some(purchase_close), _) if !axe => {
            buy < purchase_close
                && purchase_close < gather
                && close_sequences.last() == Some(&purchase_close)
        }
        _ => false,
    };
    if !ordered {
        let expected = if axe {
            "Trade < buy < last shop close < Wear < real gather dispatch"
        } else {
            "Trade < buy < last shop close < real gather dispatch"
        };
        failures.push(format!(
            "purchase sequence must be {expected}: trades={trade_sequences:?} buy={buy} wear={wear_sequence:?} closes={close_sequences:?} gather={gather_sequence:?}"
        ));
    }
    failures
}

fn oracle_placement(
    config: &str,
    name: &str,
    id: i32,
    x: i32,
    z: i32,
    quote: i64,
) -> ShopPlacement {
    ShopPlacement {
        keeper_config: config.into(),
        keeper_name: name.into(),
        keeper_id: id,
        placement_tile: WorldTile { x, z, level: 0 },
        access_tiles: vec![WorldTile {
            x: x - 1,
            z,
            level: 0,
        }],
        baseline: 2,
        cost: 5,
        sell: 1_000,
        delta: 10,
        quote,
        reserve: quote.saturating_mul(2),
    }
}

/// The two real R289 fishing gear vendors (`fishing_gear.rs`: Harry in
/// Catherby, Gerrant in Port Sarim), both stocking the Harpoon.
fn harpoon_oracle_fixture() -> Fixture {
    let harry = oracle_placement("harry", "Harry", 576, 2_834, 3_445, 5);
    let gerrant = oracle_placement("gerrant", "Gerrant", 558, 3_016, 3_223, 5);
    Fixture {
        coins: ItemFact {
            alias: "coins".into(),
            id: COIN_ID,
            name: "Coins".into(),
        },
        tool: ItemFact {
            alias: "harpoon".into(),
            id: HARPOON_ID,
            name: "Harpoon".into(),
        },
        keeper: KeeperFact {
            config: harry.keeper_config.clone(),
            name: harry.keeper_name.clone(),
            id: harry.keeper_id,
            placement_tile: harry.placement_tile,
            access_tiles: harry.access_tiles.clone(),
        },
        primary: harry.clone(),
        placements: vec![harry, gerrant],
    }
}

fn keeper_row(index: i64, id: i32, name: &str, x: i32, z: i32) -> Value {
    json!({
        "index": index,
        "type": id,
        "name": name,
        "tile": {"x": x, "z": z, "level": 0},
        "distance": 1,
    })
}

fn pack_row(id: i32, count: i64) -> Value {
    json!({"id": id, "slot": 0, "count": count})
}

fn oracle_trade(sequence: u64, tick: u64, npc_index: i64, npc: Value) -> Value {
    json!({
        "sequence": sequence,
        "kind": "interaction",
        "snapshot_tick": tick,
        "request": {"op": "npc", "action": "Trade", "index": npc_index, "name": npc["name"]},
        "accepted": true,
        "wire_decoded": true,
        "wire_opcodes": [67, 178],
        "snapshot": {"nearby_npcs": [npc], "inventory": []},
    })
}

fn oracle_walk(sequence: u64, tick: u64) -> Value {
    json!({
        "sequence": sequence,
        "kind": "walk",
        "snapshot_tick": tick,
        "request": {"target": {"x": 2_832, "z": 3_444, "level": 0}, "radius": 1},
        "accepted": null,
        "wire_decoded": false,
        "wire_opcodes": [],
        "snapshot": {"inventory": []},
    })
}

fn oracle_buy(sequence: u64, tick: u64, item_id: i32, coins: i64) -> Value {
    json!({
        "sequence": sequence,
        "kind": "interaction",
        "snapshot_tick": tick,
        "request": {"debug": format!("ShopButton {{ kind: \"buy\", name: \"Harpoon\", id: {item_id}, slot: 2, component: 3900, chunk: 1 }}")},
        "accepted": true,
        "wire_decoded": true,
        "wire_opcodes": [111],
        "snapshot": {"inventory": [pack_row(COIN_ID, coins)]},
    })
}

fn oracle_close(sequence: u64, tick: u64, inventory: Vec<Value>) -> Value {
    json!({
        "sequence": sequence,
        "kind": "interaction",
        "snapshot_tick": tick,
        "request": {"debug": "CloseModal"},
        "accepted": true,
        "wire_decoded": true,
        "wire_opcodes": [93],
        "snapshot": {"inventory": inventory},
    })
}

fn oracle_gather(sequence: u64, tick: u64) -> Value {
    json!({
        "sequence": sequence,
        "kind": "interaction",
        "snapshot_tick": tick,
        "request": {"op": "npc", "action": "Harpoon", "index": 2175, "name": "0_44_53_rarefish"},
        "accepted": true,
        "wire_decoded": true,
        "wire_opcodes": [67, 178],
        "snapshot": {"inventory": [pack_row(HARPOON_ID, 1), pack_row(COIN_ID, 5)]},
    })
}

fn oracle_shop_frame(tick: u64, server_closes: u64, open: bool) -> Value {
    json!({
        "snapshot_tick": tick,
        "shop_server_closes": server_closes,
        "shop_open": open,
    })
}

/// The cell's purchase oracle over synthetic evidence: the same composition
/// `run_cell_with_transition` applies to a captured Harpoon run.
fn harpoon_purchase_failures(actions: &[Value], frames: &[Value]) -> Vec<String> {
    let fixture = harpoon_oracle_fixture();
    let (trades, mut failures, bought_from) = trade_analysis(actions, &fixture, true);
    let (buttons, mut button_failures, _, _) = button_analysis(actions, frames, HARPOON_ID, 1);
    let (close, mut close_failures, _) = close_analysis(actions, frames, Some(2));
    failures.append(&mut button_failures);
    failures.append(&mut close_failures);
    failures.extend(payment_failures(&buttons, bought_from.as_ref()));
    let gather = actions.iter().find(|action| {
        action["request"]["op"] == "npc" && action["request"]["action"] == "Harpoon"
    });
    failures.extend(purchase_order_failures(
        &trades,
        &buttons,
        close["resolutions"]
            .as_array()
            .map_or(&[][..], Vec::as_slice),
        None,
        gather,
        false,
    ));
    failures
}

#[test]
fn harpoon_oracle_accepts_designed_refusal_recovery_and_vendor_fallback() {
    // Candidate: Harry's first Trade is refused out of reach, the designed
    // recovery walks, and the re-Trade buys from the same keeper.
    let harry = keeper_row(2169, 576, "Harry", 2_834, 3_445);
    let recovery = vec![
        oracle_trade(1, 69, 2169, harry.clone()),
        oracle_walk(2, 70),
        oracle_trade(3, 71, 2169, harry),
        oracle_buy(4, 72, HARPOON_ID, 10),
        oracle_close(5, 73, vec![pack_row(HARPOON_ID, 1), pack_row(COIN_ID, 5)]),
        oracle_walk(6, 74),
        oracle_gather(7, 86),
    ];
    let recovery_frames = vec![
        oracle_shop_frame(73, 3, false),
        oracle_shop_frame(90, 3, false),
    ];
    assert_eq!(
        harpoon_purchase_failures(&recovery, &recovery_frames),
        Vec::<String>::new()
    );

    // dev: Harry's shop attempt retires without a purchase, then the run
    // walks to Gerrant's Port Sarim shop and buys there. A different valid
    // placement, not a failed oracle.
    let switch = vec![
        oracle_trade(1, 69, 2169, keeper_row(2169, 576, "Harry", 2_833, 3_440)),
        oracle_close(2, 72, vec![pack_row(COIN_ID, 10)]),
        oracle_walk(3, 73),
        oracle_trade(4, 394, 434, keeper_row(434, 558, "Gerrant", 3_016, 3_223)),
        oracle_buy(5, 397, HARPOON_ID, 10),
        oracle_close(6, 398, vec![pack_row(HARPOON_ID, 1), pack_row(COIN_ID, 5)]),
        oracle_walk(7, 399),
        oracle_gather(8, 759),
    ];
    let switch_frames = vec![
        oracle_shop_frame(72, 3, false),
        oracle_shop_frame(398, 4, false),
        oracle_shop_frame(400, 4, false),
    ];
    assert_eq!(
        harpoon_purchase_failures(&switch, &switch_frames),
        Vec::<String>::new()
    );
}

#[test]
fn harpoon_oracle_rejects_wrong_vendor_unpaid_buy_and_unbounded_retries() {
    // A Trade to a keeper that stocks no Harpoon is still a failure.
    let wrong_vendor = vec![
        oracle_trade(1, 69, 2169, keeper_row(2169, 519, "Bob", 3_232, 3_203)),
        oracle_buy(2, 70, HARPOON_ID, 10),
        oracle_close(3, 71, vec![pack_row(HARPOON_ID, 1), pack_row(COIN_ID, 5)]),
        oracle_gather(4, 86),
    ];
    let wrong_frames = vec![
        oracle_shop_frame(71, 3, false),
        oracle_shop_frame(90, 3, false),
    ];
    let failures = harpoon_purchase_failures(&wrong_vendor, &wrong_frames);
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains("accessible harpoon vendor")),
        "{failures:?}"
    );

    // A Harpoon that arrives without its 5 gp payment is a skipped purchase.
    let unpaid = vec![
        oracle_trade(1, 69, 2169, keeper_row(2169, 576, "Harry", 2_834, 3_445)),
        oracle_buy(2, 70, HARPOON_ID, 10),
        oracle_close(3, 71, vec![pack_row(HARPOON_ID, 1), pack_row(COIN_ID, 10)]),
        oracle_gather(4, 86),
    ];
    let unpaid_failures = harpoon_purchase_failures(&unpaid, &wrong_frames);
    assert!(
        unpaid_failures
            .iter()
            .any(|failure| failure.contains("paid 0 coins")),
        "{unpaid_failures:?}"
    );

    // A wrong item under the buy button is not the purchased tool.
    let wrong_item = vec![
        oracle_trade(1, 69, 2169, keeper_row(2169, 576, "Harry", 2_834, 3_445)),
        oracle_buy(2, 70, IRON_AXE_ID, 10),
        oracle_close(3, 71, vec![pack_row(COIN_ID, 5)]),
        oracle_gather(4, 86),
    ];
    let wrong_item_failures = harpoon_purchase_failures(&wrong_item, &wrong_frames);
    assert!(
        wrong_item_failures
            .iter()
            .any(|failure| failure.contains("buy dispatch targeted item")),
        "{wrong_item_failures:?}"
    );

    // Repeated Trades beyond the product's per-open budget are a loop, even
    // with a recovery walk between every pair.
    let mut retries = Vec::new();
    let mut sequence = 1;
    let mut tick = 60;
    for _ in 0..7 {
        retries.push(oracle_trade(
            sequence,
            tick,
            2169,
            keeper_row(2169, 576, "Harry", 2_834, 3_445),
        ));
        retries.push(oracle_walk(sequence + 1, tick + 1));
        sequence += 2;
        tick += 3;
    }
    retries.push(oracle_buy(sequence, tick, HARPOON_ID, 10));
    retries.push(oracle_close(
        sequence + 1,
        tick + 1,
        vec![pack_row(HARPOON_ID, 1), pack_row(COIN_ID, 5)],
    ));
    retries.push(oracle_gather(sequence + 2, tick + 10));
    let retry_frames = vec![
        oracle_shop_frame(tick + 1, 3, false),
        oracle_shop_frame(tick + 20, 3, false),
    ];
    let retry_failures = harpoon_purchase_failures(&retries, &retry_frames);
    assert!(
        retry_failures
            .iter()
            .any(|failure| failure.contains("at most 6 Trade attempts")),
        "{retry_failures:?}"
    );

    // A Trade after the purchase is not the designed last shop cycle.
    let mut after_purchase = vec![
        oracle_trade(1, 69, 2169, keeper_row(2169, 576, "Harry", 2_834, 3_445)),
        oracle_buy(2, 70, HARPOON_ID, 10),
        oracle_close(3, 71, vec![pack_row(HARPOON_ID, 1), pack_row(COIN_ID, 5)]),
        oracle_gather(4, 86),
    ];
    after_purchase.push(oracle_trade(
        5,
        90,
        2169,
        keeper_row(2169, 576, "Harry", 2_834, 3_445),
    ));
    let after_failures = harpoon_purchase_failures(&after_purchase, &wrong_frames);
    assert!(
        after_failures
            .iter()
            .any(|failure| failure.contains("every Trade must precede the one buy")),
        "{after_failures:?}"
    );
}

fn wear_action(
    actions: &[Value],
    frames: &[Value],
    item_id: i32,
    item_name: &str,
) -> (Option<Value>, Vec<String>) {
    let mut failures = Vec::new();
    let rows = actions
        .iter()
        .filter(|action| {
            action["request"]["op"] == "held"
                && action["request"]["action"].as_str() == Some("Wield")
                && action["request"]["name"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(item_name))
        })
        .collect::<Vec<_>>();
    if rows.len() != 1 {
        failures.push(format!(
            "expected one {item_name} Held/Wield action, observed {}",
            rows.len()
        ));
    }
    let row = rows.first().map(|action| {
        let request_slot = action["request"]["slot"].as_i64();
        let observed_inventory_entry = request_slot.and_then(|slot| {
            action["snapshot"]["inventory"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|entry| {
                    entry["id"].as_i64() == Some(i64::from(item_id))
                        && entry["slot"].as_i64() == Some(slot)
                        && entry["count"].as_i64().unwrap_or(0) > 0
                })
        });
        let observed_slot = observed_inventory_entry.and_then(|entry| entry["slot"].as_i64());
        let inventory = count_rows(&action["snapshot"]["inventory"], i64::from(item_id));
        let dispatch_equipment =
            count_rows(&action["snapshot"]["equipment"], i64::from(item_id));
        let later_frame = action["snapshot_tick"].as_u64().and_then(|action_tick| {
            frames.iter().find(|frame| {
                frame["snapshot_tick"]
                    .as_u64()
                    .is_some_and(|tick| tick > action_tick)
                    && count_rows(&frame["equipment"], i64::from(item_id)) == 1
                    && count_rows(&frame["inventory"], i64::from(item_id)) == 0
            })
        });
        let later_inventory = later_frame
            .map(|frame| count_rows(&frame["inventory"], i64::from(item_id)))
            .unwrap_or(0);
        let equipment = later_frame
            .map(|frame| count_rows(&frame["equipment"], i64::from(item_id)))
            .unwrap_or(0);
        if !action["accepted"].as_bool().unwrap_or(false)
            || !action["wire_decoded"].as_bool().unwrap_or(false)
            || observed_inventory_entry.is_none()
            || inventory != 1
            || dispatch_equipment != 0
            || later_frame.is_none()
        {
            failures.push(format!(
                "Held/Wield must be accepted, match the observed {item_name} inventory slot, and show a later equipment transition: request_slot={request_slot:?}, observed_slot={observed_slot:?}, inventory={inventory}, dispatch_equipment={dispatch_equipment}, later_inventory={later_inventory}, later_equipment={equipment}, action={action}"
            ));
        }
        json!({
            "sequence": action["sequence"],
            "game_tick": action["snapshot_tick"],
            "inventory_item": inventory,
            "equipment_item": equipment,
            "inventory_slot": request_slot,
            "observed_inventory_slot": observed_slot,
            "later_frame_tick": later_frame.and_then(|frame| frame["snapshot_tick"].as_u64()),
            "accepted": action["accepted"],
            "wire_decoded": action["wire_decoded"],
            "wire_opcodes": action["wire_opcodes"],
        })
    });
    (row, failures)
}

fn gather_action(
    actions: &[Value],
    frames: &[Value],
    case: Case,
    start: WorldTile,
    radius: i32,
) -> Option<Value> {
    actions
        .iter()
        .find(|action| {
            let request = &action["request"];
            let expected_op = if case.uses_loc() { "loc" } else { "npc" };
            if request["op"] != expected_op
                || request["action"].as_str() != Some(case.gather_action())
            {
                return false;
            }
            if case.uses_loc() {
                if case.is_axe() && request["name"].as_str() != Some(case.gather_object()) {
                    return false;
                }
                let (Some(id), Some(x), Some(z), Some(level)) = (
                    request["id"].as_i64(),
                    request["x"].as_i64(),
                    request["z"].as_i64(),
                    request["level"].as_i64(),
                ) else {
                    return false;
                };
                if case.is_mining()
                    && !api::gather_methods::ROCK_TYPE_IDS
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case("copper"))
                        .is_some_and(|(_, ids)| ids.iter().any(|rock_id| i64::from(*rock_id) == id))
                {
                    return false;
                }
                let tick = action["snapshot_tick"].as_u64().unwrap_or(0);
                let observed_loc = frames.iter().any(|frame| {
                    frame["snapshot_tick"]
                        .as_u64()
                        .is_some_and(|frame_tick| frame_tick.abs_diff(tick) <= 2)
                        && frame["nearby_locs"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|loc| {
                                loc["id"].as_i64() == Some(id)
                                    && (!case.is_axe()
                                        || loc["name"].as_str() == Some(case.gather_object()))
                                    && loc["tile"]["x"].as_i64() == Some(x)
                                    && loc["tile"]["z"].as_i64() == Some(z)
                                    && loc["tile"]["level"].as_i64() == Some(level)
                                    && loc["actions"].as_array().is_some_and(|actions| {
                                        actions.iter().any(|action| {
                                            action.as_str() == Some(case.gather_action())
                                        })
                                    })
                            })
                });
                if !observed_loc {
                    return false;
                }
            } else {
                let npc_index = request["index"].as_i64();
                let observed = action["snapshot"]["nearby_npcs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|npc| npc["index"].as_i64() == npc_index);
                if observed.is_none_or(|npc| npc["name"].as_str() != Some("Fishing spot")) {
                    return false;
                }
            }
            let Some([x, z, level]) = action["snapshot"]["tile"].as_array().and_then(|tile| {
                Some([
                    i32::try_from(tile.first()?.as_i64()?).ok()?,
                    i32::try_from(tile.get(1)?.as_i64()?).ok()?,
                    i32::try_from(tile.get(2)?.as_i64()?).ok()?,
                ])
            }) else {
                return false;
            };
            action["accepted"].as_bool() == Some(true)
                && level == start.level
                && (x - start.x).abs().max((z - start.z).abs()) <= radius
        })
        .cloned()
}

fn idle_driver_packet_window(case: Case, transition: ParkTransition) -> bool {
    case == Case::NoCoins && matches!(transition, ParkTransition::None | ParkTransition::Relog)
}

#[test]
fn axe_wear_requires_observed_inventory_slot_and_later_equipment_transition() {
    let action = json!({
        "sequence": 12,
        "snapshot_tick": 229,
        "request": {"op": "held", "name": "Iron axe", "action": "Wield", "slot": 1},
        "accepted": true,
        "wire_decoded": true,
        "wire_opcodes": [177],
        "snapshot": {
            "inventory": [{"id": IRON_AXE_ID, "slot": 1, "count": 1}],
            "equipment": [],
        },
    });
    let frames = vec![
        json!({
            "snapshot_tick": 229,
            "inventory": [{"id": IRON_AXE_ID, "slot": 1, "count": 1}],
            "equipment": [],
        }),
        json!({
            "snapshot_tick": 230,
            "inventory": [],
            "equipment": [{"id": IRON_AXE_ID, "slot": 3, "count": 1}],
        }),
    ];

    let (wear, failures) = wear_action(
        std::slice::from_ref(&action),
        &frames,
        IRON_AXE_ID,
        "Iron axe",
    );
    assert!(failures.is_empty(), "{failures:?}");
    let wear = wear.expect("the accepted Held/Wield action is classified");
    assert_eq!(wear["inventory_item"], 1);
    assert_eq!(wear["equipment_item"], 1);
    assert_eq!(wear["inventory_slot"], 1);
    assert_eq!(wear["observed_inventory_slot"], 1);
    assert_eq!(wear["later_frame_tick"], 230);

    let mut wrong_slot = action.clone();
    wrong_slot["snapshot"]["inventory"][0]["slot"] = json!(0);
    let (_, failures) = wear_action(&[wrong_slot], &frames, IRON_AXE_ID, "Iron axe");
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains("observed Iron axe inventory slot")),
        "{failures:?}"
    );

    let (_, failures) = wear_action(&[action], &frames[..1], IRON_AXE_ID, "Iron axe");
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains("later equipment transition")),
        "{failures:?}"
    );
}

#[test]
fn axe_gather_uses_normalized_loc_request_and_observed_world_tile() {
    let action = json!({
        "snapshot_tick": 529,
        "request": {
            "op": "loc",
            "x": 3025,
            "z": 3169,
            "level": 0,
            "name": "Tree",
            "action": "Chop down",
            "id": 1276,
        },
        "accepted": true,
        "snapshot": {"tile": [3027, 3174, 0]},
    });
    let frame = json!({
        "snapshot_tick": 529,
        "nearby_locs": [{
            "id": 1276,
            "name": "Tree",
            "tile": {"x": 3025, "z": 3169, "level": 0},
            "actions": ["Chop down"],
        }],
    });

    let gather = gather_action(
        std::slice::from_ref(&action),
        std::slice::from_ref(&frame),
        Case::AxeWear,
        TREE_START,
        12,
    )
    .expect("the normalized Loc action matches the observed tree");
    assert_eq!(gather["request"]["op"], "loc");
    assert_eq!(gather["request"]["id"], 1276);

    let debug_only = json!({
        "snapshot_tick": 529,
        "request": {"debug": "Loc { x: 3025, z: 3169, level: 0, action: \"Chop down\", id: Some(1276) }"},
        "accepted": true,
        "snapshot": {"tile": [3027, 3174, 0]},
    });
    assert!(
        gather_action(&[debug_only], &[frame], Case::AxeWear, TREE_START, 12).is_none(),
        "unparsed debug text is not accepted as structured target evidence"
    );
}

#[test]
fn pickaxe_knife_cell_selects_copper_and_the_knife_method() {
    let config = settings(Case::PickaxeKnife);
    assert_eq!(config["skill"], "Mining");
    assert_eq!(config["miningResources"], json!(["copper"]));
    assert_eq!(config["tickMethod"], "Knife");
    assert!(config.get("fishingMethod").is_none());

    let start = WorldTile {
        x: 2_997,
        z: 9_844,
        level: 0,
    };
    let action = json!({
        "snapshot_tick": 529,
        "request": {
            "op": "loc",
            "x": 2997,
            "z": 9845,
            "level": 0,
            "action": "Mine",
            "id": 2090,
        },
        "accepted": true,
        "snapshot": {"tile": [2997, 9844, 0]},
    });
    let frame = json!({
        "snapshot_tick": 529,
        "nearby_locs": [{
            "id": 2090,
            "name": "Rocks",
            "tile": {"x": 2997, "z": 9845, "level": 0},
            "actions": ["Mine"],
        }],
    });
    assert!(
        gather_action(
            std::slice::from_ref(&action),
            std::slice::from_ref(&frame),
            Case::PickaxeKnife,
            start,
            12,
        )
        .is_some(),
        "a captured copper Mine action is valid"
    );

    let mut tin_request = action;
    tin_request["request"]["id"] = json!(2094);
    assert!(
        gather_action(&[tin_request], &[frame], Case::PickaxeKnife, start, 12,).is_none(),
        "a Tin loc cannot stand in for the configured Copper resource"
    );
}

#[test]
fn only_no_coin_idle_and_relog_windows_use_idle_packet_proof() {
    assert!(idle_driver_packet_window(
        Case::NoCoins,
        ParkTransition::None
    ));
    assert!(idle_driver_packet_window(
        Case::NoCoins,
        ParkTransition::Relog
    ));
    assert!(!idle_driver_packet_window(
        Case::NoCoins,
        ParkTransition::Resume
    ));
    assert!(!idle_driver_packet_window(
        Case::AxeWear,
        ParkTransition::None
    ));
    assert!(!idle_driver_packet_window(
        Case::Harpoon,
        ParkTransition::None
    ));
}

#[test]
fn park_observation_collects_play_facts_before_locking_trace() {
    let status = ScriptStatus {
        run: api::selected::RunKey {
            slot: 1,
            run: 2,
            session: 3,
        },
        card: script::CompiledId("test"),
        phase: NativePhase::Blocked,
        survival: Default::default(),
        active_settings: 1,
        pending_settings: None,
        fields: Arc::from([]),
        failure: None,
    };
    let fixture = harpoon_oracle_fixture();
    let trace = Mutex::new(LiveTrace {
        frames: vec![json!({
            "bank_open": false,
            "session_generation": 4,
            "inventory": [],
        })],
        ..LiveTrace::default()
    });
    let play_state = Mutex::new(());
    let observation = park_observation(&status, &trace, &[], &fixture, || {
        let _play_guard = play_state.lock();
        assert!(
            trace.try_lock().is_some(),
            "Play facts must be collected before the trace mutex is acquired"
        );
        ParkPlaySnapshot {
            slot_state: script::RunState::Running,
            want_run: true,
            host_up: true,
            bank_origin: "Session".into(),
            bank_rows: Vec::new(),
        }
    });
    assert_eq!(observation.run_slot, Some(1));
    assert_eq!(observation.slot_running, Some(true));
    assert_eq!(observation.bank_origin.as_deref(), Some("Session"));
    assert_eq!(observation.bank_rows.as_deref(), Some(&[][..]));
    assert_eq!(observation.no_bank_trip, Some(true));
}

fn fixture_terminal_failure(cell: &Mutex<Cell>) -> Option<String> {
    let cell = cell.lock();
    (cell.terminal && !cell.trace.passed).then(|| {
        cell.trace
            .failure
            .clone()
            .unwrap_or_else(|| "bank fixture failed without a reason".into())
    })
}

fn content_window_finished(trace: &Mutex<LiveTrace>) -> bool {
    let trace = trace.lock();
    let Some(end_tick) = trace.content_window_end_tick else {
        return false;
    };
    trace
        .frames
        .last()
        .and_then(|frame| frame["snapshot_tick"].as_u64())
        .is_some_and(|tick| (tick as u32).wrapping_sub(end_tick) < (u32::MAX / 2))
}

#[test]
fn live_poll_reads_failed_fixture_and_content_window_without_recursive_locks() {
    let (sent, received) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || {
        let cell = Mutex::new(Cell::new(
            CELL_BOUND,
            &[],
            |_| true,
            &[],
            json!({}),
            |_| true,
            PathBuf::new(),
        ));
        assert_eq!(fixture_terminal_failure(&cell), None);
        cell.lock().fail("fixture deadline".into());
        assert_eq!(
            fixture_terminal_failure(&cell).as_deref(),
            Some("fixture deadline")
        );
        cell.lock().trace.passed = true;
        assert_eq!(fixture_terminal_failure(&cell), None);
        assert!(cell.try_lock().is_some());

        let trace = Mutex::new(LiveTrace::default());
        assert!(!content_window_finished(&trace));
        trace.lock().content_window_end_tick = Some(10);
        assert!(!content_window_finished(&trace));
        trace.lock().frames.push(json!({"snapshot_tick": 9}));
        assert!(!content_window_finished(&trace));
        trace.lock().frames.push(json!({"snapshot_tick": 10}));
        assert!(content_window_finished(&trace));
        assert!(trace.try_lock().is_some());
        sent.send(()).expect("report completed poll observations");
    });
    received
        .recv_timeout(Duration::from_secs(5))
        .expect("terminal and content-window observations must not deadlock the live deadline");
    worker.join().expect("poll observation assertions pass");
}

fn field_text<'a>(status: &'a ScriptStatus, key: &str) -> Option<&'a str> {
    status
        .fields
        .iter()
        .find(|field| field.key == key)
        .and_then(|field| match &field.value {
            StatusValue::Text(value) => Some(value.as_ref()),
            _ => None,
        })
}

fn nearest_vendor_line(
    data: &SelectedGameData,
    item_id: i32,
    members: bool,
    held: i32,
    banked: i32,
) -> String {
    let vendors = api::shop_facts::vendors_for(data, item_id)
        .expect("generated shop facts")
        .filter(|vendor| members || !vendor.item.members)
        .collect::<Vec<_>>();
    if vendors.is_empty() {
        return "nobody sells it".to_owned();
    }
    let mut names = String::new();
    let mut low = i64::MAX;
    let mut high = 0i64;
    for vendor in &vendors {
        if !names.is_empty() {
            names.push_str(" and ");
        }
        names.push_str(vendor.keeper_name);
        let price = api::shop_facts::quote(vendor.record, vendor.item, 1, vendor.item.baseline);
        low = low.min(price);
        high = high.max(price);
    }
    let price_range = if low == high {
        low.to_string()
    } else {
        format!("{low}–{high}")
    };
    let (noun, verb) = if vendors.len() == 1 {
        ("vendor", "sells")
    } else {
        ("eligible vendors", "sell")
    };
    format!(
        "{noun} {names} {verb} one for {price_range} gp at baseline stock; you hold {held} gp and the bank holds {banked} gp"
    )
}

/// The parked reason's bank clause for the observed status `bank_seen` line,
/// e.g. `Session, 12 min ago, 37 rows` or `Hint (saved), 37 rows`. A relog
/// carries the same observation but relabels it a saved hint.
fn bank_clause_from_seen(bank_seen: &str) -> Option<String> {
    let (source, rest) = if let Some(rest) = bank_seen.strip_prefix("Session") {
        ("this session", rest)
    } else {
        ("from a saved hint", bank_seen.strip_prefix("Hint (saved)")?)
    };
    let rest = rest.strip_prefix(", ")?;
    let rows = rest.strip_suffix(" rows")?;
    let (age, rows) = match rows.rsplit_once(", ") {
        Some((age, rows)) => (Some(age), rows),
        None => (None, rows),
    };
    let seen = match age {
        Some(age) => format!("{age} {source}"),
        None => source.to_owned(),
    };
    Some(format!("in the bank as seen {seen} ({rows} rows)"))
}

/// Rewrite a parked reason's bank clause to the one `bank_seen` names.
fn parked_reason_for_bank_seen(reason: &str, bank_seen: &str) -> Option<String> {
    let start = reason.find("in the bank as seen ")?;
    let end = reason[start..]
        .find(" rows)")
        .map(|at| at + start + " rows)".len())?;
    let clause = bank_clause_from_seen(bank_seen)?;
    Some(format!("{}{clause}{}", &reason[..start], &reason[end..]))
}

fn expected_empty_bank_block(
    data: &SelectedGameData,
    tool: &ItemFact,
    bank_seen: &str,
    members: bool,
) -> Option<String> {
    let clause = bank_clause_from_seen(bank_seen)?;
    let vendor = nearest_vendor_line(data, tool.id, members, 0, 0);
    Some(format!(
        "no {} in the pack, worn, or {clause}; {vendor}; waiting: put a {} or coins in the pack",
        tool.name, tool.name
    ))
}

fn status_value(status: &ScriptStatus) -> Value {
    let fields = status
        .fields
        .iter()
        .map(|field| {
            let value = match &field.value {
                StatusValue::Text(value) => json!(value.as_ref()),
                StatusValue::Integer(value) => json!(value),
                StatusValue::Tile(value) => json!(value),
                StatusValue::Truth(value) => json!(format!("{value:?}")),
                StatusValue::Quest(value) => json!({"debug": format!("{value:?}")}),
            };
            (field.key.to_owned(), value)
        })
        .collect::<serde_json::Map<_, _>>();
    json!({
        "run": format!("{:?}", status.run),
        "phase": format!("{:?}", status.phase),
        "failure": status.failure.as_ref().map(|failure| format!("{failure:?}")),
        "fields": fields,
    })
}

struct ParkPlaySnapshot {
    slot_state: script::RunState,
    want_run: bool,
    host_up: bool,
    bank_origin: String,
    bank_rows: Vec<(i32, i32)>,
}

fn read_park_play_snapshot(play: &super::Play, account: &str) -> ParkPlaySnapshot {
    let (slot_state, want_run) =
        super::script_runtime::script_slot(&play.scripting.scripts, account)
            .and_then(|slot| slot.lock().ok().map(|slot| (slot.state(), slot.want_run)))
            .unwrap_or((script::RunState::Idle, false));
    let host_up = play
        .statuses()
        .iter()
        .find(|status| status.username == account)
        .is_some_and(super::SlotStatus::is_up);
    let bank = play.bank_rows(account);
    ParkPlaySnapshot {
        slot_state,
        want_run,
        host_up,
        bank_origin: origin_name(bank.origin),
        bank_rows: bank.rows,
    }
}

fn park_observation(
    status: &ScriptStatus,
    trace: &Mutex<LiveTrace>,
    actions: &[Value],
    fixture: &Fixture,
    read_play: impl FnOnce() -> ParkPlaySnapshot,
) -> ParkObservation {
    let play = read_play();
    let trace = trace.lock();
    let frame = trace.frames.last();
    let bank_open = frame.and_then(|frame| frame["bank_open"].as_bool());
    ParkObservation {
        run_slot: Some(status.run.slot),
        run_generation: Some(status.run.run),
        run_session: Some(status.run.session),
        phase: Some(format!("{:?}", status.phase)),
        phase_label: field_text(status, "phase").map(str::to_owned),
        slot_state: Some(format!("{:?}", play.slot_state)),
        slot_running: Some(play.slot_state == script::RunState::Running),
        want_run: Some(play.want_run),
        host_up: Some(play.host_up),
        failure: status
            .failure
            .as_ref()
            .map(|failure| failure.message.to_string()),
        block_reason: field_text(status, "block_reason").map(str::to_owned),
        bank_seen: field_text(status, "bank_seen").map(str::to_owned),
        bank_origin: Some(play.bank_origin),
        bank_rows: Some(play.bank_rows),
        bank_open,
        session_generation: frame.and_then(|frame| frame["session_generation"].as_u64()),
        tool_in_pack: frame
            .map(|frame| count_rows(&frame["inventory"], i64::from(fixture.tool.id))),
        coins_in_pack: frame
            .map(|frame| count_rows(&frame["inventory"], i64::from(fixture.coins.id))),
        no_walk: Some(!actions.iter().any(|action| action["kind"] == "walk")),
        no_bank_trip: Some(
            bank_open == Some(false)
                && !actions
                    .iter()
                    .any(|action| action["request"]["op"] == "open-stand"),
        ),
    }
}

/// The parked no-coins window. `None` bounds mean the whole captured run:
/// the no-coins and relog cells never resume, so every action is parked. The
/// resume cell ends the window at the fixture's own `give harpoon 1`, after
/// which the normal approach walk to a wandering fishing spot is expected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
struct ParkedWindow {
    action_end_sequence: Option<u64>,
    frame_end_tick: Option<u64>,
}

impl ParkedWindow {
    fn contains_action(self, sequence: Option<u64>) -> bool {
        match (self.action_end_sequence, sequence) {
            (Some(end), Some(sequence)) => sequence <= end,
            (Some(_), None) => false,
            (None, _) => true,
        }
    }

    fn contains_frame(self, tick: Option<u64>) -> bool {
        match (self.frame_end_tick, tick) {
            (Some(end), Some(tick)) => tick <= end,
            (Some(_), None) => false,
            (None, _) => true,
        }
    }
}

/// The parked window ends at the dispatched supply command: the capture shows
/// the cheat action once the client sends it, and everything from there on
/// belongs to the resumed fishing lifecycle.
fn parked_window(actions: &[Value], supply: Option<&str>) -> Result<ParkedWindow, String> {
    let Some(command) = supply else {
        return Ok(ParkedWindow::default());
    };
    let rows = actions
        .iter()
        .filter(|action| {
            action["kind"] == "other-request"
                && action["origin"] == "cheat"
                && action["request"].as_str() == Some(command)
        })
        .collect::<Vec<_>>();
    match rows.as_slice() {
        [row] => Ok(ParkedWindow {
            action_end_sequence: row["sequence"].as_u64(),
            frame_end_tick: row["snapshot_tick"].as_u64(),
        }),
        rows => Err(format!(
            "the parked window needs exactly one {command:?} cheat action, observed {}",
            rows.len()
        )),
    }
}

/// The no-coins lifecycle dispatches no shop action, walk or bank trip while
/// parked. A resumed fishing approach walk is outside the window; a walk, a
/// Trade, a shop button or a bank open inside it still fails.
fn no_coins_park_failures(
    actions: &[Value],
    frames: &[Value],
    window: ParkedWindow,
) -> Vec<String> {
    let mut walks = Vec::new();
    let mut shop = Vec::new();
    for action in actions
        .iter()
        .filter(|action| window.contains_action(action["sequence"].as_u64()))
    {
        let sequence = action["sequence"].as_u64().unwrap_or(0);
        if action["kind"] == "walk" {
            walks.push(sequence);
        }
        let trade = action["request"]["op"] == "npc"
            && action["request"]["action"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("trade"));
        let button = action["request"]["debug"]
            .as_str()
            .is_some_and(|debug| debug.starts_with("ShopButton {"));
        if action["request"]["op"] == "open-stand" || trade || button {
            shop.push(sequence);
        }
    }
    let bank_open = frames.iter().any(|frame| {
        window.contains_frame(frame["snapshot_tick"].as_u64())
            && frame["bank_open"].as_bool() == Some(true)
    });
    if walks.is_empty() && shop.is_empty() && !bank_open {
        return Vec::new();
    }
    vec![format!(
        "no-coins lifecycle dispatched a shop action, walk, or bank trip while parked: window={window:?} walks={walks:?} shop_actions={shop:?} bank_open={bank_open}"
    )]
}

fn oracle_give(sequence: u64, tick: u64) -> Value {
    json!({
        "sequence": sequence,
        "kind": "other-request",
        "origin": "cheat",
        "tick": tick,
        "snapshot_tick": tick,
        "request": "give harpoon 1",
        "accepted": null,
        "wire_decoded": false,
        "wire_opcodes": [],
    })
}

fn oracle_open_stand(sequence: u64, tick: u64) -> Value {
    json!({
        "sequence": sequence,
        "kind": "interaction",
        "snapshot_tick": tick,
        "request": {"op": "open-stand", "name": "Bank booth"},
        "accepted": true,
        "wire_decoded": true,
        "wire_opcodes": [67, 45],
        "snapshot": {"inventory": []},
    })
}

fn oracle_bank_frame(tick: u64, open: bool) -> Value {
    json!({"snapshot_tick": tick, "bank_open": open})
}

#[test]
fn park_resume_oracle_scopes_the_no_coins_window_before_the_supply() {
    // The real pass 1 shape: the parked Gatherer is supplied at tick 35 and
    // only then walks to the wandering fishing spot at tick 449.
    let actions = vec![
        oracle_give(1, 35),
        oracle_walk(2, 449),
        oracle_gather(3, 460),
    ];
    let window = parked_window(&actions, Some("give harpoon 1")).expect("one supply action");
    assert_eq!(
        window,
        ParkedWindow {
            action_end_sequence: Some(1),
            frame_end_tick: Some(35),
        }
    );
    let frames = vec![oracle_bank_frame(30, false), oracle_bank_frame(460, false)];
    assert_eq!(
        no_coins_park_failures(&actions, &frames, window),
        Vec::<String>::new()
    );
    // The old whole-run reading flagged the resumed approach walk.
    assert!(!no_coins_park_failures(&actions, &frames, ParkedWindow::default()).is_empty());
}

#[test]
fn park_resume_oracle_still_rejects_parked_walks_shop_actions_and_bank_trips() {
    let harry = keeper_row(2169, 576, "Harry", 2_834, 3_445);
    let parked = vec![
        (
            "walks=[1]",
            vec![oracle_walk(1, 20), oracle_give(2, 35)],
            Vec::new(),
        ),
        (
            "shop_actions=[1]",
            vec![oracle_open_stand(1, 20), oracle_give(2, 35)],
            Vec::new(),
        ),
        (
            "shop_actions=[1]",
            vec![oracle_buy(1, 20, HARPOON_ID, 0), oracle_give(2, 35)],
            Vec::new(),
        ),
        (
            "shop_actions=[1]",
            vec![oracle_trade(1, 20, 2169, harry), oracle_give(2, 35)],
            Vec::new(),
        ),
        (
            "bank_open=true",
            vec![oracle_give(1, 35)],
            vec![oracle_bank_frame(20, true)],
        ),
    ];
    for (needle, actions, frames) in parked {
        let window = parked_window(&actions, Some("give harpoon 1")).expect("one supply action");
        let failures = no_coins_park_failures(&actions, &frames, window);
        assert_eq!(failures.len(), 1, "{needle}: {failures:?}");
        assert!(failures[0].contains(needle), "{needle}: {failures:?}");
    }
    // A bank open after the supply belongs to the resumed lifecycle, and the
    // no-coins and relog cells (no supply) keep the whole-run reading.
    let resumed = vec![oracle_give(1, 35), oracle_walk(2, 449)];
    let frames = vec![oracle_bank_frame(460, true)];
    let window = parked_window(&resumed, Some("give harpoon 1")).expect("one supply action");
    assert_eq!(
        no_coins_park_failures(&resumed, &frames, window),
        Vec::<String>::new()
    );
    assert!(!no_coins_park_failures(&resumed, &frames, ParkedWindow::default()).is_empty());
    // A resume whose supply command is absent from the capture cannot be
    // bounded, so it fails instead of silently widening the window.
    assert!(parked_window(&resumed[1..], Some("give harpoon 1")).is_err());
}

fn relog_park_preserved(initial: &ParkObservation, observation: &ParkObservation) -> bool {
    let reason_matches = match (
        initial.block_reason.as_deref(),
        observation.block_reason.as_deref(),
        observation.bank_seen.as_deref(),
    ) {
        (Some(before), Some(after), Some(bank_seen)) => {
            parked_reason_for_bank_seen(before, bank_seen).is_some_and(|expected| expected == after)
        }
        _ => false,
    };
    reason_matches
        && observation.phase.as_deref() == Some("Blocked")
        && observation.phase_label.as_deref() == Some("blocked")
        && observation.want_run == Some(true)
        && observation.host_up.is_some()
        && matches!(
            (observation.slot_state.as_deref(), observation.slot_running),
            (Some("Running"), Some(true)) | (Some("Paused"), Some(false))
        )
        && observation.failure.is_none()
        && observation.run_slot == initial.run_slot
        && observation.run_generation == initial.run_generation
        && observation.run_session != initial.run_session
        && observation.session_generation != initial.session_generation
        && observation.bank_origin.as_deref() == Some("Hint")
        && observation
            .bank_rows
            .as_ref()
            .is_some_and(|rows| rows.is_empty())
        && observation.bank_open == Some(false)
        && observation.tool_in_pack == Some(0)
        && observation.coins_in_pack == Some(0)
        && observation.no_walk == Some(true)
        && observation.no_bank_trip == Some(true)
}

fn relog_park_settled(
    observation: &ParkObservation,
    clock_accepted: bool,
    elapsed: Duration,
) -> Result<bool, &'static str> {
    // A published ready row and the slot gate can straddle a pump turn.
    // Neither a loading scene nor its retained Paused state is a final pass.
    if observation.host_up == Some(true) && observation.slot_running == Some(true) && clock_accepted
    {
        Ok(true)
    } else if elapsed > Duration::from_secs(30) {
        Err("Running readiness and the 600 ms clock did not stabilize after relog")
    } else {
        Ok(false)
    }
}

fn relog_park_oracle_fixture() -> (ParkObservation, ParkObservation) {
    let initial_reason = "no Harpoon in the pack, worn, or in the bank as seen less than a minute ago this session (0 rows); nobody sells it; waiting: put a Harpoon in the pack";
    let after_relog_reason = "no Harpoon in the pack, worn, or in the bank as seen less than a minute ago from a saved hint (0 rows); nobody sells it; waiting: put a Harpoon in the pack";
    let initial = ParkObservation {
        run_slot: Some(1),
        run_generation: Some(3),
        run_session: Some(1),
        session_generation: Some(2),
        block_reason: Some(initial_reason.into()),
        bank_seen: Some("Session, less than a minute ago, 0 rows".into()),
        bank_origin: Some("Session".into()),
        ..ParkObservation::default()
    };
    let loading = ParkObservation {
        run_slot: Some(1),
        run_generation: Some(3),
        run_session: Some(2),
        session_generation: Some(3),
        phase: Some("Blocked".into()),
        phase_label: Some("blocked".into()),
        slot_state: Some("Paused".into()),
        slot_running: Some(false),
        want_run: Some(true),
        host_up: Some(false),
        block_reason: Some(after_relog_reason.into()),
        bank_seen: Some("Hint (saved), less than a minute ago, 0 rows".into()),
        bank_origin: Some("Hint".into()),
        bank_rows: Some(Vec::new()),
        bank_open: Some(false),
        tool_in_pack: Some(0),
        coins_in_pack: Some(0),
        no_walk: Some(true),
        no_bank_trip: Some(true),
        ..ParkObservation::default()
    };
    (initial, loading)
}

#[test]
fn relog_park_oracle_preserves_a_readiness_pause_until_the_scene_returns() {
    let (initial, mut observation) = relog_park_oracle_fixture();
    assert!(relog_park_preserved(&initial, &observation));
    assert_eq!(
        relog_park_settled(&observation, true, Duration::ZERO),
        Ok(false)
    );
    observation.host_up = Some(true);
    assert!(relog_park_preserved(&initial, &observation));
    assert_eq!(
        relog_park_settled(&observation, true, Duration::ZERO),
        Ok(false)
    );
    observation.slot_state = Some("Running".into());
    observation.slot_running = Some(true);
    assert!(relog_park_preserved(&initial, &observation));
    assert_eq!(
        relog_park_settled(&observation, false, Duration::ZERO),
        Ok(false)
    );
    assert_eq!(
        relog_park_settled(&observation, true, Duration::ZERO),
        Ok(true)
    );
}

#[test]
fn relog_park_oracle_rejects_changed_park_or_operator_pause() {
    type Change = fn(&mut ParkObservation);
    let (initial, observation) = relog_park_oracle_fixture();
    let bad_samples: &[(&str, Change)] = &[
        ("operator Pause", |sample| sample.want_run = Some(false)),
        ("missing intent", |sample| sample.want_run = None),
        ("missing readiness", |sample| sample.host_up = None),
        ("Idle", |sample| sample.slot_state = Some("Idle".into())),
        ("inconsistent gate", |sample| {
            sample.slot_running = Some(true)
        }),
        ("woken phase", |sample| {
            sample.phase = Some("Working".into())
        }),
        ("woken label", |sample| {
            sample.phase_label = Some("gathering".into())
        }),
        ("terminal failure", |sample| {
            sample.failure = Some("failed".into())
        }),
        ("different block reason", |sample| {
            sample.block_reason = Some("changed".into())
        }),
        ("different slot", |sample| sample.run_slot = Some(2)),
        ("different run", |sample| sample.run_generation = Some(4)),
        ("old native session", |sample| sample.run_session = Some(1)),
        ("old client session", |sample| {
            sample.session_generation = Some(2)
        }),
        ("fresh bank evidence", |sample| {
            sample.bank_origin = Some("Session".into())
        }),
        ("changed bank rows", |sample| {
            sample.bank_rows = Some(vec![(995, 1)])
        }),
        ("missing bank rows", |sample| sample.bank_rows = None),
        ("open bank", |sample| sample.bank_open = Some(true)),
        ("tool arrived", |sample| sample.tool_in_pack = Some(1)),
        ("coins arrived", |sample| sample.coins_in_pack = Some(1)),
        ("walk", |sample| sample.no_walk = Some(false)),
        ("bank trip", |sample| sample.no_bank_trip = Some(false)),
    ];
    for (name, change) in bad_samples {
        let mut bad = observation.clone();
        change(&mut bad);
        assert!(!relog_park_preserved(&initial, &bad), "{name}");
    }
}

#[test]
fn relog_park_oracle_rejects_a_pause_or_load_that_never_settles() {
    let (_, mut observation) = relog_park_oracle_fixture();
    let deadline = Duration::from_secs(30) + Duration::from_millis(1);
    assert!(relog_park_settled(&observation, true, deadline).is_err());
    observation.host_up = Some(true);
    assert!(relog_park_settled(&observation, true, deadline).is_err());
    observation.slot_state = Some("Running".into());
    observation.slot_running = Some(true);
    observation.host_up = Some(false);
    assert!(relog_park_settled(&observation, true, deadline).is_err());
    observation.host_up = Some(true);
    assert!(relog_park_settled(&observation, false, deadline).is_err());
}

fn record_final_status(
    play: &super::Play,
    account: &str,
    trace: &Arc<Mutex<LiveTrace>>,
    status: &ScriptStatus,
) {
    let slot_state = play.script_state(account);
    let current = trace.lock().frames.last().cloned();
    let bank = play.bank_rows(account);
    let mut guard = trace.lock();
    guard.final_phase = Some(format!("{:?}", status.phase));
    guard.final_phase_label = field_text(status, "phase").map(str::to_owned);
    guard.final_slot_state = Some(format!("{slot_state:?}"));
    guard.final_slot_running = Some(slot_state == script::RunState::Running);
    guard.final_failure = status
        .failure
        .as_ref()
        .map(|failure| failure.message.to_string());
    guard.final_block_reason = field_text(status, "block_reason").map(str::to_owned);
    guard.final_bank_open = current
        .as_ref()
        .and_then(|frame| frame["bank_open"].as_bool());
    guard.final_shop_open = current
        .as_ref()
        .and_then(|frame| frame["shop_open"].as_bool());
    guard.final_bank_origin = Some(origin_name(bank.origin));
    guard.final_bank_rows = Some(bank.rows);
}

fn over_target_failures(actions: &[Value], frames: &[Value], item_id: i32) -> Vec<String> {
    let mut failures = Vec::new();
    for snapshot in frames
        .iter()
        .chain(actions.iter().map(|action| &action["snapshot"]))
    {
        let held = held_total(snapshot, i64::from(item_id));
        if held > 1 {
            failures.push(format!(
                "held tool count exceeded target 1 at tick {:?}: {held}",
                snapshot["snapshot_tick"]
            ));
        }
    }
    failures
}

fn run_cell(case: Case) {
    run_cell_with_transition(case, ParkTransition::None);
}

fn run_cell_with_transition(case: Case, transition: ParkTransition) {
    assert!(
        transition == ParkTransition::None || case == Case::NoCoins,
        "G2 lifecycle transitions use the no-coins Harpoon fixture"
    );
    assert_eq!(std::env::var("LIVE").as_deref(), Ok("1"), "requires LIVE=1");
    assert_eq!(
        std::env::var("BOT_CPU").as_deref(),
        Ok("1"),
        "Engine {} cells require BOT_CPU=1",
        case.engine_name()
    );
    assert_eq!(
        std::env::var("BOT_LIVE_NAME_PREFIX").as_deref(),
        Ok("gsh"),
        "this branch owns the gsh account namespace"
    );
    assert_eq!(
        std::env::var("GATHERER_GAME_PORT").as_deref(),
        Ok(case.game_port_text()),
        "use Engine {} on its configured game port",
        case.engine_name()
    );
    assert_eq!(
        std::env::var("GATHERER_HTTP_PORT").as_deref(),
        Ok(case.http_port_text()),
        "use Engine {} on its configured HTTP port",
        case.engine_name()
    );
    let scenario_name = transition.scenario_name(case);
    let game_port = case.game_port();
    let http_port = case.http_port();

    let evidence_root = PathBuf::from(
        std::env::var_os("LIVE_EVIDENCE_DIR").expect("LIVE_EVIDENCE_DIR is required"),
    );
    let account = super::mint_live_names(1)
        .pop()
        .expect("mint one gsh account");
    let relog_hint_path = if transition == ParkTransition::Relog {
        let home = PathBuf::from(std::env::var_os("HOME").expect("isohome HOME"));
        let identity = api::local_state::AccountKey::try_new(PROFILE, &account)
            .expect("a minted live name is a login identity");
        let root = crate::local_state::StateRoot::new(home.join(".274bot"));
        assert!(
            root.database_file().starts_with(&home),
            "bank hint must remain under isohome HOME"
        );
        assert!(
            root.stored_bank_hint(PROFILE, identity.account())
                .expect("the state database is readable")
                .is_none(),
            "minted account must not have a prior bank hint before the relog cell: {}",
            root.database_file().display()
        );
        Some((root, identity.account().to_string()))
    } else {
        None
    };
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let evidence = evidence_root.join(format!("{scenario_name}-{account}-utc-{epoch}Z"));
    let scratch = evidence.join("scratch");
    std::fs::create_dir_all(&scratch).expect("create evidence scratch");
    let options = live_profile(&scratch).expect("live profile options");
    let profile = options
        .resolve_preset(None)
        .and_then(|resolved| resolved.bind())
        .expect("bind selected R289 profile");
    assert_eq!(
        profile.client().game_host(),
        "127.0.0.1",
        "loopback Engine {} only",
        case.engine_name()
    );
    assert_eq!(profile.name(), PROFILE, "bank hint profile identity");
    let selected = profile.game_data().expect("selected R289 game data");
    let start = case.start(&selected);
    let pickaxe_ids = if case.is_mining() {
        api::gather_tools::PICKAXES
            .iter()
            .map(|pickaxe| {
                item_fact(&selected, pickaxe.alias)
                    .unwrap_or_else(|error| panic!("R289 pickaxe fixture: {error}"))
                    .id
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let knife_id = if case.is_mining() {
        item_fact(&selected, "knife")
            .unwrap_or_else(|error| panic!("R289 knife fixture: {error}"))
            .id
    } else {
        0
    };
    let logs_id = if case.is_mining() {
        item_fact(&selected, "logs")
            .unwrap_or_else(|error| panic!("R289 logs fixture: {error}"))
            .id
    } else {
        0
    };
    let template = SharedClientTemplate::load(Arc::clone(&profile)).expect("client template");
    let world = template.world().expect("selected R289 navigation world");
    if world.named_bank_facts().is_none() {
        world
            .bind_named_bank_facts(&selected)
            .expect("bind selected R289 service facts before Play starts");
    }
    if world.shop_keeper_facts().is_none() {
        world
            .bind_shop_keeper_facts(&selected)
            .expect("bind selected R289 shop facts before fixture lookup");
    }
    let keepers = Arc::clone(
        world
            .shop_keeper_facts()
            .expect("selected R289 shop keeper placements"),
    );
    let fixture = fixture(case, &selected, &keepers)
        .unwrap_or_else(|error| panic!("R289 content fixture: {error}"));
    assert_eq!(fixture.coins.id, COIN_ID, "pinned coins id");
    match case {
        Case::Harpoon | Case::NoCoins => assert_eq!(fixture.tool.id, HARPOON_ID),
        Case::AxeWear => assert_eq!(fixture.tool.id, IRON_AXE_ID),
        Case::PickaxeKnife => assert_eq!(fixture.tool.alias, "adamant_pickaxe"),
    }
    let rune_quote = if case.is_mining() {
        let rune = item_fact(&selected, "rune_pickaxe")
            .unwrap_or_else(|error| panic!("R289 rune pickaxe fixture: {error}"));
        let vendor = api::shop_facts::vendor_by_keeper_config(&selected, case.keeper(), rune.id)
            .unwrap_or_else(|error| panic!("Nurmof rune quote: {error:?}"))
            .expect("Nurmof's stocked Rune pickaxe row");
        Some(api::shop_facts::quote(
            vendor.record,
            vendor.item,
            1,
            vendor.item.baseline,
        ))
    } else {
        None
    };
    if let Some(rune_quote) = rune_quote {
        assert!(
            i64::from(case.coin_seed()) > rune_quote,
            "seeded coins must exceed Nurmof's Rune pickaxe quote {rune_quote}"
        );
    }
    if case == Case::AxeWear {
        assert_eq!(fixture.primary.baseline, 5, "Bob's pinned Iron axe stock");
        assert_eq!(fixture.primary.cost, 56, "selected R289 Iron axe cost");
        assert_eq!(fixture.primary.sell, 1_000, "Bob's sell multiplier");
        assert_eq!(fixture.primary.delta, 20, "Bob's shop delta");
        assert_eq!(
            fixture.primary.quote, 56,
            "Iron axe quote at Bob's baseline stock"
        );
        assert_eq!(
            fixture.primary.reserve, 113,
            "two-chunk Iron axe purchase reserve"
        );
    }
    assert!(
        fixture
            .placements
            .iter()
            .any(|placement| placement.keeper_id == fixture.keeper.id
                && placement.placement_tile == fixture.keeper.placement_tile),
        "pinned {} placement must be one of the product's eligible vendors",
        fixture.keeper.name
    );
    assert!(
        fixture.primary.quote > 0,
        "pinned shop quote must be positive: {}",
        fixture.primary.quote
    );
    if case != Case::NoCoins {
        assert!(
            i64::from(case.coin_seed()) >= fixture.primary.quote,
            "account-only coin seed {} cannot fund selected shop quote {}",
            case.coin_seed(),
            fixture.primary.quote
        );
    }
    let seed_commands = case.seed().to_vec();
    let trace = Arc::new(Mutex::new(LiveTrace::default()));
    let capture = Arc::new(StdMutex::new(CombatCapture::default()));
    let _capture_registration = CaptureRegistration::install(&account, Arc::clone(&capture));
    let cell = Cell::new(
        CELL_BOUND,
        case.seed(),
        |_| true,
        &[COIN_ID, HARPOON_ID, IRON_AXE_ID],
        json!({
            "scenario": scenario_name,
            "transition": transition,
            "case": case,
            "seed_commands": seed_commands,
            "bank_coins": case.coin_seed(),
            "start": start,
            "shop": case.keeper(),
            "tool": fixture.tool,
            "cell_bound_ms": CELL_BOUND.as_millis(),
            "engine": {"game_port": game_port, "http_port": http_port, "tick_ms": 600},
        }),
        |_| true,
        evidence.join("bank-fixture"),
    );
    let preparation_started = cell.preparation_started;
    let cell = Arc::new(Mutex::new(cell));
    let frame_cell = Arc::clone(&cell);
    let frame_trace = Arc::clone(&trace);
    let frame_packets = Arc::new(Mutex::new(DriverPacketCounts::default()));
    let callback_packets = Arc::clone(&frame_packets);
    let frame_account = account.clone();
    let observer = Arc::new(Mutex::new(GameSnapshot::new()));
    let frame_observer = Arc::clone(&observer);
    let play = run_with_template(
        template,
        true,
        vec![Profile {
            username: account.clone(),
            password: account.clone().into(),
            uid: (epoch % i32::MAX as u64) as i32,
            settings: ProfileSettings::default(),
        }],
        |_| (None, None),
        move |client, username, _| {
            if username != frame_account {
                return;
            }
            frame(client, &frame_cell, &frame_account);
            if !client.ingame || client.scene_state != 2 {
                return;
            }
            let mut observer = frame_observer.lock();
            observer.rebuild(client);
            let row = frame_value(&observer, client.gens.session, client.gens.player_info);
            let (start_requested, finish_requested) = {
                let mut trace = frame_trace.lock();
                trace.clock = observer.tick_health();
                let start_requested = trace.start_requested;
                let finish_requested = trace.finish_requested;
                if trace.frames.last() != Some(&row) {
                    trace.frames.push(row);
                }
                (start_requested, finish_requested)
            };
            if start_requested {
                let mut trace = frame_trace.lock();
                if !trace.start_baseline_recorded {
                    combat_proof::record_start_baseline(&frame_account, &observer);
                    trace.start_baseline_recorded = true;
                }
                let mut packets = callback_packets.lock();
                if !packets.started() {
                    packets.begin(client, observer.tick());
                } else if finish_requested {
                    packets.finish(client, observer.tick());
                } else {
                    packets.observe(client, observer.tick());
                }
            }
        },
    )
    .unwrap_or_else(|error| panic!("start local Engine {} Play: {error:?}", case.engine_name()));
    let relog_arm = if transition == ParkTransition::Relog {
        Some(play.arm(&account).expect("the gsh account slot arm"))
    } else {
        None
    };
    let named_banks = play.named_banks();
    let bank_name = named_banks
        .banks()
        .iter()
        .find(|bank| bank.name.contains("Draynor"))
        .map(|bank| Arc::<str>::from(bank.name))
        .expect("selected bank facts contain Draynor");
    let expected_bank_rows = if case.coin_seed() > 0 {
        vec![(fixture.coins.id, case.coin_seed())]
    } else {
        Vec::new()
    };
    let primer_trace = Arc::clone(&trace);
    let prime_cell = Arc::clone(&cell);
    let mut primer = Some(BankPrimer {
        facts: Arc::clone(&named_banks),
        bank_name: Arc::clone(&bank_name),
        expected_rows: expected_bank_rows.clone(),
        trace: primer_trace,
        cell: prime_cell,
        step: PrimeStep::Record,
        select: None,
        open: None,
        close: None,
        access: None,
    });
    let mut login_ready = false;
    let mut stage = RunStage::Prepare;
    let mut cell_failure = None::<String>;
    let mut final_status = None::<Arc<ScriptStatus>>;
    let operation_deadline = Instant::now() + PREPARATION_DEADLINE + CELL_BOUND;
    loop {
        check_prerequisites(
            &play,
            &account,
            preparation_started,
            &mut login_ready,
            &cell,
        );
        if Instant::now() >= operation_deadline {
            cell_failure = Some(format!("{} exceeded its fixed live deadline", case.name()));
            break;
        }
        if let Some(failure) = fixture_terminal_failure(&cell) {
            cell_failure = Some(failure);
            break;
        }
        let status = play.script_native_status(&account);
        if let Some(status) = status.as_ref() {
            combat_proof::record_status(&account, status, None);
        }
        match stage {
            RunStage::Prepare => {
                let clock = trace.lock().clock;
                let accepted = clock
                    .median_ms
                    .is_some_and(|median| (570..=630).contains(&median));
                if clock.median_ms.is_some() && !accepted {
                    cell_failure = Some(format!(
                        "Engine {} tick clock is not 600 ms: {clock:?}",
                        case.engine_name()
                    ));
                    break;
                }
                let begin = {
                    let mut guard = cell.lock();
                    if accepted
                        && guard.phase == Prep::Ready
                        && guard.script_started.is_none()
                        && Instant::now().duration_since(guard.last_action)
                            >= Duration::from_secs(1)
                    {
                        guard.script_started = Some(Instant::now());
                        true
                    } else {
                        false
                    }
                };
                if begin {
                    let rows = play.bank_rows(&account);
                    if rows.origin != Origin::Unknown || !rows.rows.is_empty() {
                        cell_failure = Some(format!(
                            "fresh profile did not begin with Unknown bank memory: {rows:?}"
                        ));
                        break;
                    }
                    let script = primer.take().expect("bank primer starts once");
                    match play.script_start_handle().start_test_script(
                        &account,
                        Box::new(script),
                        Some(Arc::clone(&selected)),
                    ) {
                        Ok(run) if play.script_native_run(&account) == Some(run) => {
                            play.wake(&account);
                            stage = RunStage::Prime;
                        }
                        Ok(_) => {
                            cell_failure = Some("Play did not publish the bank-primer run".into());
                            break;
                        }
                        Err(error) => {
                            cell_failure = Some(format!("Play refused bank primer: {error}"));
                            break;
                        }
                    }
                }
            }
            RunStage::Prime => {
                let prime = trace.lock().prime.clone();
                if let Some(error) = prime.failure {
                    cell_failure = Some(error);
                    break;
                }
                if prime.complete {
                    play.script_stop(&account);
                    let rows = play.bank_rows(&account);
                    if rows.origin != Origin::Session || rows.rows != expected_bank_rows {
                        cell_failure = Some(format!(
                            "bank primer did not leave the exact Session memory: {rows:?} expected {expected_bank_rows:?}"
                        ));
                        break;
                    }
                    match play.cheat(&account, &tele_args(start)) {
                        Ok(()) => stage = RunStage::Travel,
                        Err(error) => {
                            cell_failure =
                                Some(format!("teleport to the real start site: {error}"));
                            break;
                        }
                    }
                }
            }
            RunStage::Travel => {
                let current = trace.lock().frames.last().cloned();
                let Some(current) = current else {
                    thread::sleep(POLL_INTERVAL);
                    continue;
                };
                let tile = current["tile"].as_array().and_then(|tile| {
                    Some((
                        i32::try_from(tile.first()?.as_i64()?).ok()?,
                        i32::try_from(tile.get(1)?.as_i64()?).ok()?,
                        i32::try_from(tile.get(2)?.as_i64()?).ok()?,
                    ))
                });
                let expected_tile = (start.x, start.z, start.level);
                let bank_rows = play.bank_rows(&account);
                if tile == Some(expected_tile)
                    && current["bank_open"] == false
                    && bank_rows.origin == Origin::Session
                    && bank_rows.rows == expected_bank_rows
                {
                    let mut guard = trace.lock();
                    guard.start_requested = true;
                    guard.start_session = current["session_generation"].as_u64();
                    guard.start_player_info = current["player_info_generation"].as_u64();
                    guard.start_game_tick =
                        current["snapshot_tick"].as_u64().map(|tick| tick as u32);
                    guard.start_tile = tile;
                    guard.start_bank_origin = Some(origin_name(bank_rows.origin));
                    guard.start_bank_rows = Some(bank_rows.rows.clone());
                    guard.start_inventory = Some(current["inventory"].clone());
                    guard.start_equipment = Some(current["equipment"].clone());
                    guard.start_server_closes = current["shop_server_closes"].as_u64();
                    let start_tool_count = held_total(&current, i64::from(fixture.tool.id));
                    let start_coin_count =
                        count_rows(&current["inventory"], i64::from(fixture.coins.id));
                    if start_tool_count != 0 || start_coin_count != 0 {
                        cell_failure = Some(format!(
                            "Start must hold neither tool nor bank-seeded coins: tool={start_tool_count} coins={start_coin_count}"
                        ));
                        break;
                    }
                    if case.is_mining() {
                        let start_pickaxe_count = pickaxe_ids
                            .iter()
                            .map(|id| held_total(&current, i64::from(*id)))
                            .sum::<i64>();
                        let start_knife_count =
                            count_rows(&current["inventory"], i64::from(knife_id));
                        let start_logs_count =
                            count_rows(&current["inventory"], i64::from(logs_id));
                        if start_pickaxe_count != 0 || start_knife_count < 1 || start_logs_count < 3
                        {
                            cell_failure = Some(format!(
                                "Knife seed must start with knife and three logs and no held pickaxe: pickaxes={start_pickaxe_count} knife={start_knife_count} logs={start_logs_count}"
                            ));
                            break;
                        }
                    }
                    let action_count = capture
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .actions
                        .len();
                    guard.start_action_index = Some(action_count);
                    drop(guard);
                    let settings = settings(case);
                    match play.script_start(&account, script::CompiledId("Gatherer"), settings) {
                        Ok(()) => stage = RunStage::Gather,
                        Err(error) => {
                            cell_failure = Some(format!("Gatherer Start: {error}"));
                            break;
                        }
                    }
                }
            }
            RunStage::Gather => {
                if let Some(status) = status.as_ref() {
                    final_status = Some(status.clone());
                    record_final_status(&play, &account, &trace, status);
                    if status.failure.is_some() {
                        cell_failure =
                            Some(format!("Gatherer terminal failure: {:?}", status.failure));
                        break;
                    }
                    let needs_initial_park = case == Case::NoCoins
                        && status.phase == NativePhase::Blocked
                        && trace.lock().park_lifecycle.initial.is_none();
                    if needs_initial_park {
                        let start_index = trace.lock().start_action_index.unwrap_or(0);
                        let actions = capture
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .actions
                            .iter()
                            .skip(start_index)
                            .cloned()
                            .collect::<Vec<_>>();
                        let observation =
                            park_observation(status, &trace, &actions, &fixture, || {
                                read_park_play_snapshot(&play, &account)
                            });
                        trace.lock().park_no_walk = observation.no_walk;
                        trace.lock().park_lifecycle.initial = Some(observation.clone());
                        let expected = observation.bank_seen.as_deref().and_then(|seen| {
                            expected_empty_bank_block(
                                &selected,
                                &fixture.tool,
                                seen,
                                play.map_members(),
                            )
                        });
                        if observation.phase.as_deref() != Some("Blocked")
                            || observation.phase_label.as_deref() != Some("blocked")
                            || observation.run_slot.is_none()
                            || observation.run_generation.is_none()
                            || observation.run_session.is_none()
                            || observation.session_generation.is_none()
                            || observation.slot_running != Some(true)
                            || observation.failure.is_some()
                            || observation.block_reason.is_none()
                            || observation.bank_origin.as_deref() != Some("Session")
                            || observation
                                .bank_rows
                                .as_ref()
                                .is_none_or(|rows| !rows.is_empty())
                            || observation.bank_open != Some(false)
                            || observation.tool_in_pack != Some(0)
                            || observation.coins_in_pack != Some(0)
                            || observation.no_walk != Some(true)
                            || observation.no_bank_trip != Some(true)
                        {
                            cell_failure = Some(format!(
                                "supply shortage did not park Running/Blocked without failure, movement, or a bank trip: {observation:?}"
                            ));
                            break;
                        }
                        if expected.as_deref() != observation.block_reason.as_deref() {
                            cell_failure = Some(format!(
                                "exact no-coins block_reason mismatch: expected {expected:?}, got {:?}",
                                observation.block_reason
                            ));
                            break;
                        }
                        match transition {
                            ParkTransition::None => stage = RunStage::Done,
                            ParkTransition::Resume => {
                                play.script_pause(&account);
                                trace.lock().park_lifecycle.pause_requested = true;
                                stage = RunStage::ParkResumePause {
                                    since: Instant::now(),
                                };
                            }
                            ParkTransition::Relog => {
                                trace.lock().finish_requested = true;
                                stage = RunStage::ParkRelogTraceFinish {
                                    since: Instant::now(),
                                };
                            }
                        }
                    }
                }
                if case != Case::NoCoins || transition == ParkTransition::Resume {
                    let action_start = trace.lock().start_action_index.unwrap_or(0);
                    let actions = capture
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .actions
                        .iter()
                        .skip(action_start)
                        .cloned()
                        .collect::<Vec<_>>();
                    let observed_frames = trace.lock().frames.clone();
                    if let Some(action) = gather_action(&actions, &observed_frames, case, start, 12)
                    {
                        let tick = action["snapshot_tick"].as_u64().unwrap_or(0) as u32;
                        let mut guard = trace.lock();
                        guard.gather_action = Some(action);
                        guard.content_window_end_tick =
                            Some(tick.wrapping_add(case.content_window() as u32));
                    }
                    if content_window_finished(&trace) {
                        stage = RunStage::Done;
                    }
                }
            }
            RunStage::ParkResumePause { since } => {
                if play.script_state(&account) == script::RunState::Paused {
                    trace.lock().park_lifecycle.pause_observed = true;
                    match play.cheat(&account, "give harpoon 1") {
                        Ok(()) => {
                            trace.lock().park_lifecycle.supply_command =
                                Some("give harpoon 1".into());
                            stage = RunStage::ParkResumeSupply {
                                since: Instant::now(),
                            };
                        }
                        Err(error) => {
                            cell_failure =
                                Some(format!("account-only Harpoon arrival was refused: {error}"));
                            break;
                        }
                    }
                } else if since.elapsed() > Duration::from_secs(30) {
                    cell_failure =
                        Some("Gatherer did not enter Paused before supply arrival".into());
                    break;
                }
            }
            RunStage::ParkResumeSupply { since } => {
                let supplied = trace
                    .lock()
                    .frames
                    .last()
                    .is_some_and(|frame| held_total(frame, i64::from(fixture.tool.id)) == 1);
                if supplied {
                    trace.lock().park_lifecycle.supply_observed = true;
                    play.script_resume(&account);
                    trace.lock().park_lifecycle.resume_requested = true;
                    stage = RunStage::ParkResumeObserve {
                        since: Instant::now(),
                    };
                } else if since.elapsed() > Duration::from_secs(30) {
                    cell_failure =
                        Some("account-only Harpoon arrival did not reach the pack".into());
                    break;
                }
            }
            RunStage::ParkResumeObserve { since } => {
                if let Some(status) = status.as_ref() {
                    final_status = Some(status.clone());
                    record_final_status(&play, &account, &trace, status);
                    if status.failure.is_some() {
                        cell_failure = Some(format!(
                            "Gatherer failed after Resume: {:?}",
                            status.failure
                        ));
                        break;
                    }
                    if play.script_state(&account) == script::RunState::Running
                        && status.phase != NativePhase::Blocked
                    {
                        let initial = trace
                            .lock()
                            .park_lifecycle
                            .initial
                            .clone()
                            .expect("Resume follows an observed park");
                        if status.run.slot != initial.run_slot.unwrap_or(u64::MAX)
                            || status.run.run != initial.run_generation.unwrap_or(u64::MAX)
                            || Some(status.run.session) != initial.run_session
                        {
                            cell_failure = Some(format!(
                                "Resume replaced the parked native run: initial={initial:?} resumed={:?}",
                                status.run
                            ));
                            break;
                        }
                        trace.lock().park_lifecycle.resume_observed = true;
                        stage = RunStage::Gather;
                    } else if since.elapsed() > Duration::from_secs(30) {
                        cell_failure = Some("Resume did not re-plan the supplied Harpoon".into());
                        break;
                    }
                } else if since.elapsed() > Duration::from_secs(30) {
                    cell_failure = Some("Resume did not publish a native status".into());
                    break;
                }
            }
            RunStage::ParkRelogTraceFinish { since } => {
                if frame_packets.lock().finished() {
                    let Some(arm) = relog_arm.as_ref() else {
                        cell_failure = Some("relog cell has no account slot arm".into());
                        break;
                    };
                    arm.request_logout();
                    play.wake(&account);
                    trace.lock().park_lifecycle.logout_requested = true;
                    stage = RunStage::ParkRelogLogout {
                        since: Instant::now(),
                    };
                } else if since.elapsed() > Duration::from_secs(30) {
                    cell_failure = Some("Driver trace did not close before relog".into());
                    break;
                }
            }
            RunStage::ParkRelogLogout { since } => {
                if !play.slot_connected(&account) {
                    trace.lock().park_lifecycle.logout_observed = true;
                    let hint_written =
                        relog_hint_path
                            .as_ref()
                            .is_some_and(|(root, hint_account)| {
                                root.stored_bank_hint(PROFILE, hint_account)
                                    .ok()
                                    .flatten()
                                    .is_some()
                            });
                    if hint_written {
                        let Some(arm) = relog_arm.as_ref() else {
                            cell_failure = Some("relog cell has no account slot arm".into());
                            break;
                        };
                        arm.arm_explicit_login();
                        play.wake(&account);
                        trace.lock().park_lifecycle.relog_requested = true;
                        stage = RunStage::ParkRelogLogin {
                            since: Instant::now(),
                        };
                    } else if since.elapsed() > Duration::from_secs(30) {
                        cell_failure = Some(format!(
                            "logout did not persist bank hint {}",
                            relog_hint_path.as_ref().map_or_else(
                                || "<missing path>".to_owned(),
                                |(root, _)| root.database_file().display().to_string()
                            )
                        ));
                        break;
                    }
                } else if since.elapsed() > Duration::from_secs(30) {
                    cell_failure = Some("Gatherer account did not log out".into());
                    break;
                }
            }
            RunStage::ParkRelogLogin { since } => {
                let account_status = play
                    .statuses()
                    .into_iter()
                    .find(|status| status.username == account);
                let ready = account_status.as_ref().is_some_and(|status| {
                    status.connected
                        && status.ingame
                        && status.scene_state == 2
                        && !status.welcome_hold
                        && status.main_modal_id == -1
                });
                let initial_session = trace
                    .lock()
                    .park_lifecycle
                    .initial
                    .as_ref()
                    .and_then(|park| park.session_generation);
                let current_session = trace
                    .lock()
                    .frames
                    .last()
                    .and_then(|frame| frame["session_generation"].as_u64());
                let native = play.script_native_status(&account);
                let initial = trace.lock().park_lifecycle.initial.clone();
                let same_native_run = native.as_ref().is_some_and(|status| {
                    initial.as_ref().is_some_and(|park| {
                        status.run.slot == park.run_slot.unwrap_or(u64::MAX)
                            && status.run.run == park.run_generation.unwrap_or(u64::MAX)
                            && status.run.session != park.run_session.unwrap_or(u64::MAX)
                    })
                });
                if ready
                    && current_session.is_some_and(|session| Some(session) != initial_session)
                    && same_native_run
                    && native.as_ref().is_some_and(|status| {
                        status.phase == NativePhase::Blocked
                            && status.failure.is_none()
                            && play.script_state(&account) == script::RunState::Running
                    })
                {
                    let rows = play.bank_rows(&account);
                    if rows.origin != Origin::Hint || !rows.rows.is_empty() {
                        cell_failure = Some(format!(
                            "relog must demote the empty Session bank to an empty Hint: {rows:?}"
                        ));
                        break;
                    }
                    let Some(status) = native.as_ref() else {
                        cell_failure = Some("parked status disappeared during relog".into());
                        break;
                    };
                    let start_index = trace.lock().start_action_index.unwrap_or(0);
                    let actions = capture
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .actions
                        .iter()
                        .skip(start_index)
                        .cloned()
                        .collect::<Vec<_>>();
                    let observation = park_observation(status, &trace, &actions, &fixture, || {
                        read_park_play_snapshot(&play, &account)
                    });
                    let initial = trace
                        .lock()
                        .park_lifecycle
                        .initial
                        .clone()
                        .expect("relog follows an observed park");
                    let preserves_park = relog_park_preserved(&initial, &observation);
                    if !preserves_park {
                        cell_failure = Some(format!(
                            "relog did not preserve the Running/Blocked park without waking or a bank trip: initial={initial:?} after_relog={observation:?}"
                        ));
                        break;
                    }
                    trace.lock().park_lifecycle.after_relog = Some(observation);
                    trace.lock().park_lifecycle.relog_observed = true;
                    final_status = Some(status.clone());
                    record_final_status(&play, &account, &trace, status);
                    stage = RunStage::ParkRelogObserve {
                        since: Instant::now(),
                    };
                } else if since.elapsed() > Duration::from_secs(60) {
                    cell_failure = Some(format!(
                        "account did not relog into a new parked session: status={account_status:?} native={native:?}"
                    ));
                    break;
                }
            }
            RunStage::ParkRelogObserve { since } => {
                if let Some(status) = status.as_ref() {
                    final_status = Some(status.clone());
                    record_final_status(&play, &account, &trace, status);
                    let start_index = trace.lock().start_action_index.unwrap_or(0);
                    let actions = capture
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .actions
                        .iter()
                        .skip(start_index)
                        .cloned()
                        .collect::<Vec<_>>();
                    let observation = park_observation(status, &trace, &actions, &fixture, || {
                        read_park_play_snapshot(&play, &account)
                    });
                    let initial = trace
                        .lock()
                        .park_lifecycle
                        .initial
                        .clone()
                        .expect("relog observation follows the initial park");
                    if !relog_park_preserved(&initial, &observation) {
                        cell_failure = Some(format!(
                            "park changed during relog observation: {observation:?}"
                        ));
                        break;
                    }
                    let settled = relog_park_settled(
                        &observation,
                        trace
                            .lock()
                            .clock
                            .median_ms
                            .is_some_and(|median| (570..=630).contains(&median)),
                        since.elapsed(),
                    );
                    {
                        let mut guard = trace.lock();
                        if guard.park_lifecycle.relog_observations.last() != Some(&observation) {
                            guard
                                .park_lifecycle
                                .relog_observations
                                .push(observation.clone());
                        }
                        guard.park_lifecycle.after_relog = Some(observation);
                    }
                    match settled {
                        Ok(true) => stage = RunStage::Done,
                        Ok(false) => {}
                        Err(reason) => {
                            cell_failure = Some(reason.into());
                            break;
                        }
                    }
                } else if since.elapsed() > Duration::from_secs(30) {
                    cell_failure = Some("native status disappeared after relog".into());
                    break;
                }
            }
            RunStage::Done => {
                trace.lock().finish_requested = true;
                stage = RunStage::Finish;
            }
            RunStage::Finish if frame_packets.lock().finished() => break,
            RunStage::Finish => {}
        }
        thread::sleep(POLL_INTERVAL);
    }
    play.script_stop(&account);

    if !trace
        .lock()
        .clock
        .median_ms
        .is_some_and(|median| (570..=630).contains(&median))
    {
        cell_failure.get_or_insert_with(|| {
            format!(
                "Engine {} PLAYER_INFO clock failed: {:?}",
                case.engine_name(),
                trace.lock().clock
            )
        });
    }
    let all_actions = capture
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .actions
        .clone();
    let start_action_index = trace.lock().start_action_index.unwrap_or(0);
    let gather_actions = all_actions
        .iter()
        .skip(start_action_index)
        .cloned()
        .collect::<Vec<_>>();
    let start_game_tick = trace.lock().start_game_tick.unwrap_or(0);
    let start_session = trace.lock().start_session.unwrap_or(0);
    let game_frames = trace
        .lock()
        .frames
        .iter()
        .filter(|frame| {
            frame["session_generation"].as_u64() == Some(start_session)
                && frame["snapshot_tick"]
                    .as_u64()
                    .is_some_and(|tick| tick >= u64::from(start_game_tick))
        })
        .cloned()
        .collect::<Vec<_>>();
    let expected_shop_actions = usize::from(case != Case::NoCoins);
    let (trades, mut trade_failures, bought_from) =
        trade_analysis(&gather_actions, &fixture, case != Case::NoCoins);
    let (buttons, mut button_failures, reconciled, maximum_reply_edges) = button_analysis(
        &gather_actions,
        &game_frames,
        fixture.tool.id,
        expected_shop_actions,
    );
    let (wear, mut wear_failures) = if case.needs_wield() {
        wear_action(
            &gather_actions,
            &game_frames,
            fixture.tool.id,
            &fixture.tool.name,
        )
    } else {
        (None, Vec::new())
    };
    if case.needs_wield() && wear.is_none() {
        wear_failures.push(format!(
            "{} purchase did not produce a Wear action",
            fixture.tool.name
        ));
    }
    if !case.needs_wield()
        && gather_actions
            .iter()
            .any(|action| action["request"]["op"] == "wear")
    {
        wear_failures.push("the carried Harpoon must not be worn".into());
    }
    if buttons.len() != reconciled {
        button_failures.push(format!(
            "buy buttons sent {} differ from resolved dispatches {reconciled}",
            buttons.len()
        ));
    }
    let (close, mut close_failures, final_closes) = if case == Case::NoCoins {
        (
            json!({"not_applicable": "no shop interaction was expected"}),
            Vec::new(),
            None,
        )
    } else {
        close_analysis(
            &gather_actions,
            &game_frames,
            trace.lock().start_server_closes,
        )
    };
    let mut failures = Vec::new();
    failures.append(&mut button_failures);
    failures.append(&mut trade_failures);
    failures.append(&mut wear_failures);
    failures.append(&mut close_failures);
    failures.extend(payment_failures(&buttons, bought_from.as_ref()));
    failures.extend(over_target_failures(
        &gather_actions,
        &game_frames,
        fixture.tool.id,
    ));
    let (driver_packets, max_driver_packets, active_driver_trace_complete) =
        frame_packets.lock().value();
    let driver_trace_complete = if idle_driver_packet_window(case, transition) {
        frame_packets.lock().trustworthy_idle_window()
    } else {
        active_driver_trace_complete
    };
    if !driver_trace_complete {
        failures.push("Driver packet trace was incomplete".into());
    }
    if max_driver_packets > MAX_DRIVER_PACKETS_PER_TICK {
        failures.push(format!(
            "{max_driver_packets} Driver packets in one game tick; limit is {MAX_DRIVER_PACKETS_PER_TICK}"
        ));
    }
    let bank_open_observed = game_frames
        .iter()
        .any(|frame| frame["bank_open"].as_bool() == Some(true));
    let bank_open_request_observed = gather_actions
        .iter()
        .any(|action| action["request"]["op"] == "open-stand");
    let expected_no_coin_reason = if case == Case::NoCoins {
        trace
            .lock()
            .park_lifecycle
            .initial
            .as_ref()
            .and_then(|park| park.bank_seen.clone())
            .as_deref()
            .and_then(|seen| {
                expected_empty_bank_block(&selected, &fixture.tool, seen, play.map_members())
            })
    } else {
        None
    };
    let (
        lifecycle,
        park_no_walk,
        final_phase,
        final_phase_label,
        final_slot_running,
        final_failure,
        final_block_reason,
        final_bank_open,
        final_bank_origin,
        final_bank_rows,
        final_gather_action,
    ) = {
        let guard = trace.lock();
        (
            guard.park_lifecycle.clone(),
            guard.park_no_walk,
            guard.final_phase.clone(),
            guard.final_phase_label.clone(),
            guard.final_slot_running,
            guard.final_failure.clone(),
            guard.final_block_reason.clone(),
            guard.final_bank_open,
            guard.final_bank_origin.clone(),
            guard.final_bank_rows.clone(),
            guard.gather_action.clone(),
        )
    };
    if case == Case::NoCoins {
        let initial = lifecycle.initial.clone();
        // The parked window ends at the fixture's own supply command; the
        // resumed fishing lifecycle may walk to a wandering spot.
        match parked_window(&gather_actions, lifecycle.supply_command.as_deref()) {
            Ok(window) => {
                failures.extend(no_coins_park_failures(
                    &gather_actions,
                    &game_frames,
                    window,
                ));
            }
            Err(error) => failures.push(error),
        }
        if park_no_walk != Some(true) {
            failures.push(
                "the initial no-coins park observation recorded a walk or a bank trip".into(),
            );
        }
        if expected_no_coin_reason.is_none()
            || initial
                .as_ref()
                .and_then(|park| park.block_reason.as_deref())
                != expected_no_coin_reason.as_deref()
        {
            failures.push(format!(
                "initial no-coins park did not preserve its exact Session shortage message: initial={initial:?} expected={expected_no_coin_reason:?}"
            ));
        }
        match transition {
            ParkTransition::None => {
                if final_phase.as_deref() != Some("Blocked")
                    || final_phase_label.as_deref() != Some("blocked")
                    || final_slot_running != Some(true)
                    || final_failure.is_some()
                    || final_block_reason.as_deref() != expected_no_coin_reason.as_deref()
                    || final_bank_open != Some(false)
                    || final_bank_origin.as_deref() != Some("Session")
                    || final_bank_rows
                        .as_deref()
                        .is_none_or(|rows| !rows.is_empty())
                    || final_gather_action.is_some()
                {
                    failures.push(
                        "no-coins cell did not retain Running/Blocked/no-failure with a closed Session bank"
                            .into(),
                    );
                }
            }
            ParkTransition::Resume => {
                let supply_was_carried = final_gather_action.as_ref().is_some_and(|action| {
                    held_total(&action["snapshot"], i64::from(fixture.tool.id)) == 1
                });
                if !lifecycle.pause_requested
                    || !lifecycle.pause_observed
                    || lifecycle.supply_command.as_deref() != Some("give harpoon 1")
                    || !lifecycle.supply_observed
                    || !lifecycle.resume_requested
                    || !lifecycle.resume_observed
                    || !supply_was_carried
                {
                    failures.push(format!(
                        "Resume did not consume a real account-only Harpoon arrival and gather: lifecycle={lifecycle:?} supply_was_carried={supply_was_carried}"
                    ));
                }
                if final_gather_action.is_none()
                    || final_phase
                        .as_deref()
                        .is_none_or(|phase| phase == "Blocked")
                    || final_slot_running != Some(true)
                    || final_failure.is_some()
                    || final_bank_open != Some(false)
                    || final_bank_origin.as_deref() != Some("Session")
                    || final_bank_rows
                        .as_deref()
                        .is_none_or(|rows| !rows.is_empty())
                {
                    failures.push(
                        "account-only supply plus Resume did not leave the Gatherer running without a bank trip"
                            .into(),
                    );
                }
            }
            ParkTransition::Relog => {
                let after_relog = lifecycle.after_relog.as_ref();
                let expected_after_relog = after_relog.and_then(|park| {
                    parked_reason_for_bank_seen(
                        expected_no_coin_reason.as_deref()?,
                        park.bank_seen.as_deref()?,
                    )
                });
                if !lifecycle.logout_requested
                    || !lifecycle.logout_observed
                    || !lifecycle.relog_requested
                    || !lifecycle.relog_observed
                    || after_relog.is_none()
                    || expected_after_relog.is_none()
                    || after_relog.is_some_and(|park| {
                        park.phase.as_deref() != Some("Blocked")
                            || park.phase_label.as_deref() != Some("blocked")
                            || park.slot_running != Some(true)
                            || park.failure.is_some()
                            || park.block_reason.as_deref() != expected_after_relog.as_deref()
                            || park.bank_origin.as_deref() != Some("Hint")
                            || park.bank_rows.as_ref().is_none_or(|rows| !rows.is_empty())
                            || park.bank_open != Some(false)
                            || park.tool_in_pack != Some(0)
                            || park.coins_in_pack != Some(0)
                            || park.no_walk != Some(true)
                            || park.no_bank_trip != Some(true)
                    })
                    || initial
                        .as_ref()
                        .zip(after_relog)
                        .is_none_or(|(before, after)| {
                            before.run_slot != after.run_slot
                                || before.run_generation != after.run_generation
                                || before.run_session == after.run_session
                                || before.session_generation == after.session_generation
                        })
                    || final_phase.as_deref() != Some("Blocked")
                    || final_phase_label.as_deref() != Some("blocked")
                    || final_slot_running != Some(true)
                    || final_failure.is_some()
                    || final_block_reason
                        .as_deref()
                        .is_none_or(|reason| !reason.contains("from a saved hint"))
                    || final_bank_open != Some(false)
                    || final_bank_origin.as_deref() != Some("Hint")
                    || final_bank_rows
                        .as_deref()
                        .is_none_or(|rows| !rows.is_empty())
                    || final_gather_action.is_some()
                {
                    failures.push(format!(
                        "relog did not keep the same parked Gatherer without evidence, a bank trip, or a terminal failure: lifecycle={lifecycle:?}"
                    ));
                }
            }
        }
    } else {
        if buttons.len() != 1
            || trades.is_empty()
            || reconciled != 1
            || final_closes.is_none()
            || trace.lock().gather_action.is_none()
        {
            failures.push(format!(
                "positive buy path must have a Trade, one buy, one reconciliation, one close and a real gather: trade={} button={} resolved={reconciled} close={final_closes:?} gather={}",
                trades.len(),
                buttons.len(),
                trace.lock().gather_action.is_some()
            ));
        }
        if !bank_open_observed || !bank_open_request_observed {
            failures.push(
                "positive purchase did not open the bank to use the account-only coin seed".into(),
            );
        }
        let final_rows = trace.lock().final_bank_rows.clone().unwrap_or_default();
        let final_coin_balance = final_rows
            .iter()
            .copied()
            .find(|(id, _)| *id == fixture.coins.id)
            .map(|(_, count)| count);
        if final_coin_balance.is_none_or(|count| count >= case.coin_seed()) {
            failures.push(format!(
                "bank memory did not show a coin withdrawal: start={} final={final_coin_balance:?}",
                case.coin_seed()
            ));
        }
        failures.extend(purchase_order_failures(
            &trades,
            &buttons,
            close["resolutions"]
                .as_array()
                .map_or(&[][..], Vec::as_slice),
            wear.as_ref(),
            trace.lock().gather_action.as_ref(),
            case.needs_wield(),
        ));
    }
    let wanted_skill = case.skill();
    let xp_for = |frame: &Value| {
        let stats = frame["stats"].as_array()?;
        let stat = stats.iter().find(|stat| {
            stat["name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(wanted_skill))
        })?;
        stat["xp"].as_i64()
    };
    let start_xp = game_frames.first().and_then(xp_for);
    let final_xp = game_frames.last().and_then(xp_for);
    let mining_xp_increased = start_xp
        .zip(final_xp)
        .is_some_and(|(start, end)| end > start);
    if case.is_mining() && !mining_xp_increased {
        failures.push(format!(
            "real Copper mining did not increase Mining XP: start={start_xp:?} final={final_xp:?}"
        ));
    }
    let mut content_rows = Vec::new();
    for frame in &game_frames {
        let xp = frame["stats"].as_array().into_iter().flatten().filter(|stat| {
            let wanted = wanted_skill;
            stat["name"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(wanted))
        }).map(|stat| json!({"tick": frame["snapshot_tick"], "name": stat["name"], "base": stat["base"], "xp": stat["xp"]})).collect::<Vec<_>>();
        if !xp.is_empty() {
            content_rows.extend(xp);
        }
    }
    let capture_guard = capture.lock().unwrap_or_else(|error| error.into_inner());
    let action_capture = json!({
        "frames": capture_guard.frames,
        "statuses": capture_guard.statuses,
        "actions": capture_guard.actions,
        "observations": capture_guard.observations,
        "start_baseline": capture_guard.start_baseline,
        "invalid_reason": capture_guard.invalid_reason,
    });
    if let Some(reason) = action_capture["invalid_reason"].as_str() {
        failures.push(format!("action capture invalid: {reason}"));
    }
    let mut receipt = json!({
        "scenario": scenario_name,
        "case": case.name(),
        "account": account,
        "engine": {"name": case.engine_name(), "host": "127.0.0.1", "game_port": game_port, "http_port": http_port, "tick_ms": 600},
        "selected_revision": "R289",
        "reference_nav_pack": std::env::var("GATHERER_NAV_PACK").ok(),
        "reference_catalog_root": std::env::var("GATHERER_CATALOG_ROOT").ok(),
        "settings": settings(case),
        "buyTools": {"provided": false, "default_under_test": true},
        "fixture": {
            "start_tile": start,
            "radius": 12,
            "real_resource": case.gather_object(),
            "tool": fixture.tool,
            "shop_keeper": fixture.keeper,
            "eligible_vendors": fixture.placements,
            "bank_coins_seeded": case.coin_seed(),
            "shop_item": {
                "keeper_config": case.keeper(),
                "baseline": fixture.primary.baseline,
                "item_cost": fixture.primary.cost,
                "sell_multiplier": fixture.primary.sell,
                "delta": fixture.primary.delta,
                "quote_at_baseline": fixture.primary.quote,
                "rune_quote_at_baseline": rune_quote,
                "two_chunk_reserve": fixture.primary.reserve,
            },
        },
        "bank_prime": trace.lock().prime,
        "start": {
            "tile": trace.lock().start_tile,
            "bank_origin": trace.lock().start_bank_origin,
            "bank_rows": trace.lock().start_bank_rows,
            "inventory": trace.lock().start_inventory,
            "equipment": trace.lock().start_equipment,
            "player_info_generation": trace.lock().start_player_info,
            "server_closes": trace.lock().start_server_closes,
        },
        "final_native_status": final_status.as_ref().map(|status| status_value(status.as_ref())),
        "park": {
            "lifecycle": trace.lock().park_lifecycle,
            "phase": trace.lock().final_phase,
            "label": trace.lock().final_phase_label,
            "slot_state": trace.lock().final_slot_state,
            "slot_running": trace.lock().final_slot_running,
            "failure": trace.lock().final_failure,
            "block_reason": trace.lock().final_block_reason,
            "expected_no_coin_message": expected_no_coin_reason,
            "bank_open": trace.lock().final_bank_open,
            "bank_origin": trace.lock().final_bank_origin,
            "bank_rows": trace.lock().final_bank_rows,
            "no_walk": trace.lock().park_no_walk,
        },
        "buy_dispatches": buttons,
        "buy_reconciliations": reconciled,
        "maximum_reply_edges": maximum_reply_edges,
        "reply_tick_cap": script::acquire::buy::BUY_REPLY_TICKS,
        "trades": trades,
        "wear": wear,
        "close_reconciliation": close,
        "final_shop_server_closes": final_closes,
        "gather_action": trace.lock().gather_action,
        "gather_content_window_end_tick": trace.lock().content_window_end_tick,
        "naturally_observed_skill_xp": content_rows,
        "mining_xp": {"start": start_xp, "final": final_xp, "increased": mining_xp_increased},
        "player_info_clock": trace.lock().clock,
        "driver_packets_by_game_tick": driver_packets,
        "maximum_driver_packets_per_game_tick": max_driver_packets,
        "driver_packet_trace_complete": driver_trace_complete,
        "raw_frame_observations": trace.lock().frames,
        "action_capture": action_capture,
        "failure": cell_failure,
        "oracle_failures": failures,
    });
    let passed = cell_failure.is_none() && failures.is_empty();
    receipt["passed"] = json!(passed);
    std::fs::write(
        evidence.join("actions.json"),
        serde_json::to_vec_pretty(&gather_actions).expect("serialize actions"),
    )
    .expect("write raw Gatherer action capture");
    std::fs::write(
        evidence.join("frames.json"),
        serde_json::to_vec_pretty(&game_frames).expect("serialize frames"),
    )
    .expect("write observed game frames");
    std::fs::write(
        evidence.join("receipt.json"),
        serde_json::to_vec_pretty(&receipt).expect("serialize receipt"),
    )
    .expect("write structured live receipt");
    drop(capture_guard);
    drop(play);
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(
        passed,
        "{} failed; cell_failure={cell_failure:?}; oracle_failures={failures:?}; evidence={}",
        scenario_name,
        evidence.display()
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunStage {
    Prepare,
    Prime,
    Travel,
    Gather,
    ParkResumePause { since: Instant },
    ParkResumeSupply { since: Instant },
    ParkResumeObserve { since: Instant },
    ParkRelogTraceFinish { since: Instant },
    ParkRelogLogout { since: Instant },
    ParkRelogLogin { since: Instant },
    ParkRelogObserve { since: Instant },
    Done,
    Finish,
}

#[test]
#[ignore = "requires LIVE=1, BOT_CPU=1, Engine L on ports 47594/3080, gsh account prefix, R289 pack/catalog and copied cache"]
fn gatherer_tool_buy_harpoon() {
    run_cell(Case::Harpoon);
}

#[test]
#[ignore = "requires LIVE=1, BOT_CPU=1, Engine L on ports 47594/3080, gsh account prefix, R289 pack/catalog and copied cache"]
fn gatherer_tool_buy_no_coins() {
    run_cell(Case::NoCoins);
}

#[test]
#[ignore = "requires LIVE=1, BOT_CPU=1, Engine L on ports 47594/3080, gsh account prefix, R289 pack/catalog and copied cache"]
fn gatherer_tool_buy_axe_wear() {
    run_cell(Case::AxeWear);
}

#[test]
#[ignore = "requires LIVE=1, BOT_CPU=1, Engine A on ports 44594/1080, gsh account prefix, R289 pack/catalog and copied cache"]
fn gatherer_tool_buy_pickaxe_knife() {
    run_cell(Case::PickaxeKnife);
}

#[test]
#[ignore = "requires LIVE=1, BOT_CPU=1, Engine L on ports 47594/3080, gsh account prefix, R289 pack/catalog and copied cache"]
fn live_gatherer_park_then_resume() {
    run_cell_with_transition(Case::NoCoins, ParkTransition::Resume);
}

#[test]
#[ignore = "requires LIVE=1, BOT_CPU=1, Engine L on ports 47594/3080, gsh account prefix, R289 pack/catalog and copied cache"]
fn live_gatherer_park_relog() {
    run_cell_with_transition(Case::NoCoins, ParkTransition::Relog);
}
