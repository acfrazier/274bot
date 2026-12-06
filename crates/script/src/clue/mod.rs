//! The clue-session machine behind `api.clue.*`, the v1 SolveClue execute
//! family, and Sherlock (ADR 0009, ADR 0016 item 5).
//!
//! One token per session. Membership is only `api::clue_logic::identify_step`
//! over the held page of the current call's posted pages ([`scene::Pages`]);
//! verbs are [`verb_req`]. Phases: gate, reporting, steady, collect.
//!
//! Steady arms: search, coordinate-trio acquire, guarded encounter, duel
//! crossing, unguarded dig, talk, key-keeper hunt. A held casket opens first,
//! and its Open leads to Collecting, whose exit posts `clue solved`,
//! `grind-ready`, then `done`.
//!
//! The machine is surface-neutral: every scene, pack and interface read goes
//! through the borrowed [`scene::Pages`] lens the caller lends it — the
//! compatibility isolate's echo pages over its observed scene
//! (`crates/script-js/src/compat/clue_host.rs`) or the native Sherlock card's
//! observed frame ([`sherlock`]) — and every control field (the op, the
//! token, the generation, `resume`, `duel_crossed`, `combat_driver`) is read
//! from the caller's own small payload. The machine emits its verbs as
//! JSON steps, exactly the wire the two adapters already map.
//!
//! Non-obvious invariants:
//! - A death signal (the shared chat latch, or Sherlock's typed flag) ends the
//!   token before freeze/hold checks; zero hitpoints alone only freeze.
//! - The frozen clock pauses every wait and grace; a thaw shifts the owned
//!   last-seen stamps so a freeze never spends them.
//! - The Entrana stripped list and the abandon latch outlive the token and
//!   the connection-boundary reset; only a fresh instance (`on_stop`) clears
//!   them.
//! - Nothing is cached: every pass reads its pages through the lens.

pub mod acquire;
pub mod combat;
mod dispatch;
pub mod entrana;
pub mod puzzle;
pub mod scene;
pub mod sherlock;
pub mod shop;
pub mod talk;
pub mod verbs;
use dispatch::*;
pub use dispatch::{
    dispatch, next_native, on_hold, on_pause, on_reset, on_resume, on_stop, session_live,
};
mod constants;
use constants::*;
pub use constants::{ClueRecovery, ARRIVE_RADIUS, DUEL_CLUE_ID, DUEL_CLUE_TILE};
mod state;
mod steps;
use state::*;

pub use combat::{Delegation, Outcome};
pub use entrana::BANK_APPROACH_FAILED;
pub use scene::{trail_coord_tile, Pages, Tile};
pub use verbs::verb_req;

use crate::interact::InteractReq;
use acquire::*;
use puzzle::*;
use scene::*;
use talk::*;

use crate::food_policy::food_forms_for;
use crate::hunt::InstantTaskClock;
use api::clue_logic::{identify_step, NONE_HELD};
use api::clue_pack::SHARK_ID;
use api::clue_puzzle::{self, Board, PuzzleRow};
use api::game_data::{
    SelectedGameData, TalkKeyKeeper, TalkKeyKeyRow, TalkKeyTalkRow, TrailMembershipRow,
    TrioGiverRow,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::time::{Duration, Instant};

thread_local! {
    static RUNTIME: RefCell<ClueRuntime> = const { RefCell::new(ClueRuntime::new()) };
}

/// The live session's phase. `Idle` is the only phase without a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// No token.
    Idle,
    /// A held step was identified and the fresh `enabled` read is unanswered.
    Gate,
    /// Enabled: the progress status line is not posted yet.
    Reporting,
    /// The same step stays held; its row's own arm runs.
    Steady,
    /// Trail-end collect after the casket Open: survives `none-held` and
    /// loots one verb per call.
    Collecting,
}

/// Which Rust-owned death observation applies to this caller: Sherlock's
/// typed host signal or compatibility's current decoded-snapshot chat ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeathObservation {
    Compatibility,
    Native(bool),
}

/// The finished collect's exit: `clue solved`, then `grind-ready`, then
/// `done`. The Entrana restore precedes all three. Latched on the live token
/// and dropped on a re-arm, a different held row or an abort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Completion {
    /// The collect is over and the Entrana reclaim is still owed.
    Restoring,
    /// The reclaim is done (or was never owed) and the status has not been
    /// posted yet.
    Solved,
    /// The status went out: `grind-ready` is next, and `done` after it.
    GrindReady,
}

/// The live guarded encounter: the wizard this token spawned, and the kill the
/// fight waits to observe. Token-scoped state, never a cached npc page.
struct Guardian {
    /// Outstanding combat delegation id. `None` while observing a spawn or
    /// after a report.
    delegation: Option<u32>,
    /// The kill was reported: the walk back to the decoded tile and its Dig
    /// replace the fight.
    post_kill: bool,
    /// Set when a cancelled/user-input report clears the delegation. No family
    /// wizard posted for `KILL_GRACE_MS` after this is `guardian-lost`.
    lost_since: Option<Instant>,
}

/// The live key-keeper hunt: the keeper this token Attacked, and the kill the
/// pickup waits behind. Token-scoped, never a cached npc page.
struct Keeper {
    /// Outstanding combat delegation id. `None` while observing a spawn or
    /// after a report.
    delegation: Option<u32>,
    /// The kill was reported: the pickup replaces the hunt.
    post_kill: bool,
}

/// The live puzzle-box attempt: the box this token opened, the move it sent
/// and the frozen counters. Token-scoped, never a cached board.
struct Puzzle {
    /// The selected `{alias}_puzzlebox` item this attempt belongs to.
    id: i32,
    /// A readable board has been observed: the Open landed, and this attempt
    /// never opens again.
    opened: bool,
    /// The one `close-modal` went out. Only the frozen close window is left.
    closing: bool,
    /// Solved-or-attempted latch: nothing is opened or closed again while this
    /// step stays held, and `Steady` falls through to the row's own arms.
    latch: bool,
    /// The board the outstanding click was expected to produce.
    want: Option<Board>,
    /// Landed moves and consecutive refusals, the frozen loop's own counters.
    moved: u32,
    stall: u32,
    /// Last native observed tick that spent a stall allowance; a same-tick
    /// evidence wake does not spend it again.
    last_stall_tick: Option<u64>,
}

impl Puzzle {
    /// A fresh attempt on one box.
    const fn new(id: i32) -> Self {
        Self {
            id,
            opened: false,
            closing: false,
            latch: false,
            want: None,
            moved: 0,
            stall: 0,
            last_stall_tick: None,
        }
    }
}

/// The three coordinate tools of the frozen `nextCoordTool` order: the first
/// one this call's posted pack does not hold is what the intercept acquires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Sextant,
    Watch,
    Chart,
}

impl Tool {
    fn first_missing(held: [bool; 3]) -> Option<Self> {
        [Self::Sextant, Self::Watch, Self::Chart]
            .into_iter()
            .zip(held)
            .find_map(|(tool, has)| (!has).then_some(tool))
    }

    const fn api_name(self) -> &'static str {
        match self {
            Self::Sextant => "sextant",
            Self::Watch => "watch",
            Self::Chart => "chart",
        }
    }
}

/// The live trio-acquire intercept: the tool the pack was short of, the giver
/// this token works, and whether that stop's chat opened. Token-scoped, never a
/// cached page.
struct ClueRuntime {
    clock: InstantTaskClock,
    token: u64,
    phase: Phase,
    /// `lifecycleGeneration` captured at begin; everything else is re-read at
    /// call time.
    generation: u64,
    /// Compatibility's cursor over the decoded chat ring; Sherlock supplies its
    /// own typed authority.
    death: Option<crate::native::death::DeathLatch>,
    /// The membership row this phase belongs to; a different held row re-arms
    /// the gate.
    step_id: i32,
    /// The casket Open dispatched for this step: `Some(hard)` is both the
    /// collect's entry permit and its food policy.
    open: Option<bool>,
    /// `SHARK_ID` plus every id this collect Dropped; a Take never picks that
    /// food back up.
    discarded: Vec<i32>,
    /// The Take awaiting its posted ground row's departure, one call later.
    pending_take: Option<Take>,
    /// The `pack-full-no-food` WARNING is logged: the next call runs the
    /// completion latch.
    full_no_food: bool,
    /// The completion latch; `None` until the collect is over.
    completion: Option<Completion>,
    /// The live guarded encounter; cleared by a different held row or an
    /// abort.
    guardian: Option<Guardian>,
    /// The live puzzle-box attempt; cleared by a different held row or an
    /// abort.
    puzzle: Option<Puzzle>,
    /// The live key-keeper hunt; cleared by the kill, a different held row or
    /// an abort.
    keeper: Option<Keeper>,
    /// The live trio-acquire intercept; cleared by a different held row or an
    /// abort.
    acquire: Option<Acquire>,
    /// Dest of the last walk dispatched; the gate-toll intercept reads it to
    /// tell a live walk from a stale short. Cleared with the token.
    walk_dest: Option<Tile>,
    /// The live gate-toll shop trip; the latch below outlives it so the same
    /// short never shops twice.
    shop: Option<Shop>,
    /// Frozen `gateItemsTried`: shorts already shopped, once per item per
    /// token.
    shopped: Vec<i32>,
    /// The live Entrana strip for this step.
    strip: Option<Strip>,
    /// The live Entrana restore on the collect's exit; the list outlives it,
    /// so a restore that gives up is retried.
    restore: Option<Restore>,
    /// Frozen `strippedGear`: restricted display names taken off and not yet
    /// restored. Outlives the step, trail and token; only an emptied list or a
    /// fresh instance ([`on_stop`]) clears it.
    stripped: Vec<String>,
    /// Frozen `abandonedClueId`: the row left in the pack. Cleared by a
    /// different held id or `retry`, never by abort or reset.
    abandoned: Option<i32>,
    /// Per-session combat delegation ids. Never zero.
    next_delegation: u32,
    /// Cached `npc_names` id for `trail_hard` / `trail_hard2`. `0` unresolved,
    /// negative missing.
    hard_guardian: i32,
    hard2_guardian: i32,
}

impl ClueRuntime {
    const fn new() -> Self {
        Self {
            clock: InstantTaskClock::new(),
            token: 0,
            phase: Phase::Idle,
            generation: 0,
            death: None,
            step_id: 0,
            open: None,
            discarded: Vec::new(),
            pending_take: None,
            full_no_food: false,
            completion: None,
            guardian: None,
            puzzle: None,
            keeper: None,
            acquire: None,
            walk_dest: None,
            shop: None,
            shopped: Vec::new(),
            strip: None,
            restore: None,
            stripped: Vec::new(),
            abandoned: None,
            next_delegation: 0,
            hard_guardian: 0,
            hard2_guardian: 0,
        }
    }

    /// Abort keeps the pause/hold freeze and emits nothing. The frozen
    /// `strippedGear` and `abandonedClueId` are not the token's: this abort and
    /// [`on_reset`] keep them, and only [`on_stop`] clears them.
    fn abort(&mut self) {
        self.token = self.token.wrapping_add(1);
        self.phase = Phase::Idle;
        self.generation = 0;
        self.death = None;
        self.step_id = 0;
        // The walk memory, the live trip and the gate-toll latch are the
        // token's own: a reset, a stop and a second begin all clear them, and
        // nothing else does — not even a different held step, because the
        // frozen `gateItemsTried` is per item per trail and not per step.
        self.walk_dest = None;
        self.shop = None;
        self.shopped.clear();
        self.next_delegation = 0;
        self.clear_step();
    }

    /// Seed compatibility's cursor from the current decoded chat ring so an
    /// old death line cannot end this new clue session.
    fn baseline_compat_death(&mut self, pages: &dyn Pages) {
        self.death = Some(crate::native::death::DeathLatch::default());
        self.observe_compat_death(pages);
    }

    /// Observe the current Rust-owned chat page through the shared latch core,
    /// over the caller's own chat ring. A missing chat page leaves the cursor
    /// unbaselined, like `DeathLatch`.
    fn observe_compat_death(&mut self, pages: &dyn Pages) -> bool {
        let Some(death) = self.death.as_mut() else {
            return false;
        };
        pages.observe_chat_death(death)
    }

    /// A thaw moves the owned last-seen stamps forward by the freeze gap, so no
    /// wait or grace is spent while frozen.
    fn apply_freeze(&mut self, freeze: Freeze) {
        let Freeze { paused, held } = freeze;
        let was = self.clock.frozen();
        let frozen_at = self.clock.frozen_at;
        self.clock.set_freeze(paused, held);
        if was && !self.clock.frozen() {
            if let Some(at) = frozen_at {
                let gap = Instant::now().saturating_duration_since(at);
                self.shift_instants(gap);
            }
        }
    }

    /// Shift the owned stamps a thaw reads durations from, so each grace
    /// measures only unfrozen time.
    fn shift_instants(&mut self, gap: Duration) {
        if let Some(since) = self.guardian.as_mut().and_then(|g| g.lost_since.as_mut()) {
            *since += gap;
        }
    }

    /// Drop the step-scoped state on a re-arm, a leave or an abort.
    /// `stripped` and `abandoned` are session-scoped and stay.
    fn clear_step(&mut self) {
        self.open = None;
        self.clock.deadline = None;
        self.discarded.clear();
        self.pending_take = None;
        self.full_no_food = false;
        self.completion = None;
        self.guardian = None;
        self.puzzle = None;
        self.keeper = None;
        self.acquire = None;
        self.strip = None;
        self.restore = None;
    }

    /// Whether this token survives `none-held`: only the collect arm —
    /// `Collecting`, or a `Steady` step whose casket Open went out.
    fn collects(&self) -> bool {
        self.phase == Phase::Collecting || (self.phase == Phase::Steady && self.open.is_some())
    }

    /// The `hard` capture the Collecting Drop reads: the casket alias'
    /// `contains("_hard_")`, taken at Open.
    fn hard(&self) -> bool {
        self.open.is_some_and(|hard| hard)
    }

    /// Enter the trail-end collect: `arm` the one frozen reward window here
    /// and nowhere else, and start the discarded set at the frozen `SHARK_ID`.
    fn enter_collect(&mut self) {
        if self.phase == Phase::Collecting {
            return;
        }
        self.phase = Phase::Collecting;
        self.clock.arm(COLLECT_WAIT_MS);
        self.discarded.clear();
        self.discarded.push(SHARK_ID);
    }

    fn aborted(&mut self, reason: &str) -> Value {
        self.abort();
        json!({ "kind": "aborted", "token": self.token, "reason": reason })
    }

    fn emit(&self, kind: &str) -> Value {
        json!({ "kind": kind, "token": self.token })
    }

    /// One terminal kind the token dies on — `dead`, `guardian-lost` and the
    /// `done` a finished collect ends on. The latch is the abort: the next call
    /// with that token is `stale` and the next begin is a fresh session.
    fn ended(&mut self, kind: &str) -> Value {
        self.abort();
        self.emit(kind)
    }

    /// A fresh chat-death signal from compatibility's shared Rust latch or
    /// Sherlock's typed native authority kills the token.
    fn dead(&mut self) -> Value {
        self.ended(DEAD)
    }

    /// One completion step per call: `clue solved`, `grind-ready`, then `done`.
    /// The Entrana restore runs first, so a listed name blocks all three.
    fn finish(&mut self, selected: Option<&SelectedGameData>, pages: &dyn Pages) -> Value {
        // The latch arms on the first call; a reclaim still owed starts
        // Restoring.
        if self.completion.is_none() {
            self.completion = Some(Completion::Restoring);
        }
        // The reclaim precedes all three completion kinds.
        if let Some(step) = self.restore(selected, pages) {
            return step;
        }
        match self.completion {
            Some(Completion::Restoring) => {
                self.completion = Some(Completion::Solved);
                json!({
                    "kind": "callback.setStatus",
                    "token": self.token,
                    "message": CLUE_SOLVED,
                })
            }
            Some(Completion::Solved) => {
                self.completion = Some(Completion::GrindReady);
                self.emit(GRIND_READY)
            }
            // `GrindReady` — and any state the latch somehow is not — ends the
            // session.
            _ => self.ended(DONE),
        }
    }

    /// Frozen `retry`: clears only the abandon latch; the token and
    /// `strippedGear` stay.
    fn retry(&mut self) -> Value {
        self.abandoned = None;
        json!({ "kind": "retry", "token": self.token })
    }

    /// The abandon latch read: `true` while the same id is still held; any
    /// other id (or none) clears it.
    fn abandon_seen(&mut self, id: Option<i32>) -> bool {
        if id.is_some() && id == self.abandoned {
            return true;
        }
        self.abandoned = None;
        false
    }

    /// Frozen `abandon`: leaves the row in the pack, latches it, and ends the
    /// token. Not a production trigger; no adapter calls this seat.
    fn abandoned(&mut self) -> Value {
        self.abandoned = Some(self.step_id);
        self.ended(ABANDON)
    }

    fn begin(
        &mut self,
        selected: Option<&SelectedGameData>,
        input: &Value,
        pages: &dyn Pages,
    ) -> Value {
        // A second begin aborts the live token and emits nothing for it.
        self.abort();
        let row = match identify(selected, pages) {
            Ok(row) => row,
            // A lone challenge scroll joins its parent talk step.
            Err(NONE_HELD) => match challenge_step(selected, pages) {
                Some(parent) => parent,
                None => {
                    self.abandon_seen(None);
                    return self.aborted(NONE_HELD);
                }
            },
            Err(reason) => {
                self.abandon_seen(None);
                return self.aborted(reason);
            }
        };
        if self.abandon_seen(Some(row.id)) {
            // The abandoned row is still held: refuse the begin.
            return self.aborted(ABANDONED);
        }
        if row.access.as_deref() == Some(CONSTRAINED) && row.id != DUEL_CLUE_ID {
            return self.aborted(CONSTRAINED);
        }
        self.token = self.token.wrapping_add(1);
        self.phase = Phase::Gate;
        // Captured at begin; an omitted generation is not a mismatch.
        self.generation = input.get("generation").and_then(Value::as_u64).unwrap_or(0);
        self.step_id = row.id;
        self.baseline_compat_death(pages);
        json!({ "kind": "token", "token": self.token })
    }

    fn next(
        &mut self,
        selected: Option<&SelectedGameData>,
        input: &Value,
        pages: &dyn Pages,
        death: DeathObservation,
        observed_tick: Option<u64>,
        combat: Option<&Outcome>,
    ) -> Value {
        if let Some(refusal) = self.token_refusal(input) {
            return refusal;
        }
        if let Some(refusal) = self.world_refusal(selected, pages, death) {
            return refusal;
        }
        // One identify per call. `none-held` survives only on the collect arm;
        // a lone challenge scroll joins its parent talk step.
        let row = match self.identify_row(selected, pages) {
            Ok(row) => row,
            Err(reason) => return self.aborted(reason),
        };
        // Only clears here: the abandon terminal kills its own token.
        self.abandon_seen(row.map(|row| row.id));
        let Some(row) = row else {
            self.enter_collect();
            return self.collect(selected, pages);
        };
        if let Some(refusal) = self.row_refusal(row) {
            return refusal;
        }
        self.phase_step(row, input, selected, pages, observed_tick, combat)
    }

    /// A call that names another token, or a dead generation, is refused.
    fn token_refusal(&mut self, input: &Value) -> Option<Value> {
        let Some(token) = input.get("token").and_then(Value::as_u64) else {
            return Some(self.aborted(STALE));
        };
        if token != self.token || self.phase == Phase::Idle {
            return Some(self.aborted(STALE));
        }
        if let Some(generation) = input.get("generation").and_then(Value::as_u64) {
            if generation != self.generation {
                // The dead token hears of a silent abort through this error.
                return Some(self.aborted(ABORTED));
            }
        }
        None
    }

    /// The frame's world refusals before any identify: a death, a freeze, a
    /// hold, zero hitpoints, and a latched completion.
    fn world_refusal(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
        death: DeathObservation,
    ) -> Option<Value> {
        let died = match death {
            DeathObservation::Compatibility => self.observe_compat_death(pages),
            DeathObservation::Native(observed) => observed,
        };
        if died {
            // A new death line is terminal before freeze and hold, even after
            // hitpoints recover.
            return Some(self.dead());
        }
        if self.clock.frozen() {
            // Frozen: no callback, no verb, no burn; `resume` stays unconsumed.
            return Some(self.emit("wait"));
        }
        if pages.hold() {
            // Cooperative interrupt: the token lives, not trail completion.
            return Some(self.emit("yield"));
        }
        if pages.hitpoints_zero() {
            return Some(self.emit("wait"));
        }
        if self.completion.is_some() {
            // The latched collect exits before any identify.
            return Some(self.finish(selected, pages));
        }
        None
    }

    /// The step this call identifies: `None` when only the collect remains. A
    /// lone challenge scroll joins its parent talk step.
    fn identify_row<'a>(
        &self,
        selected: Option<&'a SelectedGameData>,
        pages: &dyn Pages,
    ) -> Result<Option<&'a TrailMembershipRow>, &'static str> {
        match identify(selected, pages) {
            Ok(row) => Ok(Some(row)),
            Err(NONE_HELD) if self.collects() => Ok(None),
            Err(NONE_HELD) => match challenge_step(selected, pages) {
                Some(parent) => Ok(Some(parent)),
                None => Err(NONE_HELD),
            },
            Err(reason) => Err(reason),
        }
    }

    /// A row this arm may not run, or a different step, which re-arms its gate.
    fn row_refusal(&mut self, row: &TrailMembershipRow) -> Option<Value> {
        if row.access.as_deref() == Some(CONSTRAINED) && row.id != DUEL_CLUE_ID {
            return Some(self.aborted(CONSTRAINED));
        }
        if self.step_id != row.id {
            // A different step re-arms; a carried `resume` does not answer it.
            self.clear_step();
            self.step_id = row.id;
            self.phase = Phase::Gate;
            return Some(self.emit("callback.enabled"));
        }
        None
    }

    /// The per-phase step of an identified row.
    fn phase_step(
        &mut self,
        row: &TrailMembershipRow,
        input: &Value,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
        observed_tick: Option<u64>,
        combat: Option<&Outcome>,
    ) -> Value {
        match self.phase {
            Phase::Idle => self.aborted(STALE),
            Phase::Gate => self.gate_phase(row, input),
            Phase::Reporting => {
                self.phase = Phase::Steady;
                json!({
                    "kind": "callback.setStatus",
                    "token": self.token,
                    "message": status(row),
                })
            }
            Phase::Steady => self.steady_phase(row, input, selected, pages, observed_tick, combat),
            Phase::Collecting => {
                // A step is still held: skip the collect and re-arm its gate.
                self.clear_step();
                self.phase = Phase::Gate;
                self.step_id = row.id;
                self.emit("callback.enabled")
            }
        }
    }

    /// The gate: a `resume` answer starts the progress report, a false one idles.
    fn gate_phase(&mut self, row: &TrailMembershipRow, input: &Value) -> Value {
        match input.get("resume").and_then(Value::as_bool) {
            // False idles with the token live; the next gate re-reads.
            Some(false) => self.emit("wait"),
            Some(true) => {
                self.phase = Phase::Reporting;
                json!({
                    "kind": "callback.log",
                    "token": self.token,
                    "message": progress(row),
                })
            }
            None => self.emit("callback.enabled"),
        }
    }

    /// The steady step: the toll shop, the open chat, the casket, the puzzle box,
    /// and the step's own arms.
    fn steady_phase(
        &mut self,
        row: &TrailMembershipRow,
        input: &Value,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
        observed_tick: Option<u64>,
        combat: Option<&Outcome>,
    ) -> Value {
        // A live walk blocked by an unlatched, unheld short shops;
        // otherwise this falls through.
        if let Some(step) = self.toll(selected, pages) {
            return step;
        }
        // Frozen drainChat: continue a plain posted chat before any
        // Open or step verb.
        if !count_open(pages) && continue_posted(pages) && !options_posted(pages) {
            return self.emit(CONTINUE);
        }
        match casket_name(selected, row) {
            // The held casket opens by display name; this is also where
            // the `hard` marker is captured from the alias.
            Some(name) => {
                self.open = Some(row.alias.contains(HARD_MARKER));
                json!({
                    "kind": "held",
                    "token": self.token,
                    "name": name,
                    "action": OPEN,
                })
            }
            // Otherwise: this row's own arms.
            None => match puzzle_box(selected, row) {
                // The row's own box while this step's latch is unset; a
                // latched step falls through to the arms below.
                Some((id, name)) if self.puzzle_arm(id, pages) => {
                    self.puzzle(id, name, pages, selected, observed_tick)
                }
                _ => self.steady(row, input, pages, selected, combat),
            },
        }
    }
}

thread_local! {
    /// Frozen `teleportsEnabled`; true until `setTeleports` says otherwise.
    static TRAIL_TELEPORTS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// The freeze a host pause or hold carries: whether the run is paused, and
/// whether a hold is in effect.
#[derive(Clone, Copy)]
struct Freeze {
    paused: bool,
    held: bool,
}
