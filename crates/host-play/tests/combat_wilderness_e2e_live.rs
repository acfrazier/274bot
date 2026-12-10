//! Live end-to-end Combat & Wilderness qualification suite on stock R289 Engine A.
//!
//! Exercises the native Rust combat API (`CombatSessionRequest` -> `CombatRequest` ->
//! `Combat`, `CombatSummary`, `Reach`, `Walk`, and `WildernessLevels`) end to end
//! across four real-content scenarios with zero mocks and zero RNG drop gating:
//! 1. `combat_e2e_melee_kill_eat_loot`
//! 2. `combat_e2e_protection_prayer_and_potion`
//! 3. `combat_e2e_low_hp_supply_exhaustion_retreat`
//! 4. `combat_e2e_wilderness_incursion_and_escape`
//!
//! Every scenario writes `combat-e2e-receipt.json` under its evidence folder after
//! proving zero deaths and an authenticated clean logout.

#![cfg(all(feature = "live-harness", feature = "test-support"))]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use api::game_data::SelectedGameData;
use api::interact;
use api::selected::ClientRevision;
use api::snapshot::{ActorKind, GameSnapshot, ItemView, WorldTile};
use client::client::Client;
use host::Pump;
use host_play::{ProfileOptions, SharedClientTemplate, SlotArm};
use script::api_combat::{CombatSessionRequest, CombatSummary, ReportEnd};
use script::combat::{
    Combat, CombatRequest, CombatTables, CompiledKit, EscapeReserve, Fallback, IntruderPolicy,
    IntruderRule, StyleKits,
};
use script::native::walk::Walk;
use script::native::{
    ActionError, ActionHandle, NativeTick, PvpGlobals, Script, ScriptFailure, ScriptFlow,
    WalkAllow, WalkBit, WalkEnd, WalkOptions, WalkReceipt, WalkRequest,
};
use script::quester::families::reach::{Reach, ReachArgs, ReachKind};
use serde_json::{json, Value};
use vault::{Profile, ProfileSettings};

const PREP_DEADLINE: Duration = Duration::from_secs(180);
const RUN_DEADLINE: Duration = Duration::from_secs(480);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const SETTLE_AFTER_DONE: Duration = Duration::from_millis(500);
const CLEAN_LOGOUT_DEADLINE: Duration = Duration::from_secs(45);

// CONTENT: content/pack/obj.pack:380,527,1080,1114,1164,1202,1334,140-144,2435;
// content/scripts/skill_combat/configs/npc_combat.param:29-31 ([death_drop] default=bones).
const LOBSTER_ID: i32 = 379;
const BONES_ID: i32 = 526;
const RUNE_PLATELEGS_ID: i32 = 1079;
const RUNE_CHAINBODY_ID: i32 = 1113;
const RUNE_FULL_HELM_ID: i32 = 1163;
const RUNE_KITESHIELD_ID: i32 = 1201;
const RUNE_SCIMITAR_ID: i32 = 1333;
const PRAYER_POT_DOSES: &[(i32, i32)] = &[(2434, 4), (139, 3), (141, 2), (143, 1)];
const MELEE_KIT_WORN: &[(u8, i32)] = &[
    (0, RUNE_FULL_HELM_ID),
    (3, RUNE_SCIMITAR_ID),
    (4, RUNE_CHAINBODY_ID),
    (5, RUNE_KITESHIELD_ID),
    (7, RUNE_PLATELEGS_ID),
];

// CONTENT: crates/api/data/game-data/289.json prayers[14] (prayer_protect_from_melee -> varp 97).
const PRAYER_VARP_FIRST: i32 = 83;
const PRAYER_VARP_LAST: i32 = 97;
const PROTECT_MELEE_VARP: i32 = 97;

// CONTENT: content/scripts/areas/area_wilderness/configs/wilderness_levels.constant:1;
// content/scripts/areas/area_wilderness/configs/wilderness_zones.dbrow:1-4;
// content/scripts/areas/area_wilderness/scripts/wilderness_levels.rs2:4-16.
const WILDERNESS_START_Z: i32 = 3520;
const WILDERNESS_PROOF_MIN_Z: i32 = 3525;

// CONTENT: content/scripts/player/scripts/death.rs2:10; npc_death.rs2:15-20 (drop delay <= 6 ticks).
const DEATH_CHAT: &str = "Oh dear, you are dead!";
const LOOT_WAIT_TICKS: u64 = 8;
const MAX_NONKILL_RETRIES: u8 = 6;
const ESCAPE_WALK_TICKS: u16 = 16;

// CONTENT: content/scripts/login_logout/logout.rs2:26-30 locks logout for 16 game ticks after combat.
const LOGOUT_RETRY_TICKS: u32 = scenario::teardown::COMBAT_LOGOUT_TICKS + 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScenarioKind {
    MeleeKillEatLoot,
    ProtectionPrayerPotion,
    LowHpSupplyRetreat,
    WildernessIncursionEscape,
}

#[derive(Clone)]
struct ScenarioSpec {
    name: &'static str,
    npc_target: &'static str,
    start_tile: WorldTile,
    incursion_tile: Option<WorldTile>,
    retreat_tile: Option<WorldTile>,
    escape_tile: Option<WorldTile>,
    escape_reserve: Option<EscapeReserve>,
    required_kills: u32,
    loot_target: u32,
    stats: &'static [(&'static str, i32)],
    drains: &'static [(&'static str, i32)],
    inv_seed: &'static [(&'static str, i32)],
    request_json: Value,
}

fn melee_kit_seeds() -> &'static [(&'static str, i32)] {
    &[
        ("rune_scimitar", 1),
        ("rune_full_helm", 1),
        ("rune_chainbody", 1),
        ("rune_platelegs", 1),
        ("rune_kiteshield", 1),
    ]
}

fn scenario_spec(kind: ScenarioKind) -> ScenarioSpec {
    match kind {
        ScenarioKind::MeleeKillEatLoot => melee_kill_spec(),
        ScenarioKind::ProtectionPrayerPotion => prayer_potion_spec(),
        ScenarioKind::LowHpSupplyRetreat => retreat_spec(),
        ScenarioKind::WildernessIncursionEscape => wilderness_spec(),
    }
}

fn melee_kill_spec() -> ScenarioSpec {
    // CONTENT: content/maps/m50_54.jm2:11743-11751 (6 guard1 spawns in Varrock Palace courtyard);
    // content/scripts/_unpack/225/all.npc:288-330; content/scripts/drop tables/scripts/guard.rs2:1-13.
    ScenarioSpec {
        name: "combat_e2e_melee_kill_eat_loot",
        npc_target: "guard1",
        start_tile: WorldTile {
            x: 3212,
            z: 3463,
            level: 0,
        },
        incursion_tile: None,
        retreat_tile: None,
        escape_tile: None,
        escape_reserve: None,
        required_kills: 2,
        loot_target: 2,
        stats: &[
            ("attack", 60),
            ("strength", 60),
            ("defence", 60),
            ("hitpoints", 40),
        ],
        drains: &[("hitpoints", 35)],
        inv_seed: &[("lobster", 6)],
        request_json: json!({
            "target": { "npc": "guard1" },
            "area": { "min_x": 3203, "min_z": 3457, "max_x": 3222, "max_z": 3470, "level": 0 },
            "radius": 14,
            "lostRadius": 20,
            "style": "melee",
            "meleeMode": "aggressive",
            "prayer": false,
            "food": true,
            "potions": false,
            "budgetTicks": 400
        }),
    }
}

fn prayer_potion_spec() -> ScenarioSpec {
    // CONTENT: content/maps/m45_51.jm2:6200-6206 (Crafting Guild peninsula Hobgoblins);
    // content/scripts/_unpack/225/all.npc:3135-3188; potions.obj:879-896 (4doseprayerrestore).
    ScenarioSpec {
        name: "combat_e2e_protection_prayer_and_potion",
        npc_target: "hobgoblin_unarmed",
        start_tile: WorldTile {
            x: 2907,
            z: 3289,
            level: 0,
        },
        incursion_tile: None,
        retreat_tile: None,
        escape_tile: None,
        escape_reserve: None,
        required_kills: 2,
        loot_target: 0,
        stats: &[
            ("attack", 48),
            ("strength", 45),
            ("defence", 45),
            ("hitpoints", 50),
            ("prayer", 43),
        ],
        drains: &[("prayer", 31)],
        inv_seed: &[("4doseprayerrestore", 2), ("lobster", 4)],
        request_json: json!({
            "target": { "npc": ["hobgoblin_unarmed", "hobgoblin_armed"] },
            "area": { "min_x": 2898, "min_z": 3275, "max_x": 2918, "max_z": 3300, "level": 0 },
            "radius": 14,
            "lostRadius": 20,
            "style": "melee",
            "meleeMode": "accurate",
            "prayer": true,
            "food": true,
            "potions": true,
            "budgetTicks": 500
        }),
    }
}

fn retreat_spec() -> ScenarioSpec {
    // CONTENT: content/maps/m45_51.jm2:6205 (hobgoblin_armed id 123 at (2909,3294,0));
    // content/scripts/_unpack/225/all.npc:3159-3188 (vislevel=42, hp=49, str=31, bonus=10 -> max 5,
    // attackrate=6, maxrange=5, huntrange=1, huntmode=cowardly). Retreat (2912,3279,0) is 15 tiles south.
    ScenarioSpec {
        name: "combat_e2e_low_hp_supply_exhaustion_retreat",
        npc_target: "hobgoblin_armed",
        start_tile: WorldTile {
            x: 2907,
            z: 3293,
            level: 0,
        },
        incursion_tile: None,
        retreat_tile: Some(WorldTile {
            x: 2912,
            z: 3279,
            level: 0,
        }),
        escape_tile: None,
        escape_reserve: Some(EscapeReserve {
            hit: 5,
            interval: 6,
        }),
        required_kills: 0,
        loot_target: 0,
        stats: &[
            ("attack", 40),
            ("strength", 35),
            ("defence", 75),
            ("hitpoints", 60),
        ],
        drains: &[("hitpoints", 50)],
        inv_seed: &[("lobster", 1)],
        request_json: json!({
            "target": { "npc": "hobgoblin_armed" },
            "area": { "min_x": 2901, "min_z": 3288, "max_x": 2915, "max_z": 3299, "level": 0 },
            "radius": 12,
            "lostRadius": 18,
            "style": "melee",
            "meleeMode": "defensive",
            "prayer": false,
            "food": true,
            "potions": false,
            "budgetTicks": 400
        }),
    }
}

fn wilderness_spec() -> ScenarioSpec {
    // CONTENT: content/maps/m48_55.jm2:5799-5802 (skeleton_unarmed id 90 at (3107,3528), (3112,3538),
    // (3116,3524), (3117,3532)); content/scripts/drop tables/scripts/skeleton.rs2:1-11 (guaranteed bones).
    ScenarioSpec {
        name: "combat_e2e_wilderness_incursion_and_escape",
        npc_target: "skeleton_unarmed",
        start_tile: WorldTile {
            x: 3087,
            z: 3500,
            level: 0,
        },
        incursion_tile: Some(WorldTile {
            x: 3107,
            z: 3528,
            level: 0,
        }),
        retreat_tile: None,
        escape_tile: Some(WorldTile {
            x: 3087,
            z: 3505,
            level: 0,
        }),
        escape_reserve: None,
        required_kills: 1,
        loot_target: 1,
        stats: &[
            ("attack", 60),
            ("strength", 60),
            ("defence", 60),
            ("hitpoints", 50),
        ],
        drains: &[],
        inv_seed: &[("lobster", 6)],
        request_json: json!({
            "target": { "npc": "skeleton_unarmed" },
            "area": { "min_x": 3100, "min_z": 3522, "max_x": 3122, "max_z": 3544, "level": 0 },
            "radius": 16,
            "lostRadius": 22,
            "style": "melee",
            "meleeMode": "aggressive",
            "prayer": false,
            "food": true,
            "potions": false,
            "budgetTicks": 400
        }),
    }
}

#[derive(Default, Clone)]
struct DriverReport {
    done: bool,
    error: Option<String>,
    kills: u32,
    report_food: u32,
    report_prayer_doses: u32,
    retreated: bool,
    max_wilderness_level: i32,
    end_wilderness_level: i32,
    summaries: Vec<Value>,
}

enum DriverPhase {
    IncursionWalk(Option<ActionHandle<Walk>>),
    Fight(Option<ActionHandle<Combat>>),
    Loot {
        deadline: u64,
        take: Option<ActionHandle<Reach>>,
    },
    EscapeWalk(Option<ActionHandle<Walk>>),
    Done,
}

struct CombatE2eDriver {
    spec: ScenarioSpec,
    request: Arc<CombatRequest>,
    tables: Arc<CombatTables>,
    phase: DriverPhase,
    nonkill_retries: u8,
    shared: Arc<Mutex<DriverReport>>,
}

impl CombatE2eDriver {
    fn build(
        spec: ScenarioSpec,
        data: Arc<SelectedGameData>,
        shared: Arc<Mutex<DriverReport>>,
    ) -> Result<Self, String> {
        let tables = CombatTables::build(data).map_err(|err| format!("combat tables: {err:?}"))?;
        let parsed = CombatSessionRequest::from_value(&spec.request_json)
            .map_err(|err| format!("parse request: {err}"))?;
        parsed
            .check()
            .map_err(|err| format!("check request: {err}"))?;
        let mut native = parsed
            .resolve(&tables)
            .map_err(|err| format!("resolve request: {err:?}"))?;
        let kit = Arc::new(CompiledKit {
            worn: Arc::from(MELEE_KIT_WORN),
            carry: Arc::from([]),
            special: None,
        });
        native.kits = StyleKits::default().with(native.style, kit);
        native.intruder = IntruderPolicy {
            npc: IntruderRule::FightBack,
            ..IntruderPolicy::default()
        };
        if let Some(tile) = spec.retreat_tile {
            native.fallback = Fallback::Retreat { tile };
        }
        native.escape_reserve = spec.escape_reserve;
        let phase = if spec.incursion_tile.is_some() {
            DriverPhase::IncursionWalk(None)
        } else {
            DriverPhase::Fight(None)
        };
        Ok(Self {
            spec,
            request: Arc::new(native),
            tables,
            phase,
            nonkill_retries: 0,
            shared,
        })
    }

    fn record_wilderness(&self, tick: &NativeTick<'_>) {
        let Some(here) = tick.cx.snapshot().here().map(|obs| obs.value) else {
            return;
        };
        let level = tick.cx.wilderness().map_or(0, |w| w.level(here));
        let mut report = self.shared.lock().expect("driver report mutex");
        report.max_wilderness_level = report.max_wilderness_level.max(level);
        report.end_wilderness_level = level;
    }

    fn fail(&mut self, msg: String) -> ScriptFlow {
        let mut report = self.shared.lock().expect("driver report mutex");
        report.error = Some(msg);
        self.phase = DriverPhase::Done;
        ScriptFlow::Complete
    }

    fn finish_ok(&mut self) -> ScriptFlow {
        let mut report = self.shared.lock().expect("driver report mutex");
        report.done = true;
        self.phase = DriverPhase::Done;
        ScriptFlow::Complete
    }

    fn wilderness_walk_request(target: WorldTile, tick: &NativeTick<'_>) -> WalkRequest {
        WalkRequest {
            target,
            candidate_goals: None,
            loc_id: None,
            radius: 1,
            arrival: nav_planner::contract::ArrivalKind::Area,
            options: WalkOptions {
                allow_wilderness: WalkBit::Allow,
                allow_danger_zones: WalkBit::Allow,
                ..WalkOptions::default()
            },
            required_after: tick.cx.evidence(),
            evidence: None,
            cross: Box::default(),
            avoid: Box::default(),
            protect: false,
            food_guard: true,
            cure_guard: false,
            allow: WalkAllow {
                prayer: false,
                food: true,
            },
            dialogue_prefer: None,
        }
    }

    fn poll_walk_step(
        slot: &mut Option<ActionHandle<Walk>>,
        target: WorldTile,
        tick: &mut NativeTick<'_>,
    ) -> Result<Option<WalkReceipt>, ActionError> {
        if slot.is_none() {
            let req = Self::wilderness_walk_request(target, tick);
            *slot = Some(tick.actions.begin::<Walk>(req, &mut tick.cx)?);
        }
        let handle = slot.as_ref().expect("walk handle");
        match tick.actions.poll(handle, &mut tick.cx) {
            Poll::Pending => Ok(None),
            Poll::Ready(res) => {
                *slot = None;
                res.map(Some)
            }
        }
    }

    fn step_incursion(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ActionError> {
        let target = self.spec.incursion_tile.expect("incursion tile");
        let DriverPhase::IncursionWalk(slot) = &mut self.phase else {
            return Ok(ScriptFlow::Continue);
        };
        if let Some(receipt) = Self::poll_walk_step(slot, target, tick)? {
            if receipt.end != WalkEnd::Arrived {
                return Ok(self.fail(format!("wilderness incursion walk failed: {receipt:?}")));
            }
            self.phase = DriverPhase::Fight(None);
        }
        Ok(ScriptFlow::Continue)
    }

    fn step_escape(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ActionError> {
        let target = self.spec.escape_tile.expect("escape tile");
        let DriverPhase::EscapeWalk(slot) = &mut self.phase else {
            return Ok(ScriptFlow::Continue);
        };
        if let Some(receipt) = Self::poll_walk_step(slot, target, tick)? {
            if receipt.end != WalkEnd::Arrived {
                return Ok(self.fail(format!("wilderness escape walk failed: {receipt:?}")));
            }
            self.shared.lock().expect("driver report mutex").retreated = true;
            return Ok(self.finish_ok());
        }
        Ok(ScriptFlow::Continue)
    }

    fn step_fight(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ActionError> {
        let DriverPhase::Fight(slot) = &mut self.phase else {
            return Ok(ScriptFlow::Continue);
        };
        if slot.is_none() {
            let globals = tick.pvp_globals.unwrap_or_else(PvpGlobals::fail_closed);
            let handle = tick.actions.begin::<Combat>(
                (Arc::clone(&self.request), Arc::clone(&self.tables), globals),
                &mut tick.cx,
            )?;
            if self.spec.escape_reserve.is_some() {
                handle.set_escape_walk(ESCAPE_WALK_TICKS);
            }
            *slot = Some(handle);
        }
        let handle = slot.as_ref().expect("combat handle");
        if self.spec.escape_reserve.is_some() {
            handle.set_escape_walk(ESCAPE_WALK_TICKS);
        }
        let Poll::Ready(res) = tick.actions.poll(handle, &mut tick.cx) else {
            return Ok(ScriptFlow::Continue);
        };
        *slot = None;
        let summary = CombatSummary::from(&res?);
        Ok(self.on_fight_settled(summary, tick.cx.evidence().tick))
    }

    fn on_fight_settled(&mut self, summary: CombatSummary, now_tick: u64) -> ScriptFlow {
        let kills_now = {
            let mut rep = self.shared.lock().expect("driver report mutex");
            rep.report_food = rep.report_food.saturating_add(u32::from(summary.food));
            rep.report_prayer_doses = rep
                .report_prayer_doses
                .saturating_add(u32::from(summary.prayer_doses));
            if summary.end == ReportEnd::Killed {
                rep.kills = rep.kills.saturating_add(1);
            }
            rep.summaries.push(summary_json(&summary));
            rep.kills
        };
        match summary.end {
            ReportEnd::Died => self.fail("combat reported player death".into()),
            ReportEnd::Aborted if summary.reason.as_deref() == Some("retreated") => {
                self.shared.lock().expect("driver report mutex").retreated = true;
                self.finish_ok()
            }
            ReportEnd::Aborted => {
                self.fail(format!("unexpected combat abort: {:?}", summary.reason))
            }
            ReportEnd::Killed if self.spec.loot_target > 0 => {
                self.phase = DriverPhase::Loot {
                    deadline: now_tick.saturating_add(LOOT_WAIT_TICKS),
                    take: None,
                };
                ScriptFlow::Continue
            }
            ReportEnd::Killed => self.after_kill_goal(kills_now),
            ReportEnd::TargetGone | ReportEnd::NoTarget | ReportEnd::Budget => {
                self.nonkill_retries = self.nonkill_retries.saturating_add(1);
                if self.nonkill_retries > MAX_NONKILL_RETRIES {
                    self.fail(format!("exceeded non-kill retry budget: {summary:?}"))
                } else {
                    ScriptFlow::Continue
                }
            }
        }
    }

    fn after_kill_goal(&mut self, kills_now: u32) -> ScriptFlow {
        if kills_now < self.spec.required_kills {
            self.phase = DriverPhase::Fight(None);
            ScriptFlow::Continue
        } else if self.spec.escape_tile.is_some() {
            self.phase = DriverPhase::EscapeWalk(None);
            ScriptFlow::Continue
        } else {
            self.finish_ok()
        }
    }

    fn step_loot(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ActionError> {
        let kills = self.shared.lock().expect("driver report mutex").kills;
        let wanted = kills.min(self.spec.loot_target);
        let held = held_bones(&tick.cx);
        if held >= i64::from(wanted) {
            return Ok(self.after_kill_goal(kills));
        }
        let now_tick = tick.cx.evidence().tick;
        let DriverPhase::Loot { deadline, take } = &mut self.phase else {
            return Ok(ScriptFlow::Continue);
        };
        if let Some(handle) = take.as_ref() {
            if let Poll::Ready(res) = tick.actions.poll(handle, &mut tick.cx) {
                *take = None;
                let _ = res?;
            }
            return Ok(ScriptFlow::Continue);
        }
        if let Some(tile) = nearest_bones_tile(&tick.cx) {
            let args = ReachArgs {
                kind: ReachKind::Ground {
                    id: BONES_ID,
                    obj: Arc::from("bones"),
                },
                op: Arc::from("Take"),
                anchor: None,
                radius: 14,
                wait_if_missing: false,
                target_tile: Some(tile),
                reachable_only: false,
                approach: Default::default(),
            };
            *take = Some(tick.actions.begin::<Reach>(args, &mut tick.cx)?);
            return Ok(ScriptFlow::Continue);
        }
        if now_tick > *deadline {
            return Ok(self.fail(format!("guaranteed bones drop missing after kill {kills}")));
        }
        Ok(ScriptFlow::Continue)
    }
}

impl Script for CombatE2eDriver {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        self.record_wilderness(tick);
        let res = match &self.phase {
            DriverPhase::IncursionWalk(_) => self.step_incursion(tick),
            DriverPhase::Fight(_) => self.step_fight(tick),
            DriverPhase::Loot { .. } => self.step_loot(tick),
            DriverPhase::EscapeWalk(_) => self.step_escape(tick),
            DriverPhase::Done => return Ok(ScriptFlow::Complete),
        };
        match res {
            Ok(flow) => Ok(flow),
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                Ok(ScriptFlow::Continue)
            }
            Err(ActionError::Stale) if matches!(self.phase, DriverPhase::Loot { .. }) => {
                if let DriverPhase::Loot { take, .. } = &mut self.phase {
                    *take = None;
                }
                Ok(ScriptFlow::Continue)
            }
            Err(err) => Ok(self.fail(format!("driver action error: {err:?}"))),
        }
    }
}

fn summary_json(summary: &CombatSummary) -> Value {
    json!({
        "end": summary.end.as_str(),
        "reason": summary.reason.as_deref(),
        "npc_type": summary.npc_type,
        "ticks": summary.ticks,
        "swings": summary.swings,
        "damage_taken": summary.damage_taken,
        "food": summary.food,
        "prayer_doses": summary.prayer_doses,
        "protect_switches": summary.protect_switches,
    })
}

fn held_bones(cx: &script::native::ActionContext<'_>) -> i64 {
    cx.snapshot().inventory().map_or(0, |inv| {
        inv.value
            .iter()
            .filter(|row| row.def.id == BONES_ID)
            .map(|row| i64::from(row.count))
            .sum()
    })
}

fn nearest_bones_tile(cx: &script::native::ActionContext<'_>) -> Option<WorldTile> {
    let items = cx.snapshot().ground_items()?;
    items
        .value
        .iter()
        .filter(|g| g.def.id == BONES_ID && g.count > 0 && g.distance <= 14)
        .min_by_key(|g| g.distance)
        .map(|g| g.tile)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrepPhase {
    WaitIngame,
    TutSkip,
    WaitTut,
    WaitRelog,
    ReseedTut,
    WaitReseed,
    Seed,
    WaitSeed,
    Ready,
    Running,
    Finished,
}

#[derive(Default, Clone)]
struct FrameObs {
    start_tile: (i32, i32, i32),
    end_tile: (i32, i32, i32),
    wilderness_max_z: i32,
    elapsed_ticks: u64,
    last_tick: Option<u32>,
    last_chat_seq: i32,
    deaths: u32,
    initial_lobsters: i32,
    curr_lobsters: i32,
    initial_prayer_doses: i32,
    curr_prayer_doses: i32,
    bones_held: i32,
    equipped_ids: Vec<i32>,
    protect_melee_seen_on: bool,
    max_prayer_points: i32,
    prayers_off_at_end: bool,
    in_combat_at_end: bool,
}

struct FrameRunner {
    spec: ScenarioSpec,
    phase: PrepPhase,
    login_arm: Arc<SlotArm>,
    hop_sent: bool,
    reseed: Option<scenario::tutorial::PostRelogTutorial>,
    seed_cmds: Vec<String>,
    seed_idx: usize,
    last_seed_tick: Option<u32>,
    snapshot: GameSnapshot,
    pump: Pump,
    obs: FrameObs,
    latest_tick: u32,
    error: Option<String>,
}

impl FrameRunner {
    fn new(spec: ScenarioSpec, login_arm: Arc<SlotArm>) -> Self {
        let seed_cmds = build_seed_commands(&spec);
        Self {
            spec,
            phase: PrepPhase::WaitIngame,
            login_arm,
            hop_sent: false,
            reseed: None,
            seed_cmds,
            seed_idx: 0,
            last_seed_tick: None,
            snapshot: GameSnapshot::new(),
            pump: Pump::new(),
            obs: FrameObs::default(),
            latest_tick: 0,
            error: None,
        }
    }

    fn on_frame(&mut self, client: &mut Client, hold: bool) {
        let drain = self.pump.drain_client(client);
        host::publish_snapshot(&mut self.snapshot, client, drain);
        if client.ingame {
            self.latest_tick = self.snapshot.tick();
        }
        if self.error.is_some() || self.phase == PrepPhase::Finished {
            return;
        }
        if self.phase == PrepPhase::Running {
            self.observe_running(client);
            return;
        }
        if !hold {
            if let Err(err) = self.advance_prep(client) {
                self.error = Some(err);
            }
        }
    }

    fn advance_prep(&mut self, client: &mut Client) -> Result<(), String> {
        let phase = self.phase;
        match phase {
            PrepPhase::WaitIngame if self.snapshot.ingame() && self.snapshot.scene_state() == 2 => {
                self.phase = PrepPhase::TutSkip;
            }
            PrepPhase::TutSkip => {
                send_cheat(client, scenario::tutorial::TUTORIAL_SETVAR)?;
                send_cheat(client, scenario::tutorial::TUTORIAL_GETVAR)?;
                self.phase = PrepPhase::WaitTut;
            }
            PrepPhase::WaitTut if scenario::tutorial::tutorial_confirmed(&self.snapshot, 0) => {
                let ifaces = Arc::clone(&client.ifaces);
                if !interact::logout(client, &ifaces) {
                    return Err("logout interface unavailable in prep".into());
                }
                self.login_arm.arm_explicit_login();
                self.phase = PrepPhase::WaitRelog;
            }
            PrepPhase::WaitRelog => self.advance_relog(client),
            PrepPhase::ReseedTut => {
                let baseline = scenario::tutorial::chat_baseline(&self.snapshot);
                send_cheat(client, scenario::tutorial::TUTORIAL_SETVAR)?;
                send_cheat(client, scenario::tutorial::TUTORIAL_GETVAR)?;
                self.reseed = Some(scenario::tutorial::PostRelogTutorial::new(baseline));
                self.phase = PrepPhase::WaitReseed;
            }
            PrepPhase::WaitReseed => {
                if self
                    .reseed
                    .as_ref()
                    .ok_or("missing reseed")?
                    .check(&self.snapshot)?
                {
                    self.phase = PrepPhase::Seed;
                }
            }
            PrepPhase::Seed => self.step_seed(client)?,
            PrepPhase::WaitSeed if self.capture_baseline() => self.phase = PrepPhase::Ready,
            _ => {}
        }
        Ok(())
    }

    fn advance_relog(&mut self, client: &mut Client) {
        if self.snapshot.ingame() && self.snapshot.scene_state() == 2 {
            if !self.hop_sent {
                interact::mainland_hop(client);
                self.hop_sent = true;
            }
            if self
                .snapshot
                .side_tabs()
                .iter()
                .any(|t| t.index == 3 && t.available)
            {
                self.phase = PrepPhase::ReseedTut;
            }
        }
    }

    fn step_seed(&mut self, client: &mut Client) -> Result<(), String> {
        let tick = self.snapshot.tick();
        if self.last_seed_tick == Some(tick) {
            return Ok(());
        }
        self.last_seed_tick = Some(tick);
        let batch_end = (self.seed_idx + 2).min(self.seed_cmds.len());
        while self.seed_idx < batch_end {
            send_cheat(client, &self.seed_cmds[self.seed_idx])?;
            self.seed_idx += 1;
        }
        if self.seed_idx >= self.seed_cmds.len() {
            self.phase = PrepPhase::WaitSeed;
        }
        Ok(())
    }

    fn capture_baseline(&mut self) -> bool {
        let ready = self.snapshot.ingame()
            && self.snapshot.scene_state() == 2
            && self.snapshot.inventory_size() > 0
            && self.snapshot.inventory_packet_generation().is_some();
        if !ready || !near_tile(self.snapshot.tile(), self.spec.start_tile, 3) {
            return false;
        }
        let expected_items: i32 = melee_kit_seeds()
            .iter()
            .chain(self.spec.inv_seed.iter())
            .map(|(_, c)| *c)
            .sum();
        let actual_items: i32 = self.snapshot.inventory().iter().map(|i| i.count).sum();
        if actual_items != expected_items || !self.drains_ready() {
            return false;
        }
        let tile = self.snapshot.tile().unwrap_or((0, 0, 0));
        self.obs.start_tile = tile;
        self.obs.end_tile = tile;
        self.obs.wilderness_max_z = tile.1;
        self.obs.last_tick = Some(self.snapshot.tick());
        self.obs.initial_lobsters = item_total(self.snapshot.inventory(), LOBSTER_ID);
        self.obs.curr_lobsters = self.obs.initial_lobsters;
        self.obs.initial_prayer_doses = prayer_dose_total(self.snapshot.inventory());
        self.obs.curr_prayer_doses = self.obs.initial_prayer_doses;
        self.obs.prayers_off_at_end = all_prayers_off(&self.snapshot);
        self.obs.last_chat_seq = max_chat_seq(&self.snapshot);
        true
    }

    fn drains_ready(&self) -> bool {
        for &(skill, drain) in self.spec.drains {
            let Some(&(_, base)) = self.spec.stats.iter().find(|(s, _)| *s == skill) else {
                continue;
            };
            let target = base - drain;
            let eff = stat_effective(&self.snapshot, skill);
            if eff < target - 1 || eff > target + 2 {
                return false;
            }
        }
        true
    }

    fn observe_running(&mut self, client: &Client) {
        if !client.ingame {
            return;
        }
        let tick = self.snapshot.tick();
        if let Some(prev) = self.obs.last_tick {
            if tick > prev {
                self.obs.elapsed_ticks = self
                    .obs
                    .elapsed_ticks
                    .saturating_add(u64::from(tick - prev));
            }
        }
        self.obs.last_tick = Some(tick);
        if let Some(tile) = self.snapshot.tile() {
            self.obs.end_tile = tile;
            self.obs.wilderness_max_z = self.obs.wilderness_max_z.max(tile.1);
        }
        self.observe_deaths();
        self.obs.curr_lobsters = item_total(self.snapshot.inventory(), LOBSTER_ID);
        self.obs.curr_prayer_doses = prayer_dose_total(self.snapshot.inventory());
        self.obs.bones_held = item_total(self.snapshot.inventory(), BONES_ID);
        self.obs.equipped_ids = self.snapshot.equipment().iter().map(|i| i.def.id).collect();
        if varp_value(&self.snapshot, PROTECT_MELEE_VARP) == 1 {
            self.obs.protect_melee_seen_on = true;
        }
        self.obs.max_prayer_points = self
            .obs
            .max_prayer_points
            .max(stat_effective(&self.snapshot, "prayer"));
        self.obs.prayers_off_at_end = all_prayers_off(&self.snapshot);
        self.obs.in_combat_at_end = player_under_attack(&self.snapshot);
    }

    fn observe_deaths(&mut self) {
        for line in self.snapshot.chat_lines() {
            if line.sequence > self.obs.last_chat_seq {
                self.obs.last_chat_seq = line.sequence;
                if line.type_ == 0 && line.username.is_none() && line.text == DEATH_CHAT {
                    self.obs.deaths = self.obs.deaths.saturating_add(1);
                }
            }
        }
    }
}

fn build_seed_commands(spec: &ScenarioSpec) -> Vec<String> {
    let mut cmds = Vec::new();
    for &(stat, lvl) in spec.stats {
        cmds.push(format!("setstat {stat} {lvl}"));
    }
    for &(stat, drain) in spec.drains {
        cmds.push(format!("~stat_drain {stat} {drain} 0"));
    }
    for &(alias, count) in melee_kit_seeds().iter().chain(spec.inv_seed.iter()) {
        cmds.push(format!("give {alias} {count}"));
    }
    cmds.push(interact::tele_args(
        spec.start_tile.level,
        spec.start_tile.x,
        spec.start_tile.z,
    ));
    cmds
}

fn send_cheat(client: &mut Client, cmd: &str) -> Result<(), String> {
    if interact::cheat(client, cmd).is_sent() {
        Ok(())
    } else {
        Err(format!("cheat refused: {cmd}"))
    }
}

fn item_total(items: &[ItemView], id: i32) -> i32 {
    items
        .iter()
        .filter(|i| i.def.id == id)
        .map(|i| i.count)
        .sum()
}

fn prayer_dose_total(items: &[ItemView]) -> i32 {
    PRAYER_POT_DOSES
        .iter()
        .map(|&(id, doses)| item_total(items, id) * doses)
        .sum()
}

fn varp_value(snapshot: &GameSnapshot, index: i32) -> i32 {
    snapshot
        .varps()
        .iter()
        .find(|v| v.index == index)
        .map_or(0, |v| v.value)
}

fn all_prayers_off(snapshot: &GameSnapshot) -> bool {
    (PRAYER_VARP_FIRST..=PRAYER_VARP_LAST).all(|idx| varp_value(snapshot, idx) == 0)
}

fn stat_effective(snapshot: &GameSnapshot, name: &str) -> i32 {
    let idx = match name {
        "attack" => 0,
        "defence" => 1,
        "strength" => 2,
        "hitpoints" => 3,
        "prayer" => 5,
        _ => return 0,
    };
    snapshot
        .stats()
        .iter()
        .find(|s| s.index == idx)
        .map_or(0, |s| s.effective)
}

fn max_chat_seq(snapshot: &GameSnapshot) -> i32 {
    snapshot
        .chat_lines()
        .iter()
        .map(|l| l.sequence)
        .max()
        .unwrap_or(0)
}

fn near_tile(actual: Option<(i32, i32, i32)>, expected: WorldTile, tol: i32) -> bool {
    let Some((x, z, lvl)) = actual else {
        return false;
    };
    lvl == expected.level && (x - expected.x).abs() <= tol && (z - expected.z).abs() <= tol
}

fn player_under_attack(snapshot: &GameSnapshot) -> bool {
    let Some(local) = snapshot.local_player() else {
        return false;
    };
    let me = local.player.index;
    snapshot.npcs().iter().any(|npc| {
        npc.in_combat
            && npc
                .target
                .is_some_and(|t| t.kind == ActorKind::Player && t.index == me)
    })
}

struct ScratchDir(PathBuf);

impl Drop for ScratchDir {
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
    names
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
        .map(PathBuf::from)
}

fn first_env_port(names: &[&str], fallback: u16) -> u16 {
    names
        .iter()
        .find_map(|name| std::env::var(name).ok()?.parse::<u16>().ok())
        .unwrap_or(fallback)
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

fn resolve_env_paths(scenario_name: &str) -> Result<(EnvPaths, ScratchDir), String> {
    let nav_pack = first_env_path(&["WORLD_NAV_PACK", "BOT_NAV_PACK", "NAV_PACK"])
        .ok_or("WORLD_NAV_PACK or BOT_NAV_PACK is required")?;
    let nav_flags = first_env_path(&["WORLD_NAV_FLAGS", "NAV_FLAGS"]).filter(|p| p.is_file());
    let engine_dir = first_env_path(&["WORLD_ENGINE_DIR", "ENGINE_A_DIR", "ENGINE_DIR"])
        .ok_or("WORLD_ENGINE_DIR or ENGINE_DIR is required")?;
    let catalog_root =
        first_env_path(&["RS2B0T", "CATALOG_ROOT"]).ok_or("RS2B0T or CATALOG_ROOT is required")?;
    let base = first_env_path(&["LIVE_EVIDENCE_DIR"])
        .ok_or("LIVE_EVIDENCE_DIR is required for combat E2E receipts")?;
    let receipt_dir = if base.file_name().and_then(|n| n.to_str()) == Some(scenario_name) {
        base
    } else {
        base.join(scenario_name)
    };
    std::fs::create_dir_all(&receipt_dir).map_err(|err| err.to_string())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_nanos();
    let scratch = ScratchDir(receipt_dir.join(format!(".scratch-{stamp}")));
    std::fs::create_dir_all(&scratch.0).map_err(|err| err.to_string())?;
    let cache_dir = match first_env_path(&["BOT_CACHE_DIR"]) {
        Some(src) if src.is_dir() => {
            let dst = scratch.0.join("cache");
            copy_dir(&src, &dst)?;
            Some(dst)
        }
        _ => None,
    };
    Ok((
        EnvPaths {
            game_port: first_env_port(&["WORLD_GAME_PORT", "BOT_LIVE_GAME_PORT"], 44594),
            http_port: first_env_port(&["WORLD_HTTP_PORT", "BOT_LIVE_HTTP_PORT"], 1080),
            nav_pack,
            nav_flags,
            engine_dir,
            catalog_root,
            cache_dir,
            receipt_dir,
        },
        scratch,
    ))
}

fn bind_template(paths: &EnvPaths, scratch: &Path) -> Result<Arc<SharedClientTemplate>, String> {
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
        unpack_dir: Some(scratch.join("unpack")),
        vault_path: Some(scratch.join("vault")),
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
    let (username, password) = host_play::mint_live_entries(&names)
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

fn drive_until_complete(
    spec: &ScenarioSpec,
    play: &host_play::Play,
    account: &str,
    frame_runner: &Arc<Mutex<FrameRunner>>,
    driver_shared: &Arc<Mutex<DriverReport>>,
) -> Result<(), String> {
    let selected = api::game_data::for_revision(ClientRevision::R289)
        .map_err(|err| format!("selected R289 game data: {err}"))?;
    let prep_limit = Instant::now() + PREP_DEADLINE;
    let run_limit = Instant::now() + RUN_DEADLINE;
    let mut started = false;
    loop {
        if let Some(err) = play.script_last_error(account) {
            return Err(format!("{} lifecycle error: {err}", spec.name));
        }
        let (phase, frame_err) = {
            let guard = frame_runner.lock().map_err(|_| "frame mutex poisoned")?;
            (guard.phase, guard.error.clone())
        };
        if let Some(err) = frame_err {
            return Err(format!("{} prep/frame error: {err}", spec.name));
        }
        if !started && phase == PrepPhase::Ready {
            let driver = CombatE2eDriver::build(
                spec.clone(),
                Arc::clone(&selected),
                Arc::clone(driver_shared),
            )?;
            frame_runner
                .lock()
                .map_err(|_| "frame mutex poisoned")?
                .phase = PrepPhase::Running;
            play.script_start_handle().start_test_script(
                account,
                Box::new(driver),
                Some(Arc::clone(&selected)),
            )?;
            play.wake(account);
            started = true;
        }
        let rep = driver_shared
            .lock()
            .map_err(|_| "driver mutex poisoned")?
            .clone();
        if let Some(err) = rep.error {
            return Err(format!("{} combat driver failed: {err}", spec.name));
        }
        if started && rep.done {
            return Ok(());
        }
        let deadline = if started { run_limit } else { prep_limit };
        if Instant::now() >= deadline {
            return Err(format!(
                "{} timed out (phase={phase:?}, kills={})",
                spec.name, rep.kills
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn verify_and_build_receipt(
    kind: ScenarioKind,
    spec: &ScenarioSpec,
    account: &str,
    obs: &FrameObs,
    rep: &DriverReport,
) -> Result<Value, String> {
    if obs.deaths != 0 {
        return Err(format!(
            "{} expected 0 deaths, observed {}",
            spec.name, obs.deaths
        ));
    }
    if !obs.prayers_off_at_end {
        return Err(format!("{} left prayers active at end", spec.name));
    }
    for &(_, item_id) in MELEE_KIT_WORN {
        if !obs.equipped_ids.contains(&item_id) {
            return Err(format!(
                "{} did not equip melee kit item {item_id}",
                spec.name
            ));
        }
    }
    let inv_food = (obs.initial_lobsters - obs.curr_lobsters).max(0) as u32;
    let food_eaten = rep.report_food.max(inv_food);
    let inv_doses = (obs.initial_prayer_doses - obs.curr_prayer_doses).max(0) as u32;
    let prayer_doses_used = rep.report_prayer_doses.max(inv_doses);
    let loot_collected = obs.bones_held.max(0) as u32;
    verify_scenario_outcome(kind, spec, obs, rep, food_eaten, prayer_doses_used)?;
    Ok(json!({
        "scenario": spec.name,
        "account": account,
        "npc_target": spec.npc_target,
        "start_tile": { "x": obs.start_tile.0, "z": obs.start_tile.1, "level": obs.start_tile.2 },
        "end_tile": { "x": obs.end_tile.0, "z": obs.end_tile.1, "level": obs.end_tile.2 },
        "wilderness_max_z": obs.wilderness_max_z,
        "wilderness_max_level": rep.max_wilderness_level,
        "end_wilderness_level": rep.end_wilderness_level,
        "kills": rep.kills,
        "food_eaten": food_eaten,
        "prayer_doses_used": prayer_doses_used,
        "loot_collected": loot_collected,
        "protect_melee_seen_on": obs.protect_melee_seen_on,
        "prayers_off_at_end": obs.prayers_off_at_end,
        "retreated": rep.retreated,
        "deaths": obs.deaths,
        "elapsed_ticks": obs.elapsed_ticks,
        "combat_summaries": rep.summaries,
        "clean_logout": true,
        "pass": true,
    }))
}

fn verify_scenario_outcome(
    kind: ScenarioKind,
    spec: &ScenarioSpec,
    obs: &FrameObs,
    rep: &DriverReport,
    food_eaten: u32,
    prayer_doses_used: u32,
) -> Result<(), String> {
    match kind {
        ScenarioKind::MeleeKillEatLoot => {
            if rep.kills < 2 || food_eaten < 1 || obs.bones_held < 2 {
                return Err(format!(
                    "{}: kills={}, food_eaten={}, bones={}",
                    spec.name, rep.kills, food_eaten, obs.bones_held
                ));
            }
        }
        ScenarioKind::ProtectionPrayerPotion => {
            if rep.kills < 2
                || !obs.protect_melee_seen_on
                || prayer_doses_used < 1
                || obs.max_prayer_points <= 14
            {
                return Err(format!(
                    "{}: kills={}, protect_seen={}, doses={}, max_pray={}",
                    spec.name,
                    rep.kills,
                    obs.protect_melee_seen_on,
                    prayer_doses_used,
                    obs.max_prayer_points
                ));
            }
        }
        ScenarioKind::LowHpSupplyRetreat => {
            let safe = spec.retreat_tile.expect("retreat tile");
            if !rep.retreated
                || food_eaten < 1
                || obs.curr_lobsters != 0
                || !near_tile(Some(obs.end_tile), safe, 2)
                || obs.in_combat_at_end
            {
                return Err(format!(
                    "{}: retreated={}, food_eaten={}, end={:?}, under_attack={}",
                    spec.name, rep.retreated, food_eaten, obs.end_tile, obs.in_combat_at_end
                ));
            }
        }
        ScenarioKind::WildernessIncursionEscape => {
            if obs.start_tile.1 >= WILDERNESS_START_Z
                || obs.wilderness_max_z < WILDERNESS_PROOF_MIN_Z
                || rep.max_wilderness_level < 1
                || rep.kills < 1
                || obs.bones_held < 1
                || !rep.retreated
                || obs.end_tile.1 >= WILDERNESS_START_Z
                || rep.end_wilderness_level != 0
            {
                return Err(format!(
                    "{}: start_z={}, max_z={}, max_lvl={}, kills={}, bones={}, end_z={}, end_lvl={}",
                    spec.name,
                    obs.start_tile.1,
                    obs.wilderness_max_z,
                    rep.max_wilderness_level,
                    rep.kills,
                    obs.bones_held,
                    obs.end_tile.1,
                    rep.end_wilderness_level
                ));
            }
        }
    }
    Ok(())
}

fn run_combat_e2e(kind: ScenarioKind) -> Result<(), String> {
    if std::env::var("LIVE").as_deref() != Ok("1") || !api::test_support::game_data_available() {
        return Ok(());
    }
    let spec = scenario_spec(kind);
    let _isolated = script::IsolatedEnv::enter(spec.name);
    let (paths, scratch) = resolve_env_paths(spec.name)?;
    let template = bind_template(&paths, &scratch.0)?;
    let (account, profile) = mint_account()?;
    let arm = SlotArm::new(274_289_951, true);
    let frame_runner = Arc::new(Mutex::new(FrameRunner::new(spec.clone(), Arc::clone(&arm))));
    let driver_shared = Arc::new(Mutex::new(DriverReport::default()));
    let hook_runner = Arc::clone(&frame_runner);
    let hook_account = account.clone();
    let mut play = host_play::run_with_template(
        template,
        false,
        Vec::new(),
        |_| (None, None),
        move |client, username, frame| {
            if username == hook_account {
                hook_runner
                    .lock()
                    .expect("frame runner mutex")
                    .on_frame(client, frame.hold);
            }
        },
    )?;
    play.try_spawn_slot(profile, None, None, Some(arm))?;
    let mut logout_guard = CombatLogoutGuard {
        play: &play,
        account: &account,
        label: spec.name,
        frame_runner: &frame_runner,
        attempted: false,
    };
    let run_res = drive_until_complete(&spec, &play, &account, &frame_runner, &driver_shared);
    play.script_stop(&account);
    std::thread::sleep(SETTLE_AFTER_DONE);
    frame_runner
        .lock()
        .map_err(|_| "frame mutex poisoned")?
        .phase = PrepPhase::Finished;
    run_res?;
    let obs = frame_runner
        .lock()
        .map_err(|_| "frame mutex poisoned")?
        .obs
        .clone();
    let rep = driver_shared
        .lock()
        .map_err(|_| "driver mutex poisoned")?
        .clone();
    logout_guard.logout()?;
    let receipt = verify_and_build_receipt(kind, &spec, &account, &obs, &rep)?;
    let receipt_path = paths.receipt_dir.join("combat-e2e-receipt.json");
    let formatted = serde_json::to_string_pretty(&receipt).map_err(|err| err.to_string())?;
    std::fs::write(&receipt_path, format!("{formatted}\n")).map_err(|err| err.to_string())?;
    println!(
        "COMBAT_E2E_RECEIPT path={} receipt={}",
        receipt_path.display(),
        receipt
    );
    Ok(())
}

struct CombatLogoutGuard<'a> {
    play: &'a host_play::Play,
    account: &'a str,
    label: &'a str,
    frame_runner: &'a Arc<Mutex<FrameRunner>>,
    attempted: bool,
}

impl CombatLogoutGuard<'_> {
    fn current_tick(&self) -> u32 {
        self.frame_runner
            .lock()
            .map_or(0, |guard| guard.latest_tick)
    }

    fn logout(&mut self) -> Result<(), String> {
        if self.attempted {
            return Ok(());
        }
        self.attempted = true;
        self.play.script_stop(self.account);
        let arm = self
            .play
            .arm(self.account)
            .ok_or_else(|| format!("{} has no slot arm for clean logout", self.label))?;
        if !self.play.slot_connected(self.account) || arm.session_key().is_none() {
            return Err(format!(
                "{} account {} was not connected for clean logout",
                self.label, self.account
            ));
        }
        let mut last_tick = self.current_tick();
        arm.request_logout();
        self.play.wake(self.account);
        let deadline = Instant::now() + CLEAN_LOGOUT_DEADLINE;
        while arm.session_key().is_some() || self.play.slot_connected(self.account) {
            if Instant::now() >= deadline {
                return Err(format!(
                    "{} account {} stayed connected after clean logout",
                    self.label, self.account
                ));
            }
            let tick = self.current_tick();
            if tick.saturating_sub(last_tick) >= LOGOUT_RETRY_TICKS {
                last_tick = tick;
                arm.request_logout();
                self.play.wake(self.account);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("CLEAN LOGOUT label={} account={}", self.label, self.account);
        Ok(())
    }
}

impl Drop for CombatLogoutGuard<'_> {
    fn drop(&mut self) {
        if !self.attempted && self.play.slot_connected(self.account) {
            let _ = self.logout();
        }
    }
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn combat_e2e_melee_kill_eat_loot() {
    run_combat_e2e(ScenarioKind::MeleeKillEatLoot).expect("melee kill + eat + loot pass");
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn combat_e2e_protection_prayer_and_potion() {
    run_combat_e2e(ScenarioKind::ProtectionPrayerPotion)
        .expect("protection prayer + prayer potion pass");
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn combat_e2e_low_hp_supply_exhaustion_retreat() {
    run_combat_e2e(ScenarioKind::LowHpSupplyRetreat)
        .expect("low HP supply-exhaustion retreat pass");
}

#[test]
#[ignore = "requires LIVE=1 and local 289 Engine A"]
fn combat_e2e_wilderness_incursion_and_escape() {
    run_combat_e2e(ScenarioKind::WildernessIncursionEscape)
        .expect("wilderness incursion + escape pass");
}
