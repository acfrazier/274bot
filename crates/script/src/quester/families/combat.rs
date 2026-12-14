//! Shared `script::combat` adapter for typed Quester Path combat steps.
use super::super::compile::{
    CompileContext, CompileError, FamilyReceipt, PredicateContext, PredicatePlan, StepOutcome,
    StepPlan, StepTraceEvent,
};
use super::dialogue::{Dialogue, DialogueOptions};
use super::reach::Reach;
use crate::combat::{
    AbortReason, Combat, CombatEnd, CombatReport, CombatRequest, CombatTables, RaisedPrayers,
};
use crate::dialogue_outcome::DialogueOutcome;
use crate::native::walk::Walk;
use crate::native::{ActionError, ActionHandle, WalkReceipt, WalkRecovery};
use api::selected::Truth;
use std::sync::Arc;
#[path = "combat_escape.rs"]
mod escape;
use escape::{AbortEscape, ESCAPE_PASS_ATTEMPTS};

mod abort;
mod abort_hold;
mod abort_walk;
mod args;
mod finish;
mod kit;
mod loot;
mod plan;
mod report;
mod return_walk;
mod run;
mod target;

use abort_hold::{AbortHold, AbortHoldOutcome};
use args::CombatEndName;
pub(super) use args::{CombatArgs, CombatEndArgs};
pub(crate) use kit::compile_kit;

/// Ranked alternatives of an abort walk's recovery episode. Each request takes the next
/// destination tier, planned from the observed position: the initial request the first tier, the
/// episode's fresh plan the second, and the alternative the last of the `ESCAPE_PASS_ATTEMPTS`.
const ABORT_WALK_ALTERNATIVES: usize = ESCAPE_PASS_ATTEMPTS - 2;

/// Blocked reason after a combat abort walk arrives with no live attacker.
pub const ABORTED_COMBAT_STEP_REASON: &str = "combat aborted; caller must handle the failure";
/// Blocked reason when a combat abort walk cannot be formed or does not arrive.
pub const ABORT_WALK_FAILED_REASON: &str = "combat abort walk did not reach a safe tile";
/// Blocked reason when the guarded abort hold observes disengagement.
pub const ABORT_HOLD_SAFE_REASON: &str =
    "combat abort guarded hold ended after three consecutive threat-free ticks";
/// Blocked reason when the guarded abort hold cannot admit its guard.
pub const ABORT_HOLD_UNAVAILABLE_REASON: &str =
    "combat abort safety hold could not start its food guard";
/// Blocked reason after the single supplies-exhausted escape walk arrives.
pub const ABORT_HOLD_ESCAPED_REASON: &str =
    "combat abort exhausted guard supplies; completed one escape walk and parked";
/// Blocked reason when an exhausted-supplies escape walk arrives but an
/// attacker is still live or cannot be observed, so the bot is not proved safe.
pub const ABORT_ESCAPE_UNSAFE_REASON: &str =
    "combat abort escape walk arrived without proof that the attacker is gone";
/// Blocked reason when an escape walk reaches no terminal receipt within its
/// observed-tick budget, so it is abandoned and the next tier starts.
pub const ABORT_ESCAPE_STALLED_REASON: &str =
    "combat abort escape walk made no settled progress within its tick budget";

static ABORT_WALK_FAILED: std::sync::LazyLock<Arc<str>> =
    std::sync::LazyLock::new(|| Arc::from(ABORT_WALK_FAILED_REASON));
static COMBAT_FINISH_TIMEOUT: std::sync::LazyLock<Arc<str>> =
    std::sync::LazyLock::new(|| Arc::from("combat finish exceeded its tick budget"));
static COMBAT_FINISH_FAILED: std::sync::LazyLock<Arc<str>> =
    std::sync::LazyLock::new(|| Arc::from("combat finish dialogue failed"));
static ABORT_HOLD_SAFE: std::sync::LazyLock<Arc<str>> =
    std::sync::LazyLock::new(|| Arc::from(ABORT_HOLD_SAFE_REASON));
static ABORT_HOLD_UNAVAILABLE: std::sync::LazyLock<Arc<str>> =
    std::sync::LazyLock::new(|| Arc::from(ABORT_HOLD_UNAVAILABLE_REASON));
static ABORT_HOLD_ESCAPED: std::sync::LazyLock<Arc<str>> =
    std::sync::LazyLock::new(|| Arc::from(ABORT_HOLD_ESCAPED_REASON));
static ABORT_ESCAPE_UNSAFE: std::sync::LazyLock<Arc<str>> =
    std::sync::LazyLock::new(|| Arc::from(ABORT_ESCAPE_UNSAFE_REASON));
static ABORT_ESCAPE_STALLED: std::sync::LazyLock<Arc<str>> =
    std::sync::LazyLock::new(|| Arc::from(ABORT_ESCAPE_STALLED_REASON));
/// From hitpoints reaching zero, the queued death callback runs on the next NPC
/// turn, then arrival delay 1–2 plus `npc_delay(1)` precede the drop: at most
/// five server ticks (`npc_combat.rs2:78-93`, `Npc.ts:250-253,566-575`,
/// `LinkList.ts:67-70`, `npc_death.rs2:15-20`, `NpcOps.ts:97-100,557-571`,
/// `elemental_earth.rs2:1-6`). Add one observed tick for the single
/// `PLAYER_INFO` received per tick.
const LOOT_ITEM_WAIT_TICKS: u64 = 5 + 1;
fn tile_distance(a: api::WorldTile, b: api::WorldTile) -> i32 {
    if a.level != b.level {
        i32::MAX
    } else {
        (a.x - b.x).abs().max((a.z - b.z).abs())
    }
}
fn has_live_attacker(
    snapshot: &api::snapshot::SnapshotView<'_>,
    tables: &CombatTables,
) -> Option<bool> {
    let local_index = snapshot.local_player()?.value.player.index;
    let observed_hitmarks = snapshot.hitmarks();
    let hitmarks = observed_hitmarks.as_ref().map(|row| &row.value);
    let npcs = snapshot.npcs();
    let players = snapshot.players();
    let npc_attacker = npcs.as_ref().map(|rows| {
        for npc in rows.value.iter() {
            if crate::combat::threats::npc_local_attack_evidence(npc, local_index, hitmarks, tables)
                .is_live()
            {
                return true;
            }
        }
        false
    });
    let player_attacker = players.as_ref().map(|rows| {
        for player in rows.value.iter() {
            if crate::combat::threats::actor_local_attack_evidence(
                &player.actor,
                local_index,
                hitmarks,
                tables,
            )
            .is_live()
            {
                return true;
            }
        }
        false
    });
    if npc_attacker == Some(true) || player_attacker == Some(true) {
        return Some(true);
    }
    (npcs.is_some() && players.is_some() && hitmarks.is_some()).then_some(false)
}

/// The number of items of `id` that the inventory rows hold.
fn held_count(rows: &[api::snapshot::ItemView], id: i32) -> i64 {
    rows.iter()
        .filter(|row| row.def.id == id)
        .map(|row| i64::from(row.count))
        .sum::<i64>()
}

#[derive(Debug, Clone, Copy)]
pub struct CombatReceipt {
    pub report: CombatReport,
    pub target_gone_restarts: u8,
    pub kills: u32,
}

impl FamilyReceipt for CombatReceipt {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Proof that the combat target transformed into its post-combat NPC and its
/// continuation dialogue completed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishReceipt {
    pub npc_type: i32,
    pub npc_name: Arc<str>,
    pub npc_index: usize,
}

impl FamilyReceipt for FinishReceipt {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
/// The pinned R289 NPC rows top out at 700 ticks
/// (`content/scripts/areas/area_desert/configs/desert.npc:65`;
/// `content/scripts/areas/area_varrock/configs/varrock.npc:626`).
/// `NPC_DEL` passes this rate to `World.removeNpc`
/// (`engine/src/engine/script/handlers/NpcOps.ts:93-95`), which scales it down
/// by player count (`engine/src/engine/World.ts:1312-1333,1731-1734`).
/// The combat machine ends a missing-target attempt after three ticks
/// (`combat/machine.rs:1201-1207`), so allow enough non-kill retries to cover
/// one maximum respawn interval. A shorter requested combat budget needs more
/// retries. Zero uses the engine's 1,500-tick default (`combat/machine.rs:271-275`).
const MAX_CONTENT_NPC_RESPAWN_TICKS: u32 = 700;
const TARGET_GONE_TICKS: u32 = 3;
const DEFAULT_COMBAT_BUDGET_TICKS: u32 = 1_500;
/// `until_drop` remains explicitly bounded by its authored `max_kills`;
/// open `loot` + `until` quest-drop farms retry unboundedly in product while
/// keeping real abort, death, and missing-target guards intact.
#[derive(Clone)]
struct FinishConfig {
    npc_type: i32,
    npc_name: Arc<str>,
    original_npc_types: Arc<[i32]>,
    options: DialogueOptions,
    max_ticks: u32,
}
#[derive(Clone)]
struct LootItem {
    id: i32,
    name: Arc<str>,
    qty: u32,
}

#[derive(Clone)]
struct UntilDropConfig {
    item_id: i32,
    max_kills: u32,
    stop: Arc<str>,
}
enum Phase {
    Combat,
    ReturningToStand,
    WalkingOutAfterAbort,
    HoldingAfterAbort,
    EscapingAfterAbortHold,
    Loot,
    FinishWait,
    FinishDialogue,
}

enum Action {
    Combat(ActionHandle<Combat>),
    Walk(ActionHandle<Walk>),
    AbortHold(ActionHandle<AbortHold>),
    Loot(ActionHandle<Reach>),
    Dialogue(ActionHandle<Dialogue>),
}

enum ActionPoll {
    Pending,
    Failed(ActionError),
    Combat(CombatReport),
    Walk(WalkReceipt),
    AbortHold(AbortHoldOutcome),
    Loot(bool),
    Dialogue(DialogueOutcome),
}
struct CombatRun {
    request: Arc<CombatRequest>,
    tables: Arc<CombatTables>,
    cross: Arc<[Arc<str>]>,
    protect: bool,
    until: Option<Arc<dyn PredicatePlan>>,
    win: Option<Arc<dyn PredicatePlan>>,
    loot: Arc<[LootItem]>,
    until_drop: Option<UntilDropConfig>,
    action: Option<Action>,
    phase: Phase,
    loot_index: usize,
    loot_wait_deadline: Option<u64>,
    /// Engaged target's last seen tile, for detecting when the kill's death drop has landed.
    last_target_tile: Option<api::WorldTile>,
    /// `(kill_tile, ground_row_count, ground_item_qty)` captured on entering `Phase::Loot`:
    /// when a fresh drop (or stack merge) lands without our wanted loot, the kill's drop tick
    /// has already settled.
    loot_drop_baseline: Option<(api::WorldTile, usize, i64)>,
    loot_missing_this_kill: bool,
    /// First rebuilt-scene failure tick for the current row. `Some` also
    /// marks its one retake as spent; every row advancement clears it.
    loot_retake_tick: Option<u64>,
    last_report: Option<CombatReport>,
    kills: u32,
    last_outcome: Option<StepOutcome>,
    target_gone_restarts: u8,
    reengage_budget: u32,
    /// Non-kill re-engagements since the last confirmed kill; resets on every kill.
    nonkill_reengagements: u32,
    /// Stand-approach walk failures every fight attempt of this step spent. A
    /// kill-budget end rebegins the fight inside the same step, so the bound
    /// of three spans attempts; the field starts at zero and only the step's
    /// end discards it.
    stand_walk_failures: u8,
    raised_prayers: RaisedPrayers,
    finish: Option<FinishConfig>,
    finish_target_index: Option<usize>,
    finish_ticks_elapsed: u64,
    finish_last_tick: Option<u64>,
    trace_event: Option<StepTraceEvent>,
    /// Destinations tried and the last walk failure of the current abort.
    abort_escape: AbortEscape,
    /// The abort walk's episode: its first tier, then one request for each further tier.
    abort_recovery: WalkRecovery,
    /// The return walk's episode: one fresh plan after a failure, on a later observed tick.
    return_recovery: WalkRecovery,
}

/// Compiles a `combat` step: the plan that starts `CombatRun` for each attempt.
pub(super) fn compile(
    args: CombatArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    Ok(Arc::new(plan::compile_plan(args, cx)?))
}

pub(super) fn compile_end_predicate(
    args: CombatEndArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(CombatEndPredicate { expected: args.end }))
}

struct CombatEndPredicate {
    expected: CombatEndName,
}

impl PredicatePlan for CombatEndPredicate {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let Some(report) = cx
            .outcome
            .and_then(|outcome| outcome.receipt.as_ref())
            .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
            .map(|receipt| receipt.report)
        else {
            return Truth::False;
        };
        if self.expected.matches(report.end) {
            Truth::True
        } else {
            Truth::False
        }
    }
}

impl CombatEndName {
    fn matches(&self, end: CombatEnd) -> bool {
        matches!(
            (self, end),
            (Self::Killed, CombatEnd::Killed)
                | (Self::TargetGone, CombatEnd::TargetGone)
                | (Self::NoTarget, CombatEnd::NoTarget)
                | (Self::Budget, CombatEnd::Budget)
                | (Self::Died, CombatEnd::Died)
                | (Self::Aborted, CombatEnd::Aborted(_))
                | (
                    Self::AbortedUnattackable,
                    CombatEnd::Aborted(AbortReason::Unattackable)
                )
        )
    }
}
