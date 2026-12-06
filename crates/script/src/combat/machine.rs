use super::arbiter;
use super::arbiter::*;
use super::arm::*;
use super::frame::Frame;
use super::policy;
use super::prayer::{PrayerSweep, RaisedPrayers};
use super::request::*;
use super::schedule::*;
use super::select;
use super::style::magic;
use super::style::magic::*;
use super::style::ranged;
use super::tables::*;
use super::threats::{StyleObs, ThreatSet};
use crate::interact::InteractReq;
use crate::native::ledger::AfterHold;
use crate::native::*;
use crate::survival::cure;
use crate::survival::cure::*;
use crate::survival::eat;
use api::condition::{poison_math, PoisonState};
use api::prayer::PrayerObservation;
use api::snapshot::ItemView;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

#[path = "switch.rs"]
mod switch;
pub use switch::{RangedNeed, SwitchCause, SwitchState};
mod accessors;
mod attack;
mod emit;
mod fight;
mod gear;
mod native;
mod pending;
mod plan;
mod ranged_fight;
mod refusal;
mod settle;
mod spell;
mod support;
mod survival;
mod targets;

use support::*;
use survival::SafetyGate;

/// The default per-hop window for a nearby retreat (`nav-executor`'s
/// `traveller.rs`, `DEFAULT_HOP_BUDGET_TICKS`).
const RETREAT_ATTEMPT_TICKS: u64 = 60;

#[derive(Default)]
struct RetreatWalk {
    recovery: WalkRecovery,
    escape_since: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Prep,
    Engage,
    Fight,
    Escape,
    WindDown,
}

/// Snapshot of current HP, threat danger/burst bounds, and threshold lines.
#[derive(Clone, Copy)]
struct PlanThreat {
    hp: i32,
    hp_max: i32,
    danger: Option<i32>,
    burst: Option<i32>,
    poison_fire: i32,
    lines: select::Lines,
}

/// Control-flow decision returned by weapon/prep sub-planners in [`Combat::plan`].
enum PrepPlanOutcome {
    Continue,
    ReturnPlan,
    Replan,
}

/// Prayer state computed once per tick before offensive/defensive planning.
struct PrayerPlanState {
    allowed: bool,
    points: i32,
    base: i32,
    mask: u16,
    observation: PrayerObservation,
    wanted_varp: Option<i32>,
}
#[derive(Clone, Copy, Default)]
enum RangedReadinessWait {
    #[default]
    Inactive,
    CombatRoot {
        since: u16,
    },
    StyleEcho {
        since: u16,
    },
}
const PREP_READINESS_TICKS: u16 = 8;
/// Failed stand-approach walks in one fight before the step ends.
/// Each retry is a fresh route plan from the observed tile, which is
/// the recovery for a transient stall or a route that ended short.
/// Three failures return the last walk detail instead of re-walking
/// until the kill budget expires.
const MAX_STAND_WALK_FAILURES: u8 = QUEST_WALK_MAX_ATTEMPTS;
#[derive(Default)]
struct Counters {
    ticks: u16,
    swings: u16,
    casts: u16,
    damage: u16,
    food: u8,
    prayer: u8,
    boost: u8,
    antifire: u8,
    protected: u8,
    switches: u8,
    intruders: u8,
    restorations: u8,
    locked: u8,
    multi: u8,
    ammo: u8,
    pvp_blocked: u8,
}

/// What a recovery bite is chosen on: the drink gate it must lift Hitpoints
/// above, and the danger, burst and poison fire of the shared bite tier
/// (`policy::bite_tier`), so a recovery bite follows the rule every eater does.
#[derive(Clone, Copy)]
struct Recovery {
    gate: i32,
    danger: Option<i32>,
    burst: Option<i32>,
    poison_fire: i32,
}
impl Recovery {
    fn new(gate: i32, danger: Option<i32>, burst: Option<i32>, poison_fire: i32) -> Self {
        Self {
            gate,
            danger,
            burst,
            poison_fire,
        }
    }
}
/// Server-effect identity survives the host's rotating dispatch-receipt ring.
#[derive(Clone, Copy, Default)]
struct PendingRow {
    row: PlanRow,
    baseline: i16,
    age: u8,
}
struct MeleeState {
    anim_id: i32,
    anim_frame: i32,
    mode_fallback: Option<MeleeMode>,
}

/// The identity tag is kept separate so its padding is shared with Combat's
/// other small fields rather than retained beside every 32-bit identity.
#[derive(Default)]
enum EngagementKind {
    #[default]
    None,
    Npc,
    Player,
}

enum StyleState {
    Melee(MeleeState),
    Ranged(Box<RangedState>),
    Magic(Box<MagicState>),
}

struct RangedState {
    ammo_pick: i32,
    anim_update: Option<u32>,
    pickup_baseline: i32,
    sweep_attempts: u8,
    sweep_done: bool,
    readiness_wait: RangedReadinessWait,
}

/// One request has one attack style; idle runs do not carry other styles' state.
struct MagicState {
    arm: Option<Arm>,
    rejected: u32,
    spell_order: [u8; u8::MAX as usize],
    spell_order_len: u8,
    ordered_mask: u32,
    rune_base: i32,
    arm_since: u16,
    arm_wait: u8,
    selected: Option<u8>,
    last_launched: Option<u8>,
    cursor: u8,
    mode: Option<CastMode>,
    armed: bool,
    rune_seen: bool,
    /// Initial arm adoption is allowed once per fresh combat machine only.
    initial_arm_checked: bool,
    /// The listed target's place in the spell order while a blocker is
    /// fought: the order goes on from there when the target comes back.
    parked_cursor: Option<u8>,
}

impl Default for MagicState {
    fn default() -> Self {
        Self {
            arm: None,
            rejected: 0,
            spell_order: [0; u8::MAX as usize],
            spell_order_len: 0,
            ordered_mask: 0,
            rune_base: 0,
            arm_since: 0,
            arm_wait: 0,
            selected: None,
            last_launched: None,
            cursor: 0,
            mode: None,
            armed: false,
            rune_seen: false,
            initial_arm_checked: false,
            parked_cursor: None,
        }
    }
}

impl MagicState {
    fn reset_for_engagement(&mut self) {
        self.arm = None;
        self.rejected = 0;
        self.rune_base = 0;
        self.arm_since = 0;
        self.arm_wait = 0;
        self.selected = None;
        self.last_launched = None;
        self.cursor = 0;
        self.armed = false;
        self.rune_seen = false;
        // Keep the initial observation one-shot across target changes in this machine.
    }
    /// Keep the order's place across the engagement of a blocker.
    fn park_cursor(&mut self) {
        self.parked_cursor = Some(self.cursor);
    }
    /// Take the order's place back when the listed target is engaged again.
    fn restore_cursor(&mut self) {
        if let Some(cursor) = self.parked_cursor.take() {
            self.cursor = cursor;
        }
    }
}
/// One shared planner and one host owner. Observation commits are independent
/// from admitted-operation commits; no-op ticks are real progress.
pub struct Combat {
    request: Arc<CombatRequest>,
    tables: Arc<CombatTables>,
    identity: i32,
    identity_kind: EngagementKind,
    deadline: Duration,
    pending_walk: Option<NonZeroU64>,
    retreat: Option<Box<RetreatWalk>>,
    threats: ThreatSet,
    schedule: Schedule,
    sweep: PrayerSweep,
    counters: Counters,
    style_state: StyleState,
    plan: TickPlan,
    // Receipt id for the emitted plan.
    plan_first_id: u64,
    pending: [PendingRow; 5],
    // Bits 0-4 stage dispatch slots.
    staged_pending: u8,
    // Three-tick deadlines are retired every observed tick, before byte wrap.
    prayer_ready: [u8; 15],
    prayer_ready_mask: u16,
    // Bit 15 marks readiness; the low 15 bits protect the complete user baseline.
    baseline_on: u16,
    raised_prayers: RaisedPrayers,
    eat_ready: u16,
    food_total: u16,
    // The Hitpoints and danger floor of the plan that last held a bite: the
    // stale-HP rule and the survival log line read them.
    eat_hp: i16,
    eat_basis: eat::Basis,

    // Fourteen wear slots: two failure bits and one Prep-origin bit each.
    // Bits 42–55 hold Prep-origin and skipped boost-family masks.
    prep_failures: u64,
    approach_recovery: ReturnStallRecovery,
    approach_walk_pending: bool,
    sequence: u64,
    /// The right-hand pick of each style with no kit, by `Style::index`
    /// (PVP-DESIGN-1026 §4.2); `-1` is "none".
    rhand_pick: [i32; 3],
    suspended_type: i32,
    chat_since: i32,
    /// The source that authorised STARTING a fight; `None` for self-defence.
    pvp_source: Option<select::PvpSource>,
    /// The tick until which an attack row is held after a single-way line.
    pvp_hold_until: u16,
    /// Out-of-scope refusal lines seen this engagement (bounded).
    oos_retries: u8,
    /// Consecutive "Someone else is already fighting your opponent." lines.
    single_way_lines: u8,
    /// The tick at which the open refusal window (`SW_WINDOW` in `flags2`)
    /// closes.
    single_way_until: u16,
    /// The engaged NPC's slot and its health (`g1`, 0-255) on the previous poll
    /// of an NPC fight; `SW_COMBAT` in `flags2` is its health-bar window on that
    /// poll. They show a fresh hit on it (`npc_hit_landed`).
    hit_index: u16,
    hit_health: u8,
    /// "The duel has not started yet!" lines seen this engagement.
    duel_wait_lines: u8,
    /// `PVP_*` bits; `flags` has all sixteen bits in use.
    flags2: u16,
    /// The executable style (PVP-DESIGN-1026 §4.1): the one whose `style_state`
    /// exists. `switch` names the pending one.
    active: Style,
    switch: SwitchState,
    /// Completed style switches and switches that ended `Failed`.
    switches: u8,
    switch_failed: u8,
    /// Styles whose last switch ended `Failed`, one bit per `Style::index`.
    failed_styles: u8,
    /// The engaged player's protection bits (`headicons & 0b111000`) on this
    /// and on the previous observed frame, and when the last switch completed.
    opp_protect: u8,
    opp_protect_prev: u8,
    last_switch_mask: u8,
    /// Consecutive observed ticks with the engaged player out of melee reach and
    /// no swing onset of ours (T4).
    reach_ticks: u8,
    engaged: Option<ActorRef>,
    suspended: Option<ActorRef>,
    end: Option<CombatEnd>,
    antifire_sip: u16,
    lost_since: u16,
    last_tick: u16,
    emitted_tick: u16,
    phase: Phase,
    /// A missing desired weapon has already had its split-packet frame.
    prep_missing_weapon_observed: bool,
    flags: u16,
    stand_walk_failures: u8,
    /// The walking ticks of the Guardian's escape, as the adapter last priced
    /// them for this observation. `0` is unknown: a fight with an
    /// [`EscapeReserve`] never attacks on an unknown walk.
    escape_walk: u16,
}
const OBSERVED: u16 = 1;
const EMITTED: u16 = 2;
const LOST: u16 = 4;
const ANTIFIRE: u16 = 8;
const PLAN_FIGHT: u16 = 16;
const RESTORE_COUNTED: u16 = 32;
const BOOST_WORTH: u16 = 64;
const SHIELD_OVERRIDE: u16 = 128;
const ENGAGEMENT_ATTACK: u16 = 256;
const FAILED_WEAPON: u16 = 512;
const FAILED_SHIELD: u16 = 1024;
const FAILED_ATTACK: u16 = 2048;
const TERMINAL_FOOD: u16 = 4096;
const PREP_RETALIATE: u16 = 8192;
const SKIP_RETALIATE: u16 = 16384;
const LEASH_WALKED: u16 = 32768;
/// An attack row is held (a single-way or duel-start line is being waited out).
const PVP_HOLD: u16 = 1;
/// A server kill line was seen for the engaged player.
const PVP_KILL_LINE: u16 = 2;
/// A swing onset of ours was observed this tick (consumed by the switch step).
const PVP_SWING: u16 = 4;
/// The engaged NPC's health-bar window was open on the previous poll.
const SW_COMBAT: u16 = 8;
/// A single-way refusal window is open (`single_way_until`).
const SW_WINDOW: u16 = 16;
/// Ticks an attack row stays held after a single-way line (`add(%lastcombat, 8)`,
/// `skill_combat/scripts/pvp/pvp_combat.rs2:102`).
const SINGLE_WAY_WINDOW: u16 = 8;
/// Out-of-scope refusal lines tolerated before `Aborted(Unattackable)`.
const OOS_RETRY: u8 = 3;
/// Windows in a row with a refusal and no landed hit that end the run:
/// "already fighting your opponent" lines for a player (each line counts),
/// engine windows (`SINGLE_WAY_WINDOW` ticks) with an "already under attack"
/// line for an NPC (one count per window).
const SINGLE_WAY_END: u8 = 3;
/// The refusal lines an attack on an NPC gets in single-way combat: the
/// revision-289 `player_in_combat_check` text (`player_combat.rs2:112,116`)
/// and the text with no mark that `player_in_combat_check2` sends
/// (`player_combat.rs2:137,141`) and the revision-377 `player_in_combat_check`
/// sends (its `player_combat.rs2:79,83`). The PvP line has a period and stays
/// in `pvp_line`.
const SINGLE_WAY_NPC_LINES: [&str; 2] = ["I'm already under attack!", "I'm already under attack"];
/// "The duel has not started yet!" lines that end the run.
const DUEL_WAIT_END: u8 = 3;
const POTION_PREP_SHIFT: u32 = 42;
const POTION_SKIP_SHIFT: u32 = 49;
// Size guards. `Combat` measures 560 B on arm64 macOS (552 B before the
// single-way blocker fight, 520 B before PvP); the ceiling is measured + 64 B =
// 624 B (AGENTS.md "Memory per bot"). The blocker fight added `suspended`
// and `suspended_type` to the inline struct. It also added `parked_cursor` to
// the boxed `MagicState`, which the inline size does not show: `MagicState`
// measures 292 B and its ceiling is 356 B (measured + 64 B). Tests check the
// same two ceilings (`machine_tests.rs`, `switch_machine_tests.rs`).
// V1 +8: pvp_source 1, pvp_hold_until 2, oos_retries 1, single_way_lines 1,
// duel_wait_lines 1, flags2 2. V2 +24: rhand_pick 4 to 12 (+8), active 1,
// switch 8, and switches/switch_failed/failed_styles/opp_protect/
// opp_protect_prev/last_switch_mask/reach_ticks 1 each. Compiler field records:
// BATCH-029-INT/r2-pvp-v2-{linux,mac}-layout-1 (the PvP notes above date from
// the 552 B state).
const _: usize = 624 - std::mem::size_of::<Combat>();
const _: usize = 356 - std::mem::size_of::<MagicState>();
const BASELINE_READY: u16 = 1 << api::prayer::PRAYER_COUNT;
