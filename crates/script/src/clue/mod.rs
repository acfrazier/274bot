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
pub mod entrana;
pub mod puzzle;
pub mod scene;
pub mod sherlock;
pub mod shop;
pub mod talk;
pub mod verbs;

pub use combat::{Delegation, Outcome};
pub use entrana::BANK_APPROACH_FAILED;
pub use scene::{trail_coord_tile, Pages, Tile};
pub use verbs::verb_req;

use crate::interact::InteractReq;
use acquire::*;
use puzzle::*;
use scene::*;
use std::ops::ControlFlow;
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

/// Shared radius for clue destination walks and posted loc approach facts.
pub const ARRIVE_RADIUS: i32 = 1;

/// Frozen `DUEL_CLUE_ID` (`duelTravel.ts:11`): the packed constrained clue
/// whose trail crosses the Duel Arena.
pub const DUEL_CLUE_ID: i32 = 3554;

/// Frozen `DUEL_CLUE_TILE` (`duelTravel.ts:12`): the tile that clue's dig
/// lands on, past the crossing.
pub const DUEL_CLUE_TILE: Tile = Tile {
    x: 3374,
    z: 3250,
    level: 0,
};

/// Native clue recovery identity, available without an isolate.
///
/// Slot-retained clue debt. M-297 installs stripped gear and the abandon latch
/// during the atomic host/Load clue cutover; this has no action tokens.
#[derive(Default)]
pub struct ClueRecovery {
    _private: (),
}

/// No selected pin. The same public token the landed V8 held-step wrapper
/// publishes: the machine refuses with it rather than calling a page empty.
const MISSING_SELECTED_DATA: &str = "missing-selected-data";

/// The token is not this machine's live one.
const STALE: &str = "stale";

/// The live session was aborted out from under the token by the generation
/// bump (reset / stop). The token is dead and nothing is emitted for it.
const ABORTED: &str = "aborted";

/// The exact completion status a finished collect posts. This machine's own
/// seat; adapters forward it and never remap another kind onto it.
const CLUE_SOLVED: &str = "clue solved";

/// Continue kind between the solved status and `done`: the sibling grind may
/// take the next tick. No verb rides it and the token stays live.
const GRIND_READY: &str = "grind-ready";

/// The finished collect's own end: the token dies with it, so a later run with
/// that token is `stale`. Never a hunt `status: "done"` — it is this machine's
/// own `kind`.
const DONE: &str = "done";

/// A fresh death-chat observation from the shared Rust latch kills the token.
/// Compatibility and native authority both precede freeze/hold; posted hitpoints
/// are not death authority.
const DEAD: &str = "dead";

/// An arrived dig with no posted Spade: a named wait-class. The token stays
/// live and nothing is fetched.
const SUPPLIES_NEEDED: &str = "supplies-needed";

/// The owned wizard left the page outside the grace without a health-0 kill:
/// the encounter is lost and the token dies with it.
const GUARDIAN_LOST: &str = "guardian-lost";

/// Frozen `REWARD_WAIT_MS`: window for the reward interface and first loot
/// row after the Open. Freeze pauses it.
const COLLECT_WAIT_MS: u64 = 2_000;

/// Frozen `_hard_` casket marker, captured from the alias while the row is
/// still held.
const HARD_MARKER: &str = "_hard_";

/// The frozen `collectReward` ground action: the posted op a ground row must
/// list before its Take is dispatched.
const TAKE: &str = "Take";

/// The frozen `collectReward` pack-full action: one Dropped food row frees the
/// slot the next Take needs.
const DROP: &str = "Drop";

/// Frozen `Guardian.ts` spawn radius: a posted npc farther than this many
/// tiles from `here` is not this Dig's spawn.
const GUARDIAN_RADIUS: i32 = 12;

/// Frozen `PuzzleBox.OPEN_WAIT_MS`: time the held box's Open has to post a
/// readable board.
const OPEN_WAIT_MS: u64 = 5_000;

/// Frozen `PuzzleBox.MOVE_SETTLE_MS`: time one `puzzle-move` has to land.
const MOVE_SETTLE_MS: u64 = 2_000;

/// Frozen `PuzzleBox.CLOSE_WAIT_MS`: time the single close waits for the board
/// to go.
const CLOSE_WAIT_MS: u64 = 3_000;

/// Frozen `PuzzleBox.STALL_LIMIT`: refused clicks and unlanded settles before
/// the attempt gives up.
const STALL_LIMIT: u32 = 8;

/// The frozen `PuzzleBox.MAX_MOVES`: the landed moves one attempt may spend.
const MAX_MOVES: u32 = 600;

/// Frozen `KILL_GRACE_MS`: an owned index may leave the page inside this
/// window and still be this token's kill. Read against the owned wizard's
/// last-seen, which a thaw shifts so a freeze never spends it.
const KILL_GRACE_MS: u64 = 6_000;

/// The frozen npc action the wizard is Attacked with, matched on the posted
/// action strings the way the landed loc picker matches its own.
const ATTACK: &str = "Attack";

/// The `talk_key.keys` matcher kind carrying a packed npc id; `category` and
/// bare `name` rows stay idle.
const KEEPER_TYPE: &str = "type";

/// Posted `target_kind` of `2` marks a player row.
const PLAYER_KIND: i32 = 2;

/// Selected `trail_sextant` param: `yes` marks the rows that need the
/// coordinate trio. Read on the identified row alone.
const TRAIL_SEXTANT: &str = "trail_sextant";

/// The selected param value that reads as "this row needs the coordinate
/// tools". No other value is one, and a row that posted none is not.
const SEXTANT_YES: &str = "yes";

/// The three selected item aliases of the trio, in frozen `nextCoordTool`
/// order.
const TRIO_ITEMS: [&str; 3] = ["trail_sextant", "trail_watch", "trail_chart"];

/// The three selected giver aliases of `trio_givers`, in frozen
/// `nextCoordTool` order per tool.
const OBSERVATORY_PROFESSOR: &str = "observatory_professor";
const MURPHY: &str = "murphy";
const BROTHER_KOJO: &str = "brother_kojo";

/// The two closed-handler professor options, ASCII-folded against posted
/// `chat_options`; a list with no such row waits.
const PROFESSOR_OPTIONS: [&str; 2] = [
    "Talk about Treasure Trails.",
    "I've lost my navigation chart.",
];

/// Clue-local chat verbs: `continue` carries nothing, and `answer` carries the
/// posted option's 1-based slot.
const CONTINUE: &str = "continue";
const ANSWER: &str = "answer";

/// Frozen `food.js` option keys fed to `food_policy::food_forms_for`; only the
/// returned forms are compared to posted names.
const FOOD_OPTION_KEYS: [&str; 25] = [
    "Shark",
    "Lobster",
    "Swordfish",
    "Tuna",
    "Salmon",
    "Trout",
    "Pike",
    "Bass",
    "Herring",
    "Sardine",
    "Anchovies",
    "Shrimps",
    "Cooked meat",
    "Cooked chicken",
    "Bread",
    "Stew",
    "Cake",
    "Chocolate cake",
    "Plain pizza",
    "Meat pizza",
    "Anchovy pizza",
    "Pineapple pizza",
    "Redberry pie",
    "Meat pie",
    "Apple pie",
];

/// The identified row's role for the held casket item. Membership is the
/// landed identify's; this only reads the role it returned.
const CASKET_ROLE: &str = "casket";

/// The frozen casket arm's action. The held step's other half is the selected
/// item display name, so the host resolves the item by name.
const OPEN: &str = "Open";

/// The frozen `talk_op` prefix: the landed `reach.rs` / `dialog.rs` rule reads
/// the **first** posted action whose first four characters are `talk`, ignoring
/// ASCII case, and emits that posted string — `Talk-to` when the page lists it,
/// `Talk` otherwise. The dash is not part of the rule.
const TALK_PREFIX: &str = "talk";

/// The frozen `_challenge` suffix the selected `challenge_answers` aliases
/// carry beside their parent clue's alias: `path_join` strips it onto the
/// parent talk step, and the scroll id itself is never a step.
const CHALLENGE_SUFFIX: &str = "_challenge";

/// The frozen `SPADE_NAME = 'Spade'`: the Dig verb's item identity. The host
/// resolves the first inventory row with this display name, so this is the
/// selected-verified display and never the membership alias, never an item id
/// and never a scan of the item table.
const SPADE_NAME: &str = "Spade";

/// The frozen `'dig'` arm's action: the held step's other half beside the
/// Spade display name.
const DIG: &str = "Dig";

/// The selected Shantay-pass alias; its own selected id is the only short this
/// arm shops for.
const SHANTAY_PASS: &str = "shantay_pass";

/// The toll keeper's packed type, fallback name, action and unique spawn. The
/// frozen `(3304, 3122, 0)` stand is off by one in z and is not ported.
const SHANTAY_NPC_ID: i32 = 836;
const SHANTAY_NAME: &str = "Shantay";
const TRADE: &str = "Trade";
const SHANTAY_X: i32 = 3304;
const SHANTAY_Z: i32 = 3123;
const SHANTAY_LEVEL: i32 = 0;

/// The one shop op: one chunk of the short's stock.
const BUY: &str = "buy";

/// The named wait-class for a trip that did not land the short; the token
/// lives.
const NO_SHOP: &str = "no-shop";

/// Per-step observation window for one shop step; a frozen session never
/// spends it.
const SHOP_WAIT_MS: u64 = 2_000;

/// Frozen `abandon`: the clue is left in the pack. Not triggered in
/// production.
const ABANDON: &str = "abandon";

/// Begin refusal for the row left in the pack; a different held row or
/// `retry` clears it.
const ABANDONED: &str = "abandoned";

/// The wrapper writes page numbers as JSON integers.
pub(super) fn i32_of(value: &Value) -> Option<i32> {
    i32::try_from(value.as_i64()?).ok()
}

/// One posted integer field of a machine verb or a control payload — the
/// combat verb's stand tile, and the payload's own `self_slot`-shaped fields.
/// A missing, null or non-integer field is `None`: the machine never rounds a
/// posted value into the number it wants.
pub(super) fn posted_i32(row: &Value, key: &str) -> Option<i32> {
    row.get(key).and_then(i32_of)
}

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Acquire {
    /// The first missing tool when this stop was entered; a later missing tool
    /// rebases the state.
    tool: Tool,
    /// Which giver of that tool's chain this token works. Past the chain end it
    /// stays on the last giver.
    stop: usize,
    /// This stop's chat has been posted open; a later closed post advances the
    /// chain.
    open: bool,
}

/// The ground row a Collecting call dispatched a Take for: the posted id that
/// tells the row apart, and the name its `took '…' from the casket` line
/// reports.
struct Take {
    id: i32,
    name: String,
}

/// One Entrana bank approach: a walk, the last approach stand, and at most one
/// in-flight booth open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct BankApproach {
    /// The approach starts once.
    pub(super) started: bool,
    /// The last approach stand sent; an unchanged destination waits.
    pub(super) approach_dest: Option<Tile>,
    /// The booth open stays latched through unchanged closed-bank evidence.
    /// After success and an observed close, restore may start another claim cycle.
    pub(super) open_issued: bool,
    /// The interface was observed open on this bank cycle: a strip closes it
    /// after deposits, and a restore Wear can close it on the same interaction.
    pub(super) opened: bool,
}

/// The strip's live state on one step; the listed names it writes outlive it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Strip {
    pub(super) bank: BankApproach,
    /// The unequip and deposit passes are done for this step: the row's own
    /// arms run and this arm never re-enters for it.
    pub(super) settled: bool,
}

/// The restore's live state on the collect's exit; the list is the latch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Restore {
    pub(super) bank: BankApproach,
    /// The claim in flight: one at a time.
    pub(super) sent: Option<String>,
    /// Names already claimed on this attempt; a failed claim is not repeated
    /// within it.
    pub(super) tried: Vec<String>,
    /// The make-room deposit in flight.
    pub(super) room_sent: Option<String>,
    /// Rows already tried for make-room; a refused bank ends the attempt.
    pub(super) room_tried: Vec<String>,
}

/// The live gate-toll shop trip: the short, the intercepted walk's dest, and
/// how far the trip got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shop {
    /// The selected short's own item id, joined from the alias.
    pub(super) id: i32,
    /// The intercepted walk's dest, walked back on exit so the row's own arm
    /// resumes.
    pub(super) dest: Tile,
    pub(super) step: ShopStep,
    /// The short did not land: the trip's exit owes the named `no-shop`. Set
    /// when a step's window ends without its own observation, and cleared once
    /// that kind has gone out.
    pub(super) failed: bool,
    /// The one interface close went out. The close is dispatched once per trip
    /// and never again, however long the posted interface takes to go.
    pub(super) closed: bool,
}

/// The frozen `ensureGateItems` order; each step is observed before the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ShopStep {
    /// Walking to the selected Shantay spawn.
    Stand,
    /// At the spawn: picked the keeper and sent the `Trade`.
    Trade,
    /// The posted interface is up: sent the buy click for one chunk of the
    /// short's own posted stock row.
    Buy,
    /// The trip is over: close, then `no-shop` if the short did not land, then
    /// walk back to the intercepted dest, one per call.
    Exit,
}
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
    fn apply_freeze(&mut self, paused: bool, held: bool) {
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
        let Some(token) = input.get("token").and_then(Value::as_u64) else {
            return self.aborted(STALE);
        };
        if token != self.token || self.phase == Phase::Idle {
            return self.aborted(STALE);
        }
        if let Some(generation) = input.get("generation").and_then(Value::as_u64) {
            if generation != self.generation {
                // The dead token hears of a silent abort through this error.
                return self.aborted(ABORTED);
            }
        }
        let died = match death {
            DeathObservation::Compatibility => self.observe_compat_death(pages),
            DeathObservation::Native(observed) => observed,
        };
        if died {
            // A new death line is terminal before freeze and hold, even after
            // hitpoints recover.
            return self.dead();
        }
        if self.clock.frozen() {
            // Frozen: no callback, no verb, no burn; `resume` stays unconsumed.
            return self.emit("wait");
        }
        if pages.hold() {
            // Cooperative interrupt: the token lives, not trail completion.
            return self.emit("yield");
        }
        if pages.hitpoints_zero() {
            return self.emit("wait");
        }
        if self.completion.is_some() {
            // The latched collect exits before any identify.
            return self.finish(selected, pages);
        }
        // One identify per call. `none-held` survives only on the collect arm;
        // a lone challenge scroll joins its parent talk step.
        let row = match identify(selected, pages) {
            Ok(row) => Some(row),
            Err(NONE_HELD) if self.collects() => None,
            Err(NONE_HELD) => match challenge_step(selected, pages) {
                Some(parent) => Some(parent),
                None => return self.aborted(NONE_HELD),
            },
            Err(reason) => return self.aborted(reason),
        };
        // Only clears here: the abandon terminal kills its own token.
        self.abandon_seen(row.as_ref().map(|row| row.id));
        let Some(row) = row else {
            self.enter_collect();
            return self.collect(selected, pages);
        };
        if row.access.as_deref() == Some(CONSTRAINED) && row.id != DUEL_CLUE_ID {
            return self.aborted(CONSTRAINED);
        }
        if self.step_id != row.id {
            // A different step re-arms; a carried `resume` does not answer it.
            self.clear_step();
            self.step_id = row.id;
            self.phase = Phase::Gate;
            return self.emit("callback.enabled");
        }
        match self.phase {
            Phase::Idle => self.aborted(STALE),
            Phase::Gate => match input.get("resume").and_then(Value::as_bool) {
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
            },
            Phase::Reporting => {
                self.phase = Phase::Steady;
                json!({
                    "kind": "callback.setStatus",
                    "token": self.token,
                    "message": status(row),
                })
            }
            Phase::Steady => {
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
            Phase::Collecting => {
                // A step is still held: skip the collect and re-arm its gate.
                self.clear_step();
                self.phase = Phase::Gate;
                self.step_id = row.id;
                self.emit("callback.enabled")
            }
        }
    }

    /// The non-casket `Steady` arms in code order: search, trio acquire,
    /// guarded encounter, duel crossing, dig, talk, key-keeper hunt. A latched
    /// puzzle step falls through to its talk arm here.
    fn steady(
        &mut self,
        row: &TrailMembershipRow,
        input: &Value,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
        combat: Option<&Outcome>,
    ) -> Value {
        if row.id == DUEL_CLUE_ID
            && input.get("duel_crossed").and_then(Value::as_bool) != Some(true)
        {
            return json!({
                "kind": "duel-travel",
                "x": DUEL_CLUE_TILE.x,
                "z": DUEL_CLUE_TILE.z,
                "level": DUEL_CLUE_TILE.level,
                "radius": ARRIVE_RADIUS,
            });
        }
        // The Entrana strip precedes every `Steady` arm and the walk this row
        // would otherwise make. Its selected coordinate chooses the box row;
        // the selected item categories choose the restricted inventory and
        // worn rows before search, dig, talk, or walking.
        if let Some(step) = self.strip(row, pages, selected) {
            return step;
        }
        if search_tile(row).is_some() {
            return self.search(row, pages);
        }
        if needs_trio(row) {
            if let Some((givers, tool)) = trio_plan(selected, pages) {
                return self.acquire(&givers, tool, pages);
            }
        }
        if let Some(tile) = guarded_tile(row) {
            return self.guarded(row, tile, input, pages, selected, combat);
        }
        if row.id == DUEL_CLUE_ID {
            return self.dig(DUEL_CLUE_TILE, pages);
        }
        if let Some(tile) = dig_tile(row) {
            return self.dig(tile, pages);
        }
        if let Some(talk) = talk_step(selected, row.id) {
            return self.talk(talk, pages, selected);
        }
        self.keys(row, input, pages, selected, combat)
    }

    /// Search membership: walk to the decoded tile, then dispatch the picker
    /// from this pass's posted scene.
    fn search(&mut self, row: &TrailMembershipRow, pages: &dyn Pages) -> Value {
        let Some(tile) = search_tile(row) else {
            // Not a search membership.
            return self.emit("wait");
        };
        let Some(here) = pages.here() else {
            // No posted tile: no arrival claim, so wait.
            return self.emit("wait");
        };
        let pick = pick_loc(pages, tile);
        if let Some(pick) = pick
            .as_ref()
            .filter(|pick| pick.can_operate_here == Some(false))
        {
            return self.walk(pick.tile, Some(pick.id));
        }
        if !pick
            .as_ref()
            .is_some_and(|pick| pick.can_operate_here == Some(true))
            && (here.level != tile.level || chebyshev(here, tile) > i64::from(ARRIVE_RADIUS))
        {
            return self.walk(tile, None);
        }
        match pick {
            Some(pick) => json!({
                "kind": "loc",
                "token": self.token,
                "x": pick.tile.x,
                "z": pick.tile.z,
                "level": pick.tile.level,
                "action": pick.action,
                // The posted scene id the host matches; a stale one is refused.
                "id": pick.id,
            }),
            // Nothing to search yet: wait, keep the token, re-pick next call.
            None => self.emit("wait"),
        }
    }

    /// Dig membership: walk to the decoded tile, then Dig with the held Spade.
    /// Arrived without a posted Spade is `supplies-needed`, token live.
    fn dig(&mut self, tile: Tile, pages: &dyn Pages) -> Value {
        match arrival(tile, pages) {
            Arrival::Unknown => self.emit("wait"),
            Arrival::Walking => self.walk(tile, None),
            Arrival::Arrived if spade_posted(pages) => self.dig_verb(),
            Arrival::Arrived => self.emit(SUPPLIES_NEEDED),
        }
    }

    /// The shared arrival walk; native Sherlock may attach a loc id to route
    /// to a legal stand.
    fn walk(&mut self, tile: Tile, loc_id: Option<i32>) -> Value {
        self.walk_dest = Some(tile);
        let mut step = json!({
            "kind": "walk-near",
            "token": self.token,
            "x": tile.x,
            "z": tile.z,
            "level": tile.level,
            "radius": ARRIVE_RADIUS,
        });
        if let Some(loc_id) = loc_id {
            step["loc_id"] = json!(loc_id);
        }
        step
    }

    /// The landed held Dig: the selected Spade display the host resolves by
    /// first name match, and the frozen action, with no row id and no tile.
    fn dig_verb(&self) -> Value {
        json!({
            "kind": "held",
            "token": self.token,
            "name": SPADE_NAME,
            "action": DIG,
        })
    }

    /// The posted-npc verb: posted name, action and scene index; no row id,
    /// alias or tile.
    fn npc_verb(&self, pick: &TalkPick<'_>) -> Value {
        json!({
            "kind": "npc",
            "token": self.token,
            "name": pick.name,
            "action": pick.action,
            "index": pick.index,
        })
    }

    /// One Collecting tick: one loot verb per call. Precedence: logged finish,
    /// settled Take, main modal close, same-tile Take, then pack-full Drop.
    fn collect(&mut self, selected: Option<&SelectedGameData>, pages: &dyn Pages) -> Value {
        if self.full_no_food {
            // The warning was the last word: run the completion exit.
            return self.finish(selected, pages);
        }
        if let Some(take) = self.settled_take(pages) {
            return json!({
                "kind": "callback.log",
                "token": self.token,
                "message": took_line(&take),
            });
        }
        // An open main modal (-1 or absent means closed) is closed.
        if pages.main_modal_id().is_some_and(|id| id != -1) {
            return self.emit("close-modal");
        }
        let Some(here) = pages.here() else {
            // No posted tile: nothing to take this call.
            return self.empty(selected, pages);
        };
        let Some(drop) = pick_ground(pages, here, &self.discarded) else {
            return self.empty(selected, pages);
        };
        // A page that posted no `inv_size` waits; the client's 28 is not
        // invented.
        let Some(size) = pages.inv_size() else {
            return self.emit("wait");
        };
        if occupied(pages) < i64::from(size) {
            return self.take(&drop);
        }
        let Some((id, name)) = drop_row(selected, pages, self.hard()) else {
            // Frozen pack-full warning; the next call finishes.
            self.full_no_food = true;
            return json!({
                "kind": "callback.log",
                "token": self.token,
                "message": pack_full_warning(drop.name, self.hard()),
            });
        };
        // One Drop per call; the id joins `discarded`.
        self.discarded.push(id);
        json!({
            "kind": "held",
            "token": self.token,
            "name": name,
            "action": DROP,
        })
    }

    /// Nothing to close or take: wait out the reward window, then finish.
    fn empty(&mut self, selected: Option<&SelectedGameData>, pages: &dyn Pages) -> Value {
        if self.clock.bound_reached() {
            return self.finish(selected, pages);
        }
        self.emit("wait")
    }

    /// The dispatched Take, once its ground row leaves; a posted row is not
    /// settled.
    fn settled_take(&mut self, pages: &dyn Pages) -> Option<String> {
        let take = self.pending_take.take()?;
        if ground_posted(pages, take.id) {
            self.pending_take = Some(take);
            return None;
        }
        Some(take.name)
    }

    /// Dispatch the Take and remember it; the next page says whether it left.
    fn take(&mut self, row: &Ground<'_>) -> Value {
        self.pending_take = Some(Take {
            id: row.id,
            name: row.name.to_string(),
        });
        json!({
            "kind": "obj",
            "token": self.token,
            "x": row.tile.x,
            "z": row.tile.z,
            "level": row.tile.level,
            "id": row.id,
            "name": row.name,
            "action": TAKE,
        })
    }
}

/// The casket's held-item display name, or `None` when not a casket. The host
/// resolves `held` by first name match, so no item id is emitted.
fn casket_name<'a>(
    selected: Option<&'a SelectedGameData>,
    row: &TrailMembershipRow,
) -> Option<&'a str> {
    if row.role != CASKET_ROLE {
        return None;
    }
    let name = selected?.item_by_id(row.id)?.name.as_deref()?;
    (!name.is_empty()).then_some(name)
}

/// Progress line: landed role, alias and id only.
fn progress(row: &TrailMembershipRow) -> String {
    format!("clue step held: {} {} [{}]", row.role, row.alias, row.id)
}

/// Status line: the landed alias only.
fn status(row: &TrailMembershipRow) -> String {
    format!("clue: {}", row.alias)
}

/// Frozen `paintClueProgress` rows: phase and last walk dest only.
fn paint_rows(rt: &ClueRuntime) -> Value {
    if matches!(rt.phase, Phase::Idle) {
        return Value::Array(Vec::new());
    }
    let mut rows = vec![json!({ "text": format!("clue: {}", phase_name(&rt.phase)) })];
    if let Some(dest) = rt.walk_dest {
        rows.push(json!({
            "text": format!("walk dest ({},{},{})", dest.x, dest.z, dest.level)
        }));
    }
    Value::Array(rows)
}

fn phase_name(phase: &Phase) -> &'static str {
    match phase {
        Phase::Idle => "idle",
        Phase::Gate => "gate",
        Phase::Reporting => "reporting",
        Phase::Steady => "steady",
        Phase::Collecting => "collecting",
    }
}

/// Selected display forms for every frozen food key, deduplicated; only these
/// are compared to posted names.
fn droppable_forms(selected: Option<&SelectedGameData>) -> Vec<String> {
    let mut forms: Vec<String> = Vec::new();
    for key in FOOD_OPTION_KEYS {
        for form in food_forms_for(selected, key) {
            if !forms.iter().any(|seen| seen.eq_ignore_ascii_case(&form)) {
                forms.push(form);
            }
        }
    }
    forms
}

/// Frozen pack-full pick: `hard` takes `SHARK_ID`, else the first row the
/// selected food forms resolve. Rows without a name or positive count are
/// skipped.
fn drop_row<'a>(
    selected: Option<&SelectedGameData>,
    pages: &'a dyn Pages,
    hard: bool,
) -> Option<(i32, &'a str)> {
    let forms = (!hard).then(|| droppable_forms(selected));
    let mut found = None;
    pages.for_each_inv(&mut |row| {
        let Some(id) = row.id else {
            return ControlFlow::Continue(());
        };
        if hard && id != SHARK_ID {
            return ControlFlow::Continue(());
        }
        if !row.count.is_some_and(|count| count > 0) {
            return ControlFlow::Continue(());
        }
        let Some(name) = row.name.filter(|name| !name.is_empty()) else {
            return ControlFlow::Continue(());
        };
        if forms
            .as_ref()
            .is_some_and(|forms| !forms.iter().any(|form| form.eq_ignore_ascii_case(name)))
        {
            return ControlFlow::Continue(());
        }
        found = Some((id, name));
        ControlFlow::Break(())
    });
    found
}

/// The frozen `collectReward` line for a Take that settled next call.
fn took_line(name: &str) -> String {
    format!("took '{name}' from the casket")
}

/// The frozen pack-full warning line.
fn pack_full_warning(name: &str, hard: bool) -> String {
    format!(
        "WARNING: '{name}' is left on the ground, the pack is full with no {} to drop",
        if hard { "Shark" } else { "food" }
    )
}

pub fn on_pause() {
    RUNTIME.with(|rt| {
        let held = rt.borrow().clock.held;
        rt.borrow_mut().apply_freeze(true, held);
    });
}

pub fn on_resume() {
    RUNTIME.with(|rt| {
        let held = rt.borrow().clock.held;
        rt.borrow_mut().apply_freeze(false, held);
    });
}

pub fn on_hold(held: bool) {
    RUNTIME.with(|rt| {
        let paused = rt.borrow().clock.paused;
        rt.borrow_mut().apply_freeze(paused, held);
    });
}

/// The connection boundary: drops the live step and token only. The strip list
/// and abandon latch outlive a relog; operator Stop is [`on_stop`], not this.
pub fn on_reset() {
    RUNTIME.with(|rt| rt.borrow_mut().abort());
}

/// Operator Stop / fresh task instance: clears the strip list and abandon latch
/// with the step.
pub fn on_stop() {
    RUNTIME.with(|rt| {
        let mut rt = rt.borrow_mut();
        rt.stripped.clear();
        rt.abandoned = None;
        rt.abort();
    });
}

/// Whether the named token is this thread's live clue session: the machine
/// family's begin gate, answered off the machine's own phase.
pub fn session_live(token: u64) -> bool {
    RUNTIME.with(|rt| {
        let rt = rt.borrow();
        rt.phase != Phase::Idle && rt.token == token
    })
}

/// Compatibility dispatcher; native death authority enters only through
/// `next_native`. `input` carries the control fields (the op and its own
/// arguments, the token, the generation, `resume`, `duel_crossed`,
/// `combat_driver`); every page read goes through `pages`.
pub fn dispatch(selected: Option<&SelectedGameData>, input: &Value, pages: &dyn Pages) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "trailKit" => acquire::trail_kit(input.get("scrollId")),
        "nextCoordTool" => acquire::next_coord_tool(input.get("held")),
        "begin" => RUNTIME.with(|rt| rt.borrow_mut().begin(selected, input, pages)),
        "next" => RUNTIME.with(|rt| {
            rt.borrow_mut().next(
                selected,
                input,
                pages,
                DeathObservation::Compatibility,
                None,
                None,
            )
        }),
        // Machine-state seats: no page step and no token.
        "ownsEquipment" => RUNTIME.with(|rt| rt.borrow().owns_equipment()),
        "retry" => RUNTIME.with(|rt| rt.borrow_mut().retry()),
        "abandon" => RUNTIME.with(|rt| rt.borrow_mut().abandoned()),
        // Paint rows; `[]` lets the caller print its own idle line.
        "paint" => RUNTIME.with(|rt| paint_rows(&rt.borrow())),
        // Frozen `setTeleports` / `trailWalkOpts`: the choice lives for the
        // isolate's life.
        "setTeleports" => {
            let on = input.get("on").and_then(Value::as_bool).unwrap_or(false);
            TRAIL_TELEPORTS.with(|slot| slot.set(on));
            Value::Null
        }
        "trailWalkOpts" => {
            if TRAIL_TELEPORTS.with(std::cell::Cell::get) {
                json!({
                    "useTeleportCatalog": true,
                    "policy": { "useTeleports": true, "distanceBeforeTeleport": TELEPORT_MIN_SPAN },
                })
            } else {
                json!({ "useTeleportCatalog": false, "policy": { "useTeleports": false } })
            }
        }
        _ => json!({ "kind": "notImpl", "reason": "unknown clue op" }),
    }
}

/// Rust-native next-page adapter. Death authority and observed tick are typed
/// host arguments, never optional JSON keys accepted from callers, and the
/// combat report is the driver's own typed outcome of this token's delegation.
pub fn next_native(
    selected: Option<&SelectedGameData>,
    input: &Value,
    pages: &dyn Pages,
    death_observed: bool,
    observed_tick: u64,
    combat: Option<&Outcome>,
) -> Value {
    RUNTIME.with(|rt| {
        rt.borrow_mut().next(
            selected,
            input,
            pages,
            DeathObservation::Native(death_observed),
            Some(observed_tick),
            combat,
        )
    })
}

/// Frozen `TELEPORT_MIN_SPAN` (`ClueExecutor.ts:53`).
const TELEPORT_MIN_SPAN: i32 = 40;

thread_local! {
    /// Frozen `teleportsEnabled`; true until `setTeleports` says otherwise.
    static TRAIL_TELEPORTS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}
