//! Snapshot-driven bank core shared by compiled cards.
//!
//! Selection owns immutable [`NamedBankFacts`] explicitly. Operations never
//! trust dispatch receipts as transfers: every withdraw/deposit settles from a
//! newer inventory observation in the same bank session. Click choice,
//! completion and deposit settlement are the shared [`crate::bank::ops`]
//! kernel.
use crate::bank::npc;
use crate::bank::ops::{
    self, deposit_option, CloseBaseline, CloseScan, DepositKind, DepositScan, DepositSpec,
    KeepRule, NoteIntent, Progress, WithdrawGoal, MAX_DEPOSITS, MAX_MEMO,
};
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, BankDepositTrace, NativeMachine, WalkOptions};
use api::named_banks::{BankOperation, BankPreferences, NamedBank, NamedBankFacts};
use api::quest_progress::EvidenceStamp;
use api::selected::Truth;
use api::snapshot::{LocView, QuestListStatus, QuestStatusView, StatView, WorldTile};
use serde_json::{json, Value};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::task::Poll;

/// Observed ticks a deposit waits for the bank side view after the open
/// session's table is up (the view the deposit click is read from, and the
/// pack it must agree with).
///
/// Bound from the engine and content, not from a clock: the `openbank` label
/// raises the side root and starts the backpack's transmission in the same
/// script run as the main modal (`bank.rs2:18-23`: `inv_transmit(inv,
/// bank_side:inv)`, `inv_transmit(bank, bank_main:inv)`,
/// `if_openmain_side(bank_main, bank_side)`). The engine writes every
/// first-seen or changed inventory listener in one pass at the end of the
/// server cycle (`NetworkPlayer.ts:332-377`, called from
/// `World.ts:1109-1116`), so the side backpack, the main table and each
/// deposit's change to both reach the client in one flush; the deposit script
/// applies a click inline (`bank_deposit.rs2:27`, `bank.rs2:102`). The side
/// view is therefore observed in the same observed tick as the table. The
/// bound allows the next observed tick for a flush that the host read in two
/// parts; a view still missing one full server cycle later was not sent, so
/// the request fails instead of waiting. Real-engine measurement of this
/// bound: `EVENT-RUNTIME-WAKE/r1/report.md` "Side view".
const SIDE_VIEW_TICKS: u64 = 1;
/// The window in which the host's bank pick job must publish a receipt, in
/// wall milliseconds. It is the host-job contract, written once here and read
/// by the host worker (`host-play` `script_bank.rs` `BANK_SELECTION_WINDOW`):
/// the worker ranks and assesses candidates under this bound and publishes a
/// timeout refusal when it expires. Air fallback needs an eligible bank and
/// a conclusive route search, not a missing receipt.
pub const BANK_PICK_HOST_WINDOW_MS: u64 = 5_000;
/// `Select`'s receipt deadline in observed ticks, rounded up to whole
/// production server ticks. A receipt on the bound tick still wins.
const SELECT_FALLBACK_TICKS: u64 = ops::observed_ticks_for_millis(BANK_PICK_HOST_WINDOW_MS);
/// Re-opens of a lost session within one transfer request (deposit or
/// withdrawal), after the first open; exhausted, the loss is terminal with
/// its original message.
///
/// Bound from the engine: while the bank modal is up the player is `busy()`
/// (`Player.ts:821-823`), so normal queues, weak queues and normal timers
/// cannot run (`Player.ts:904`, `:919`, `:953`); only the player's own
/// client packets (`Op*Handler`/`MoveClickHandler` → `clearPendingAction`,
/// an `if_button` script with `if_close`) or a strong-queued script
/// (`Player.ts:874-885`) can close it. No content strong-queues a script on
/// a player banking without an action of their own (`grep strongqueue`
/// over `content/scripts`: combat/spec/greegree/quest/minigame triggers and
/// the run button, `player_controls.rs2:15,34`), and the kernel sends no
/// packet but its own transfer clicks while a transfer is open. The one
/// reachable trigger was the host's run press (`controls:com_5`), which
/// fires at most once per energy cycle: a press needs energy ≥ 20 with run
/// off, run is forced off only at 0, and 0 → 20 takes
/// `2000 / (floor(agility/6) + 8)` non-running ticks (`Player.ts:705-707`),
/// ≥ 84 ticks at agility 99, while one session attempt is bounded at
/// 8 + 8 + 8 observed ticks (open, table, transfer). So at most one close
/// per transfer comes from content; one re-open covers it. Measured live
/// with the host guard removed (HOTFIX-0.2.1 report-r2 §F4: 20 bots, 767
/// trips): six presses landed under the open bank, each followed by the
/// engine's stop-transmit and close within a tick; the one that cut a
/// transfer resumed on its first re-open, none needed a second. The second
/// is the margin for a close the content enumeration does not produce (a
/// reconnect, `Player.ts:562`; an operator cheat, `ClientCheatHandler.ts`).
pub const MAX_BANK_REOPENS: u8 = 2;

pub fn air_distance_squared(a: WorldTile, b: WorldTile) -> i64 {
    let dx = i64::from(a.x) - i64::from(b.x);
    let dz = i64::from(a.z) - i64::from(b.z);
    dx * dx + dz * dz
}

pub fn nearest_eligible_bank(
    facts: &NamedBankFacts,
    from: WorldTile,
    mut eligible: impl FnMut(&NamedBank) -> bool,
) -> Option<NamedBank> {
    facts
        .banks()
        .iter()
        .filter(|bank| eligible(bank))
        .min_by_key(|bank| air_distance_squared(from, bank.air_tile()))
        .copied()
}

pub fn bank_value(bank: &NamedBank) -> Value {
    let mut value = json!({"name": bank.name, "tile": {"x": bank.tile.x, "z": bank.tile.z, "level": bank.tile.level}});
    if let Some(definition) = bank.definition {
        if let Some(approach) = definition.approach {
            value["approach"] = json!({"x": approach.x, "z": approach.z, "level": approach.level});
        }
        if let Some(npc) = definition.npc {
            value["npcAccess"] = json!({"name": npc.name, "op": npc.op});
            if let Some(choose) = definition.choose {
                value["npcAccess"]["choose"] = json!(choose);
            }
        } else if let Some(object) = definition.object {
            value["access"] = json!({"name": object.name, "op": object.op});
            if let Some(open) = definition.open_first {
                value["access"]["openFirst"] = json!({"name": open.name, "op": open.op});
            }
        }
        if definition.skill.is_some() || definition.quest.is_some() || definition.setting.is_some()
        {
            value["requires"] = json!({});
            if let Some((_, level)) = definition.skill {
                value["requires"]["skill"] = json!({"name": "fishing", "level": level});
            }
            if let Some(quest) = definition.quest {
                value["requires"]["quest"] = json!(quest);
            }
            if let Some(setting) = definition.setting {
                value["requires"]["setting"] = json!(setting);
            }
        }
    }
    value
}

#[derive(Clone)]
pub struct BankSelector {
    facts: Arc<NamedBankFacts>,
    preferences: BankPreferences,
}

impl BankSelector {
    pub fn new(facts: Arc<NamedBankFacts>, preferences: BankPreferences) -> Self {
        Self { facts, preferences }
    }

    pub(crate) fn eligible(
        &self,
        bank: &NamedBank,
        stats: &[StatView],
        quests: &[QuestStatusView],
    ) -> bool {
        bank.eligible(
            |id| {
                stats
                    .iter()
                    .find(|stat| stat.index == id)
                    .map(|stat| stat.base)
            },
            |name| {
                quests.iter().any(|quest| {
                    quest.name.eq_ignore_ascii_case(name)
                        && quest.status() == QuestListStatus::Complete
                })
            },
            self.preferences,
        )
    }

    /// Return eligible roster indices in catalog order. Unknown live skill or
    /// quest facts fail only the banks gated by those facts; preference gates
    /// are always evaluated explicitly.
    pub fn eligible_indices(&self, stats: &[StatView], quests: &[QuestStatusView]) -> Vec<u16> {
        self.facts
            .banks()
            .iter()
            .enumerate()
            .filter_map(|(index, bank)| {
                let index = u16::try_from(index)
                    .ok()
                    .filter(|index| *index != u16::MAX)?;
                self.eligible(bank, stats, quests).then_some(index)
            })
            .collect()
    }

    pub fn named(&self, name: &str, stats: &[StatView], quests: &[QuestStatusView]) -> Option<u16> {
        self.facts
            .banks()
            .iter()
            .enumerate()
            .find_map(|(index, bank)| {
                if !bank.name.eq_ignore_ascii_case(name) || !self.eligible(bank, stats, quests) {
                    return None;
                }
                u16::try_from(index).ok().filter(|index| *index != u16::MAX)
            })
    }

    pub fn facts(&self) -> &NamedBankFacts {
        &self.facts
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PickKind {
    NearShortcut = 1,
    Reachable = 2,
    AirFallback = 3,
    NoCandidate = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AccessKind {
    Booth = 1,
    Teller = 2,
}

impl AccessKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Booth => "booth",
            Self::Teller => "npc",
        }
    }
}

/// The packed M-279 stand selected by the host worker, plus its access tile.
/// It is shared between the pick receipt and the subsequent Open machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankStandAccess {
    pub bank: NamedBank,
    pub stand_tile: WorldTile,
    pub kind: AccessKind,
    pub stand_op: i32,
    pub name: Option<Arc<str>>,
    pub choose: Option<Arc<str>>,
}

#[derive(Debug, Clone)]
pub struct SelectedBank {
    pub bank_index: u16,
    pub access_tile: WorldTile,
    pub kind: PickKind,
    pub access: Option<Arc<BankStandAccess>>,
    /// The host judged this exact access route. Shortcuts and air picks have no route evidence.
    pub assessment: Option<Arc<crate::combat::risk::RouteAssessment>>,
}

// Measured 32 bytes on 64-bit builds; keep the assessment out of line.
const _: () = assert!(std::mem::size_of::<SelectedBank>() <= 40);

impl SelectedBank {
    fn no_candidate() -> Self {
        Self {
            bank_index: u16::MAX,
            access_tile: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            kind: PickKind::NoCandidate,
            access: None,
            assessment: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BankPickRequest {
    pub facts: Arc<NamedBankFacts>,
    pub from: WorldTile,
    pub preferences: BankPreferences,
    pub options: WalkOptions,
    /// Permit wilderness only when ranking the Mage Arena bank.
    pub allow_mage_wilderness: bool,
    /// Roster indices already proven eligible from this run's live facts.
    /// Air-ranked, with stable catalog ties, when `allow_air_fallback` is true.
    pub eligible: Arc<[u16]>,
    /// When present, no other eligible bank may be selected.
    pub explicit_bank: Option<u16>,
    /// Select-only compatibility may return an eligible air-ranked bank after
    /// bounded routing fails. Native callers leave this false.
    pub allow_air_fallback: bool,
    /// Require a strict route from the chosen access tile to this destination.
    pub return_to: Option<WorldTile>,
}
#[derive(Debug, Clone)]
pub enum BankPickOutcome {
    Selected(SelectedBank),
    NeedsStep {
        gates: Arc<[api::prereq_steps::ActionableGate]>,
        allow: crate::native::PrereqAllow,
    },
    NoCandidate {
        detail: Arc<str>,
    },
    Refused {
        denial: crate::native::WalkDenial,
        assessment: Option<Arc<crate::combat::risk::RouteAssessment>>,
    },
}

#[derive(Debug, Clone)]
pub struct BankPickReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub outcome: BankPickOutcome,
}

// Measured 96 bytes on 64-bit builds; allow one word of headroom.
const _: () = assert!(std::mem::size_of::<BankPickReceipt>() <= 104);

pub(crate) fn bank_pick_refused(denial: crate::native::WalkDenial) -> ActionError {
    ActionError::Blocked(
        denial
            .detail
            .unwrap_or_else(|| Arc::from(denial.reason.to_string())),
    )
}

/// Revision-bound service rows shared by every bot using the same nav world.
///
/// Bank placements come from the selected bank roster. Shop rows come from
/// pinned `keepers.npc` config/`owned_shop` joins and selected NPC placements.
/// Ground rows are the selected `OBJ` rows of the revision's map files.
#[derive(Debug, Clone)]
pub enum ServiceFacts {
    /// The existing selected-content named-bank roster.
    Bank(Arc<NamedBankFacts>),
    /// Pinned keeper placements with access rings resolved once at world bind.
    ShopKeeper(Arc<api::service_pick::ShopKeeperFacts>),
    /// Ground rows are `data.obj_spawns()`. The host owns their stand tiles,
    /// which it resolves once for each loaded world on the first ground pick.
    GroundSpawn(Arc<api::game_data::SelectedGameData>),
}

impl ServiceFacts {
    /// The row domain this shared selected-content owner contains.
    pub fn kind(&self) -> api::service_pick::ServiceKind {
        match self {
            Self::Bank(_) => api::service_pick::ServiceKind::Bank,
            Self::ShopKeeper(_) => api::service_pick::ServiceKind::ShopKeeper,
            Self::GroundSpawn(_) => api::service_pick::ServiceKind::GroundSpawn,
        }
    }
}

/// One off-pump route-cost pick over the complete account-eligible row domain.
#[derive(Debug, Clone)]
pub struct ServicePickRequest {
    /// Must match `facts.kind()`; a mismatch is not a selectable domain.
    pub kind: api::service_pick::ServiceKind,
    /// The player's observed world tile and level.
    pub from: WorldTile,
    /// The account's walk restrictions; service searches force teleports off.
    pub options: WalkOptions,
    /// The revision-bound shared rows; a request copies no access lists.
    pub facts: ServiceFacts,
    /// Eligible owner row indices, air-nearest first only for equal-cost ties.
    pub eligible: Arc<[u16]>,
    /// Break equal route costs by `eligible` order, never by a partial search.
    pub prefer_order: bool,
}

/// An established route result or an explicit undecided service pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServicePickOutcome {
    /// The cheapest reachable access in the complete eligible target set.
    Routed {
        /// The chosen row in the bound facts owner.
        index: u16,
        /// A prevalidated stand outside the selected service footprint.
        access_tile: WorldTile,
        /// The router's accumulated cost in half ticks.
        cost: api::service_pick::RouteCost,
        /// Coins consumed by the selected outbound route.
        coins_spent: i32,
        /// Eligible rows that the search could not judge because their stand
        /// coverage is unknown. Banks and shops have none.
        unjudged: u16,
    },
    /// No account-eligible row had usable access before searching.
    NoCandidate,
    /// The complete target search established absence of a permitted path.
    NoPath {
        /// Only still-unknown gates on the cheapest relaxed diagnosis route.
        unresolved: Option<Arc<[api::selected::QuestGate]>>,
        /// Eligible rows that the search could not judge: an absence of a path
        /// is proven only when this is 0. Banks and shops have none.
        unjudged: u16,
    },
    /// The search work limit was reached; reachability remains undecided.
    BudgetExhausted,
    /// The selection window expired or work was refused; not proof of absence.
    NotSettled,
}

/// Run-fenced response to one [`ServicePickRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicePickReceipt {
    /// The native action request this observation answers.
    pub request_id: u64,
    /// The requesting run and observed snapshot stamp.
    pub evidence: EvidenceStamp,
    /// The established or undecided search result.
    pub outcome: ServicePickOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Withdrawal {
    pub id: i32,
    pub name: Arc<str>,
    /// Exact final inventory count, not an amount to add.
    pub target: i32,
}

#[derive(Debug, Clone)]
pub struct SelectArgs {
    pub facts: Arc<NamedBankFacts>,
    pub from: WorldTile,
    pub preferences: BankPreferences,
    pub options: WalkOptions,
    pub explicit: Option<Arc<str>>,
    /// Opt in only for select-only contracts that promise an air fallback.
    pub allow_air_fallback: bool,
    /// Optional bank trips must retain a strict route to this destination.
    pub return_to: Option<WorldTile>,
}

pub struct OpenArgs {
    pub access: Arc<BankStandAccess>,
}

pub struct DepositArgs {
    pub products: Arc<[i32]>,
    pub keep: Arc<[KeepRule]>,
    /// The stand that opened this session; a session lost before the
    /// deposit settles is re-opened from it (`MAX_BANK_REOPENS`).
    pub access: Option<Arc<BankStandAccess>>,
}

pub struct WithdrawArgs {
    pub withdrawals: Arc<[Withdrawal]>,
    /// The stand that opened this session; see [`DepositArgs::access`].
    pub access: Option<Arc<BankStandAccess>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankItem {
    pub id: i32,
    pub name: Arc<str>,
}

#[derive(Debug, Clone)]
pub enum BankAction {
    Scan,
    OpenStand {
        access: Arc<BankStandAccess>,
    },
    Withdraw {
        item: BankItem,
        qty: i32,
    },
    /// First listed, held-or-banked alternative. Callers order strongest to
    /// weakest after applying stat/quest gates.
    WithdrawAny {
        items: Arc<[BankItem]>,
        qty: i32,
    },
    WithdrawTo {
        withdrawals: Arc<[Withdrawal]>,
    },
    Deposit {
        item: BankItem,
    },
    DepositAll {
        keep: Arc<[i32]>,
    },
    DepositProducts {
        products: Arc<[i32]>,
        keep: Arc<[KeepRule]>,
    },
    /// Deposit exactly `slots` safe inventory rows, preserving all `keep` ids.
    DepositCapacity {
        keep: Arc<[i32]>,
        /// One runtime-selected survival item preserved without copying `keep`.
        extra_keep: Option<i32>,
        slots: u8,
    },
    Close,
}

#[derive(Debug, Clone)]
pub struct BankRequest {
    pub bank: Option<NamedBank>,
    pub action: BankAction,
    pub partial_ok: bool,
    /// The stand that opened the session a transfer verb runs in. A
    /// transfer that loses its session re-opens the stand and resumes;
    /// without it the loss is terminal. Ignored by `OpenStand` (its own
    /// access), `Scan` and `Close`.
    pub access: Option<Arc<BankStandAccess>>,
}

/// One protected pack row's count before a deposit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankCount {
    pub id: i32,
    pub count: i32,
}

const CAPACITY_PACK_SLOTS: usize = 28;

enum ProtectedCounts {
    Products(Vec<BankCount>),
    // Zero-count entries are empty. The complete keep set stays in the request.
    Capacity([BankCount; CAPACITY_PACK_SLOTS]),
}

// Measured at 232 B; the 64 B headroom retains the bounded inline 28-row
// protected-count snapshot without per-check allocation.
const _: () = assert!(std::mem::size_of::<ProtectedCounts>() <= 296);

/// What a bank action settled to. The bank's rows are not carried here: the
/// host observes the open table into the account's bank memory
/// (design-bank-snapshot §1.3), which every reader borrows through
/// `SnapshotView::stock()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankReceipt {
    pub complete: bool,
    /// Units whose deposit the bank machine confirmed in the observed rows.
    pub deposited: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AccessDialogue {
    Teller,
    Object,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ObjectDialogue {
    NotSent,
    Awaiting,
    /// A finished dialogue cannot restart while its modal remains open.
    Finished,
}

#[derive(Clone, Copy)]
enum Phase {
    Open,
    NpcAccess {
        core: npc::NpcAccess,
        dialogue: AccessDialogue,
        first_target: Option<(i32, WorldTile)>,
    },
    AwaitOpen {
        first_target: Option<(i32, WorldTile)>,
    },
    AwaitTable,
    AwaitNoteMode {
        request_id: u64,
        evidence: EvidenceStamp,
    },
    Act,
    AwaitTransfer {
        before: i32,
        before_slots: Option<u8>,
        item_id: i32,
        evidence: EvidenceStamp,
    },
    ReconcileDeposit {
        evidence: EvidenceStamp,
        reason: ops::DepositFailure,
    },
    AwaitClose {
        baseline: CloseBaseline,
        run: api::selected::RunKey,
    },
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct DepositObservationKey {
    main_now: Option<i32>,
    side_now: Option<i32>,
    bank_now: Option<i32>,
    main_revision: Option<u64>,
    side_revision: Option<u64>,
}

struct DepositLogState {
    request: u64,
    trace: Arc<BankDepositTrace>,
    last_observation: Option<DepositObservationKey>,
    last_logged_tick: u64,
    dispatch_evidence: Option<EvidenceStamp>,
    dispatch_accepted: Option<bool>,
    chat_since: Option<i32>,
}

/// A deposit click whose session was lost before its settlement was
/// observed: the clicked id's held count and (capacity) the pack's row
/// count before the click. Reconciled once against the next session's pack
/// before any further click, so what the lost session already applied is
/// credited and never repeated.
#[derive(Clone, Copy)]
struct InFlightDeposit {
    before: i32,
    before_slots: Option<u8>,
    item_id: i32,
}
/// The observed tick at which a bank wait gives up. It counts observed game
/// ticks only (operator 2026-10-19, `AGENTS.md` content-timed waits): no
/// elapsed-time floor and no wall clock. Every wait checks the awaited state
/// before its deadline, so a response that arrives with the tick that
/// reaches the deadline still settles the wait.
#[derive(Clone, Copy)]
struct BankDeadline {
    observed_tick: NonZeroU64,
}

impl BankDeadline {
    /// `tick_limit` observed ticks after `start_tick`.
    fn after(start_tick: u64, tick_limit: u64) -> Self {
        Self {
            observed_tick: NonZeroU64::new(start_tick.saturating_add(tick_limit).max(1))
                .expect("bank tick deadline is positive"),
        }
    }

    fn reached(self, tick: u64) -> bool {
        tick >= self.observed_tick.get()
    }
}

pub struct BankMachine {
    request: BankRequest,
    phase: Phase,
    /// Deadline for the active open, dialogue, table, or close wait.
    deadline: Option<BankDeadline>,
    session: u64,
    deposits: u8,
    withdraw_index: u8,
    /// A `WithdrawTo` row this session could not withdraw (no stock, no
    /// withdraw action); the batch goes on and its receipt is incomplete.
    withdraw_short: bool,
    protected_before: ProtectedCounts,
    deposited: u32,
    capacity_freed: u8,
    item_mode_ensured: bool,
    open_stage: u8,
    deposit_log: Option<Box<DepositLogState>>,
    object_dialogue: ObjectDialogue,
    /// The until-empty side-view bound is armed.
    view_armed: bool,
    /// The session generation when this machine sent its own bank-open request
    /// (stand, booth, bank object or teller). It is set only after that
    /// request was emitted. It stays empty while no such request went out.
    opened_from: Option<u64>,
    /// Re-opens taken after a lost session (`MAX_BANK_REOPENS`).
    reopens: u8,
    /// A lost session's stand click is due; a stale open without its table
    /// does not hold it back.
    reopen_pending: bool,
    /// The deposit in flight when the session was lost, until reconciled.
    in_flight: Option<InFlightDeposit>,
    /// One isolated no-op may be recovered within the entire deposit request.
    /// The live no-op fixture refuses exactly one transfer. Content applies
    /// each accepted deposit inline (`bank_deposit.rs2:27`, `bank.rs2:102`),
    /// and measured normal transfers settle at the next observation
    /// (USER-0.2.3-GATHERER/report.md §3). One fresh rescan/reissue covers
    /// that isolated fault, not persistent denial.
    /// MAX_DEPOSITS plus MAX_BANK_REOPENS plus this one
    /// recovery caps deposit sends at 35 per request.
    deposit_recovered: bool,
    /// Optional keep rules skipped after a bank-full refusal.
    best_effort_skipped: u64,
    /// Stop after the current transfer reaches an observed boundary.
    interrupted: bool,
}

const BANK_OBJECT_RADIUS: i32 = 4;

fn catalog_object_at<'a>(
    cx: &'a ActionContext<'_>,
    id: i32,
    tile: WorldTile,
    operation: BankOperation,
) -> Option<&'a LocView> {
    ops::booth_exact(
        cx.snapshot().locs()?.value,
        tile,
        id,
        operation.name,
        operation.op,
    )
}

/// Resolve a catalog object's live row around its declared access stand.
fn catalog_object_loc<'a>(
    cx: &'a ActionContext<'_>,
    stand_tile: WorldTile,
    operation: BankOperation,
) -> Option<&'a LocView> {
    ops::booth_catalog(
        cx.snapshot().locs()?.value,
        stand_tile,
        BANK_OBJECT_RADIUS,
        operation.name,
        operation.op,
    )
}

impl NativeMachine for BankMachine {
    type Args = BankRequest;
    type Output = BankReceipt;

    fn begin(request: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let mut protected_before = ProtectedCounts::Products(Vec::new());
        match &request.action {
            BankAction::DepositProducts { products, keep } => {
                let mut before = Vec::with_capacity(keep.len());
                if products.len() + keep.len() > MAX_MEMO {
                    return Err(ActionError::Unavailable(Arc::from(
                        "bank product/keep set exceeds 64 items",
                    )));
                }
                let inventory = cx
                    .snapshot()
                    .inventory()
                    .ok_or_else(|| ActionError::Unavailable(Arc::from("inventory unavailable")))?;
                for id in keep.iter().map(|rule| rule.id()) {
                    if before.iter().any(|row: &BankCount| row.id == id) {
                        continue;
                    }
                    before.push(BankCount {
                        id,
                        count: ops::count_id(inventory.value, id),
                    });
                }
                protected_before = ProtectedCounts::Products(before);
            }
            BankAction::DepositCapacity {
                keep,
                extra_keep,
                slots,
            } => {
                if *slots == 0 || *slots > MAX_DEPOSITS {
                    return Err(ActionError::Unavailable(Arc::from(
                        "invalid exact bank capacity deposit plan",
                    )));
                }
                let inventory = cx
                    .snapshot()
                    .inventory()
                    .ok_or_else(|| ActionError::Unavailable(Arc::from("inventory unavailable")))?;
                if inventory.value.len() > CAPACITY_PACK_SLOTS {
                    return Err(ActionError::Unavailable(Arc::from(
                        "inventory exceeds bank capacity snapshot bound",
                    )));
                }
                let mut before = [BankCount { id: 0, count: 0 }; CAPACITY_PACK_SLOTS];
                let mut used = 0;
                for row in inventory.value {
                    let id = row.def.id;
                    if row.count <= 0
                        || !(keep.contains(&id) || *extra_keep == Some(id))
                        || before[..used].iter().any(|prior| prior.id == id)
                    {
                        continue;
                    }
                    before[used] = BankCount {
                        id,
                        count: ops::count_id(inventory.value, id),
                    };
                    used += 1;
                }
                protected_before = ProtectedCounts::Capacity(before);
            }
            BankAction::WithdrawTo { withdrawals } => {
                if withdrawals.len() > MAX_MEMO
                    || withdrawals
                        .iter()
                        .any(|row| row.target < 0 || row.name.is_empty())
                {
                    return Err(ActionError::Unavailable(Arc::from(
                        "invalid exact bank withdrawal plan",
                    )));
                }
                if withdrawals
                    .iter()
                    .enumerate()
                    .any(|(index, row)| withdrawals[..index].iter().any(|prior| prior.id == row.id))
                {
                    return Err(ActionError::Unavailable(Arc::from(
                        "duplicate item in exact bank withdrawal plan",
                    )));
                }
            }
            BankAction::DepositAll { keep } if keep.len() > MAX_MEMO => {
                return Err(ActionError::Unavailable(Arc::from(
                    "bank keep set exceeds 64 items",
                )));
            }
            _ => {}
        }
        let open_started_tick = cx.evidence().tick;
        Ok(Self {
            request,
            phase: Phase::Open,
            deadline: Some(BankDeadline::after(
                open_started_tick,
                ops::TRANSFER_OBSERVED_TICK_LIMIT,
            )),
            session: 0,
            deposits: 0,
            withdraw_index: 0,
            withdraw_short: false,
            protected_before,
            deposited: 0,
            capacity_freed: 0,
            item_mode_ensured: false,
            open_stage: 0,
            deposit_log: None,
            object_dialogue: ObjectDialogue::NotSent,
            view_armed: false,
            opened_from: None,
            reopens: 0,
            reopen_pending: false,
            in_flight: None,
            deposit_recovered: false,
            best_effort_skipped: 0,
            interrupted: false,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        loop {
            if self.interrupted && !self.transfer_in_flight() {
                return Poll::Ready(Err(ActionError::Cancelled));
            }
            let snapshot = cx.snapshot();
            let bank_open = snapshot
                .bank_session()
                .is_some_and(|session| session.value.open);
            let opening = !matches!(&self.request.action, BankAction::Close)
                && matches!(
                    self.phase,
                    Phase::Open | Phase::NpcAccess { .. } | Phase::AwaitOpen { .. }
                );
            // A session that appears after this machine's own open request is
            // that request's session, with or without its table yet. A session
            // seen in any later phase may be a player's reopen: it is not noted.
            if bank_open && (opening || matches!(self.phase, Phase::AwaitTable)) {
                let generation = open_generation(cx);
                if self.opened_from.is_some_and(|from| from != generation) {
                    cx.note_bank_opened_by_machine(generation);
                }
            }
            // A stale open whose table is down is a closed bank once a
            // transfer's reopen is due: the stand click goes out regardless
            // (the engine closes and re-opens on it, `OpLocHandler.ts:53`).
            if opening && bank_open && snapshot.bank().is_none() && !self.reopen_pending {
                self.arm_deadline(cx.evidence().tick, ops::TRANSFER_OBSERVED_TICK_LIMIT);
                self.phase = Phase::AwaitTable;
            }
            let step = match self.phase {
                Phase::Open => self.poll_open(cx),
                Phase::NpcAccess {
                    core,
                    dialogue,
                    first_target,
                } => self.poll_npc_access(cx, core, dialogue, first_target),
                Phase::AwaitOpen { first_target } => self.poll_await_open(cx, first_target),
                Phase::AwaitTable => self.poll_await_table(cx, bank_open),
                Phase::AwaitNoteMode {
                    request_id,
                    evidence,
                } => self.poll_await_note_mode(cx, request_id, evidence),
                Phase::Act => self.poll_act(cx),
                Phase::ReconcileDeposit { evidence, reason } => {
                    self.poll_reconcile_deposit(cx, evidence, reason)
                }
                Phase::AwaitTransfer {
                    before,
                    before_slots,
                    item_id,
                    evidence,
                } => self.poll_await_transfer(cx, before, before_slots, item_id, evidence),
                Phase::AwaitClose { baseline, run } => self.poll_await_close(cx, baseline, run),
            };
            match step {
                PhaseStep::Continue => continue,
                PhaseStep::Pending => return Poll::Pending,
                PhaseStep::Ready(result) => return Poll::Ready(result),
            }
        }
    }

    fn cancel(&mut self) {}
    fn interrupt(&mut self) {
        BankMachine::interrupt(self);
    }
}

/// Control-flow decision for one step of [`BankMachine::poll`].
enum PhaseStep {
    Continue,
    Pending,
    Ready(Result<BankReceipt, ActionError>),
}

impl BankMachine {
    fn enter_act_phase(&mut self, cx: &ActionContext<'_>) {
        self.session = cx
            .snapshot()
            .bank_session()
            .map_or(0, |session| session.value.generation);
        self.clear_wait_deadlines();
        self.phase = Phase::Act;
    }

    fn try_session_lost(&mut self, cx: &mut ActionContext<'_>, reason: &'static str) -> PhaseStep {
        match self.session_lost(cx, reason) {
            Ok(()) => PhaseStep::Continue,
            Err(error) => PhaseStep::Ready(Err(error)),
        }
    }

    fn poll_open(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        if matches!(self.request.action, BankAction::Close) {
            return self.poll_close_begin(cx);
        }
        let stand = self.stand_access().cloned();
        let is_open_stand = matches!(self.request.action, BankAction::OpenStand { .. });
        let teller = stand
            .as_ref()
            .is_some_and(|access| access.kind == AccessKind::Teller);
        // A transfer verb re-opening through a teller goes to the dialogue only
        // while the table is down.
        if teller && (is_open_stand || cx.snapshot().bank().is_none()) {
            // The teller attempt counts only once its core sends a request
            // (`NpcAccess` phase below), not when it starts.
            self.opened_from = None;
            self.deadline = None;
            self.phase = Phase::NpcAccess {
                core: npc::NpcAccess::new(),
                dialogue: AccessDialogue::Teller,
                first_target: None,
            };
            return PhaseStep::Continue;
        }
        if cx.snapshot().bank().is_some() {
            self.reopen_pending = false;
            self.enter_act_phase(cx);
            return PhaseStep::Continue;
        }
        if self.deadline_reached(cx.evidence().tick) {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from("bank did not open"))));
        }
        if let Some(access) = stand.as_ref() {
            return self.poll_open_stand_access(cx, access);
        }
        self.poll_open_default_booth(cx)
    }

    fn poll_close_begin(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        let Some(session) = cx.snapshot().bank_session().map(|s| s.value) else {
            return PhaseStep::Ready(Ok(self.receipt(true)));
        };
        if ops::close_begin(session.open).is_some() {
            return PhaseStep::Ready(Ok(self.receipt(true)));
        }
        let started_tick = cx.evidence().tick;
        let run = cx.evidence().run;
        match crate::native::defer_budget(cx.emit(InteractReq::Close)) {
            Poll::Pending => return PhaseStep::Pending,
            Poll::Ready(Err(error)) => return PhaseStep::Ready(Err(error)),
            Poll::Ready(Ok(_)) => {}
        }
        self.arm_deadline(started_tick, ops::TRANSFER_OBSERVED_TICK_LIMIT);
        self.phase = Phase::AwaitClose {
            baseline: CloseBaseline {
                generation: session.generation,
                side: session.side,
            },
            run,
        };
        PhaseStep::Pending
    }

    fn poll_open_stand_access(
        &mut self,
        cx: &mut ActionContext<'_>,
        access: &BankStandAccess,
    ) -> PhaseStep {
        let mut first_target = None;
        let definition = access.bank.definition;
        let object = definition.and_then(|definition| definition.object);
        let open_first = definition.and_then(|definition| definition.open_first);
        if object.is_some() || open_first.is_some() {
            // Another player can leave the final bank target open.
            // Probe it before the opener, as ObjectOpen does.
            let target = object
                .and_then(|operation| {
                    catalog_object_loc(cx, access.stand_tile, operation)
                        .map(|candidate| (operation, candidate, false))
                })
                .or_else(|| {
                    open_first
                        .filter(|_| self.open_stage == 0)
                        .and_then(|operation| {
                            catalog_object_loc(cx, access.stand_tile, operation)
                                .map(|candidate| (operation, candidate, true))
                        })
                });
            let Some((operation, candidate, opening_first)) = target else {
                return PhaseStep::Pending;
            };
            // A player-radius area and strict reachability keep the old
            // `reachable_only` object probe.
            let Some(loc) = crate::quester::families::reach::choose_loc(
                cx,
                Some(candidate.id),
                None,
                Some(operation.op),
                crate::quester::families::reach::Area::new(None, BANK_OBJECT_RADIUS),
                Some(candidate.tile),
                &crate::quester::families::reach::Avoid::default(),
            )
            .reachable() else {
                return PhaseStep::Pending;
            };
            first_target = opening_first.then_some((loc.id, loc.tile));
            match crate::native::defer_budget(cx.emit(InteractReq::Loc {
                x: loc.tile.x,
                z: loc.tile.z,
                level: loc.tile.level,
                action: operation.op.to_owned(),
                id: Some(loc.id),
            })) {
                Poll::Pending => return PhaseStep::Pending,
                Poll::Ready(Err(error)) => return PhaseStep::Ready(Err(error)),
                Poll::Ready(Ok(_)) => {}
            }
            self.object_dialogue = ObjectDialogue::Awaiting;
        } else {
            let Some(locs) = cx.snapshot().locs() else {
                return PhaseStep::Pending;
            };
            let wanted_name = access.name.as_deref();
            let Some(loc) = ops::booth_at(locs.value, access.stand_tile, wanted_name) else {
                return PhaseStep::Pending;
            };
            let stand_op = if access.stand_op > 0 {
                Some(access.stand_op)
            } else {
                ops::op_slot(loc, "Use-quickly", ops::LabelMatch::Folded)
            };
            let Some(stand_op) = stand_op else {
                return PhaseStep::Pending;
            };
            match crate::native::defer_budget(cx.emit(InteractReq::OpenStand {
                x: loc.tile.x,
                z: loc.tile.z,
                level: loc.tile.level,
                kind: access.kind.as_str().to_owned(),
                name: loc.name.as_deref().map(str::to_owned),
                stand_op: Some(stand_op),
                choose: access.choose.as_deref().map(str::to_owned),
            })) {
                Poll::Pending => return PhaseStep::Pending,
                Poll::Ready(Err(error)) => return PhaseStep::Ready(Err(error)),
                Poll::Ready(Ok(_)) => {}
            }
        }
        // The opener's click (a chest lid) does not open the bank.
        self.opened_from = first_target.is_none().then(|| open_generation(cx));
        self.reopen_pending = false;
        self.phase = Phase::AwaitOpen { first_target };
        PhaseStep::Pending
    }

    fn poll_open_default_booth(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        let Some(bank) = self.request.bank else {
            return PhaseStep::Ready(Err(ActionError::Unavailable(Arc::from(
                "bank open requires a selected stand",
            ))));
        };
        let Some(locs) = cx.snapshot().locs() else {
            return PhaseStep::Pending;
        };
        let wanted = bank.definition.and_then(|definition| definition.object);
        let Some(booth) = ops::booth_nearest_action(
            locs.value,
            bank.tile.level,
            wanted.map_or("Use-quickly", |wanted| wanted.op),
        ) else {
            return PhaseStep::Pending;
        };
        let action = wanted.map(|row| row.op.to_string());
        let name = wanted.map(|row| row.name.to_string());
        match crate::native::defer_budget(cx.emit(InteractReq::OpenBooth {
            x: booth.tile.x,
            z: booth.tile.z,
            level: booth.tile.level,
            id: booth.id,
            name,
            action,
        })) {
            Poll::Pending => return PhaseStep::Pending,
            Poll::Ready(Err(error)) => return PhaseStep::Ready(Err(error)),
            Poll::Ready(Ok(_)) => {}
        }
        self.opened_from = Some(open_generation(cx));
        self.reopen_pending = false;
        self.phase = Phase::AwaitOpen { first_target: None };
        PhaseStep::Pending
    }

    fn poll_npc_access(
        &mut self,
        cx: &mut ActionContext<'_>,
        mut core: npc::NpcAccess,
        dialogue: AccessDialogue,
        first_target: Option<(i32, WorldTile)>,
    ) -> PhaseStep {
        let Some(access) = self.stand_access().cloned() else {
            unreachable!("bank dialogue needs a stand access");
        };
        let intent = match dialogue {
            AccessDialogue::Teller => match npc_intent(&access) {
                Ok(intent) => intent,
                Err(error) => return PhaseStep::Ready(Err(error)),
            },
            AccessDialogue::Object => npc::Intent {
                name: "",
                op: npc::NpcOp::Index(-1),
                choose: "",
            },
        };
        let deadline = self.deadline;
        let mut npc_cx = NativeNpcContext {
            cx,
            deadline: &mut self.deadline,
            sent: false,
        };
        let polled = crate::native::defer_budget(core.step(intent, &mut npc_cx));
        // A request that the teller core actually emitted is this machine's
        // open attempt. A wait without a banker or a budget denial sends
        // nothing and records nothing. An object's dialogue follows a click
        // that already recorded (or, for a chest lid, must not record) the
        // attempt.
        if npc_cx.sent && dialogue == AccessDialogue::Teller && self.opened_from.is_none() {
            self.opened_from = Some(open_generation(cx));
        }
        let step = match polled {
            Poll::Pending => {
                self.deadline = deadline;
                return PhaseStep::Pending;
            }
            Poll::Ready(Ok(step)) => step,
            Poll::Ready(Err(error)) => return PhaseStep::Ready(Err(error)),
        };
        let session_open = cx
            .snapshot()
            .bank_session()
            .is_some_and(|session| session.value.open);
        match step {
            npc::Step::Wait => {
                self.phase = Phase::NpcAccess {
                    core,
                    dialogue,
                    first_target,
                };
                PhaseStep::Pending
            }
            npc::Step::Note(npc::Note::Unloaded) => {
                if session_open {
                    if dialogue == AccessDialogue::Object {
                        self.object_dialogue = ObjectDialogue::Finished;
                    }
                    self.phase = Phase::AwaitOpen { first_target };
                    return PhaseStep::Continue;
                }
                let message = match dialogue {
                    AccessDialogue::Teller => "bank teller opened without a loaded item list",
                    AccessDialogue::Object => "bank object opened without a loaded item list",
                };
                PhaseStep::Ready(Err(ActionError::Unavailable(Arc::from(message))))
            }
            npc::Step::Note(npc::Note::NoBanker | npc::Note::NoDialogue | npc::Note::NotOpened) => {
                self.phase = Phase::NpcAccess {
                    core,
                    dialogue,
                    first_target,
                };
                PhaseStep::Continue
            }
            npc::Step::Done(false) => {
                if session_open {
                    if dialogue == AccessDialogue::Object {
                        self.object_dialogue = ObjectDialogue::Finished;
                    }
                    self.phase = Phase::AwaitOpen { first_target };
                    return PhaseStep::Continue;
                }
                if dialogue == AccessDialogue::Object {
                    self.arm_deadline(cx.evidence().tick, ops::TRANSFER_OBSERVED_TICK_LIMIT);
                    self.object_dialogue = ObjectDialogue::Finished;
                    self.phase = Phase::AwaitOpen { first_target };
                    return PhaseStep::Continue;
                }
                PhaseStep::Ready(Err(ActionError::Unavailable(Arc::from(
                    "bank teller did not open the bank",
                ))))
            }
            npc::Step::Done(true) => {
                let snapshot = cx.snapshot();
                let Some(session) = snapshot.bank_session().filter(|s| s.value.open) else {
                    let message = match dialogue {
                        AccessDialogue::Teller => "bank teller did not establish an open session",
                        AccessDialogue::Object => "bank object did not establish an open session",
                    };
                    return PhaseStep::Ready(Err(ActionError::Unavailable(Arc::from(message))));
                };
                if snapshot.bank().is_none() {
                    self.phase = Phase::AwaitOpen { first_target };
                    return PhaseStep::Continue;
                }
                self.session = session.value.generation;
                self.clear_wait_deadlines();
                self.phase = Phase::Act;
                PhaseStep::Continue
            }
        }
    }

    fn poll_await_open(
        &mut self,
        cx: &mut ActionContext<'_>,
        first_target: Option<(i32, WorldTile)>,
    ) -> PhaseStep {
        if cx.snapshot().bank().is_some() {
            self.enter_act_phase(cx);
            return PhaseStep::Continue;
        }
        if self.deadline_reached(cx.evidence().tick) {
            return self.try_session_lost(cx, "bank item table unavailable");
        }
        let stand = self.stand_access().cloned();
        let object_access = stand.as_ref().is_some_and(|access| {
            access.kind == AccessKind::Booth
                && access
                    .bank
                    .definition
                    .is_some_and(|definition| definition.open_first.or(definition.object).is_some())
        });
        let chat_open = cx
            .snapshot()
            .chat_modal()
            .is_some_and(|chat| chat.value.root != -1 || chat.value.continue_component_id >= 0);
        if self.object_dialogue == ObjectDialogue::Awaiting && object_access && chat_open {
            self.deadline = None;
            self.phase = Phase::NpcAccess {
                core: npc::NpcAccess::new(),
                dialogue: AccessDialogue::Object,
                first_target,
            };
            return PhaseStep::Continue;
        }
        if let Some(access) = stand.as_ref() {
            if self.open_stage == 0 {
                if let Some(open_first) = access
                    .bank
                    .definition
                    .and_then(|definition| definition.open_first)
                {
                    if cx.snapshot().locs().is_none() {
                        return PhaseStep::Pending;
                    }
                    if let Some((id, tile)) = first_target {
                        let still_closed = catalog_object_at(cx, id, tile, open_first).is_some();
                        if !still_closed {
                            self.open_stage = 1;
                            self.phase = Phase::Open;
                            return PhaseStep::Continue;
                        }
                    }
                }
            }
        }
        PhaseStep::Pending
    }

    fn poll_await_table(&mut self, cx: &mut ActionContext<'_>, bank_open: bool) -> PhaseStep {
        if cx.snapshot().bank().is_some() {
            self.enter_act_phase(cx);
            return PhaseStep::Continue;
        }
        // The table and the open arrive in one server flush, the table first
        // (`bank.rs2:21-23`, `World.ts:1116-1123`): an open whose session is
        // gone again is a closed bank, not a slow table. After this request's
        // own stand click the close is the engine's close-then-open on that
        // click (`OpLocHandler.ts:53`, `Player.ts:760-814`), so the open wait
        // resumes on its bound; a transfer that sent no click lost its session
        // and re-opens.
        if !bank_open {
            if self.opened_from.is_some() {
                self.phase = Phase::AwaitOpen { first_target: None };
                return PhaseStep::Pending;
            }
            // No access of this request is behind the gone modal (a transfer,
            // or an open that adopted a modal left by an earlier session):
            // access the stand now.
            return self.try_session_lost(cx, "bank closed before the item table loaded");
        }
        if self.deadline_reached(cx.evidence().tick) {
            // A banker's dialogue is not driven while a bank modal is up
            // (`bank/npc.rs:122`), so a teller open that adopted a modal cannot
            // access its stand again until the modal is gone: it stays terminal
            // for its caller.
            let teller = self
                .stand_access()
                .is_some_and(|access| access.kind == AccessKind::Teller);
            if teller && self.adopted_open_without_access() {
                return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                    "bank item table unavailable",
                ))));
            }
            return self.try_session_lost(cx, "bank item table unavailable");
        }
        PhaseStep::Pending
    }

    fn poll_await_note_mode(
        &mut self,
        cx: &mut ActionContext<'_>,
        request_id: u64,
        evidence: EvidenceStamp,
    ) -> PhaseStep {
        let current_evidence = cx.evidence();
        let timed_out = ops::observed_wait_expired(
            evidence.tick,
            current_evidence.tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        );
        if current_evidence.run != evidence.run || current_evidence.sequence <= evidence.sequence {
            return if timed_out {
                PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                    "bank item mode dispatch did not settle",
                ))))
            } else {
                PhaseStep::Pending
            };
        }
        let Some(receipt) = cx.interaction_receipt(request_id) else {
            return if timed_out {
                PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                    "bank item mode dispatch did not settle",
                ))))
            } else {
                PhaseStep::Pending
            };
        };
        if !receipt.accepted
            || receipt.evidence.run != evidence.run
            || receipt.evidence.sequence < evidence.sequence
        {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank item mode could not be set to unnoted",
            ))));
        }
        if !self.same_session(cx) {
            return self.try_session_lost(cx, "bank closed before item mode settled");
        }
        self.item_mode_ensured = true;
        cx.note_bank_item_mode(self.session);
        self.clear_wait_deadlines();
        self.phase = Phase::Act;
        PhaseStep::Continue
    }

    fn poll_act(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        match &self.request.action {
            BankAction::Scan | BankAction::OpenStand { .. } => {
                PhaseStep::Ready(Ok(self.receipt(true)))
            }
            BankAction::Withdraw { item, qty } => {
                let (item_id, item_name, qty) = (item.id, Arc::clone(&item.name), *qty);
                self.poll_act_withdraw(cx, item_id, item_name, qty)
            }
            BankAction::WithdrawAny { items, qty } => {
                let (items, qty) = (Arc::clone(items), *qty);
                self.poll_act_withdraw_any(cx, &items, qty)
            }
            BankAction::WithdrawTo { withdrawals } => {
                let next = withdrawals
                    .get(usize::from(self.withdraw_index))
                    .map(|w| (w.id, Arc::clone(&w.name), w.target));
                self.poll_act_withdraw_to(cx, next)
            }
            BankAction::Deposit { .. }
            | BankAction::DepositAll { .. }
            | BankAction::DepositProducts { .. }
            | BankAction::DepositCapacity { .. } => self.poll_act_deposit(cx),
            BankAction::Close => unreachable!("close is handled before opening"),
        }
    }

    fn poll_act_withdraw(
        &mut self,
        cx: &mut ActionContext<'_>,
        item_id: i32,
        item_name: Arc<str>,
        qty: i32,
    ) -> PhaseStep {
        let Some(view) = HeldView::read(cx, item_id) else {
            return PhaseStep::Pending;
        };
        let goal = WithdrawGoal::exact_at_least(
            item_id,
            item_name,
            item_id,
            qty,
            view.available,
            view.held,
            self.session,
        );
        match ops::withdraw_progress(&goal, view.held, view.full, self.same_session(cx)) {
            Progress::Complete => return PhaseStep::Ready(Ok(self.receipt(true))),
            Progress::SessionGone => {
                return self.try_session_lost(cx, "bank closed during withdraw");
            }
            Progress::Incomplete | Progress::PackFull | Progress::OverTarget => {}
        }
        let reason = match self.click_withdraw(cx, &goal, view.held) {
            Poll::Pending => return PhaseStep::Pending,
            Poll::Ready(Err(error)) => return PhaseStep::Ready(Err(error)),
            Poll::Ready(Ok(Clicked::Sent)) => return PhaseStep::Pending,
            Poll::Ready(Ok(Clicked::Closed)) => {
                return self.try_session_lost(cx, "bank closed during withdraw");
            }
            Poll::Ready(Ok(Clicked::NoStock)) => "bank lacks requested item",
            Poll::Ready(Ok(Clicked::NoOp)) => "bank item has no compatible withdraw action",
        };
        // `partial_ok` takes the incomplete receipt; an unmet exact target is
        // never reported complete.
        if self.request.partial_ok {
            PhaseStep::Ready(Ok(self.receipt(false)))
        } else {
            PhaseStep::Ready(Err(ActionError::Failed(Arc::from(reason))))
        }
    }

    fn poll_act_withdraw_any(
        &mut self,
        cx: &mut ActionContext<'_>,
        items: &[BankItem],
        qty: i32,
    ) -> PhaseStep {
        let snapshot = cx.snapshot();
        // A legal tier already carried — worn or held — is the loadout
        // satisfied; never withdraw a second one (design-bank-snapshot §6 bug 15).
        let stock = snapshot.stock();
        if stock.pack.is_none() {
            return PhaseStep::Pending;
        }
        if items.iter().any(|item| {
            stock.holds(item.id, qty) == Truth::True || stock.has(item.id, qty) == Truth::True
        }) {
            return PhaseStep::Ready(Ok(self.receipt(true)));
        }
        let Some(bank) = snapshot.bank() else {
            return self.try_session_lost(cx, "bank closed during tier withdraw");
        };
        let Some((item_id, item_name)) = items.iter().find_map(|item| {
            bank.value
                .iter()
                .any(|row| row.def.id == item.id && row.count > 0)
                .then(|| (item.id, Arc::clone(&item.name)))
        }) else {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank lacks every permitted loadout tier",
            ))));
        };
        let Some(view) = HeldView::read(cx, item_id) else {
            return PhaseStep::Pending;
        };
        let goal = WithdrawGoal::exact_at_least(
            item_id,
            item_name,
            item_id,
            qty,
            view.available,
            view.held,
            self.session,
        );
        if ops::withdraw_progress(&goal, view.held, view.full, self.same_session(cx))
            == Progress::SessionGone
        {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank closed during tier withdraw",
            ))));
        }
        match self.click_withdraw(cx, &goal, view.held) {
            Poll::Pending => PhaseStep::Pending,
            Poll::Ready(Err(error)) => PhaseStep::Ready(Err(error)),
            Poll::Ready(Ok(Clicked::Sent)) => PhaseStep::Pending,
            Poll::Ready(Ok(Clicked::Closed)) => {
                self.try_session_lost(cx, "bank closed during tier withdraw")
            }
            Poll::Ready(Ok(Clicked::NoStock | Clicked::NoOp)) => PhaseStep::Ready(Err(
                ActionError::Failed(Arc::from("bank item has no compatible withdraw action")),
            )),
        }
    }

    fn poll_act_withdraw_to(
        &mut self,
        cx: &mut ActionContext<'_>,
        next: Option<(i32, Arc<str>, i32)>,
    ) -> PhaseStep {
        let Some((item_id, item_name, target)) = next else {
            return PhaseStep::Ready(Ok(self.receipt(!self.withdraw_short)));
        };
        let Some(view) = HeldView::read(cx, item_id) else {
            return PhaseStep::Pending;
        };
        let goal = WithdrawGoal::exact_equal(
            item_id,
            item_name,
            item_id,
            target,
            view.available,
            view.held,
            self.session,
        );
        match ops::withdraw_progress(&goal, view.held, view.full, self.same_session(cx)) {
            Progress::Complete => {
                self.withdraw_index = self.withdraw_index.saturating_add(1);
                return PhaseStep::Continue;
            }
            Progress::OverTarget => return PhaseStep::Ready(Ok(self.receipt(false))),
            Progress::SessionGone => {
                return self.try_session_lost(cx, "bank closed during exact withdraw");
            }
            Progress::Incomplete | Progress::PackFull => {}
        }
        match self.click_withdraw(cx, &goal, view.held) {
            Poll::Pending => PhaseStep::Pending,
            Poll::Ready(Err(error)) => PhaseStep::Ready(Err(error)),
            Poll::Ready(Ok(Clicked::Sent)) => PhaseStep::Pending,
            Poll::Ready(Ok(Clicked::Closed)) => {
                self.try_session_lost(cx, "bank closed during exact withdraw")
            }
            // A row the bank cannot supply does not stop the batch: the rest
            // is withdrawn on this same open bank and the receipt reports the
            // batch incomplete.
            Poll::Ready(Ok(Clicked::NoStock | Clicked::NoOp)) => {
                self.withdraw_short = true;
                self.withdraw_index = self.withdraw_index.saturating_add(1);
                PhaseStep::Continue
            }
        }
    }

    fn poll_act_deposit(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        let snapshot = cx.snapshot();
        let pack = snapshot.inventory().map(|rows| rows.value);
        if matches!(
            self.request.action,
            BankAction::DepositProducts { .. } | BankAction::DepositCapacity { .. }
        ) {
            match self.protected_unchanged(pack) {
                Some(true) => {}
                Some(false) => {
                    return PhaseStep::Ready(Err(ActionError::Blocked(Arc::from(
                        "protected inventory changed during bank deposit",
                    ))));
                }
                None => return PhaseStep::Pending,
            }
        }
        // A deposit the lost session applied is credited from the new session's
        // pack before this session chooses a click: the owed capacity delta and
        // the deposited tally continue, never restart.
        if self.in_flight.is_some() {
            let Some(pack) = pack else {
                return PhaseStep::Pending;
            };
            self.reconcile_in_flight(cx, pack);
        }
        let side = snapshot.bank_side().map(|rows| rows.value);
        if let BankAction::DepositCapacity { slots, .. } = &self.request.action {
            if self.capacity_freed >= *slots {
                return PhaseStep::Ready(Ok(self.receipt(true)));
            }
        }
        let view_wait_expired = self.view_armed && self.deadline_reached(cx.evidence().tick);
        let scan = if let BankAction::DepositCapacity {
            keep, extra_keep, ..
        } = &self.request.action
        {
            ops::deposit_capacity_next(keep, *extra_keep, side, pack, self.same_session(cx))
        } else {
            let spec = deposit_spec(&self.request.action, self.best_effort_skipped)
                .expect("deposit actions have a deposit spec");
            ops::deposit_next(&spec, side, pack, view_wait_expired, self.same_session(cx))
        };
        match scan {
            DepositScan::WaitView => {
                if pack.is_some() && matches!(self.request.action, BankAction::DepositAll { .. }) {
                    if !self.view_armed {
                        self.view_armed = true;
                        self.arm_deadline(cx.evidence().tick, SIDE_VIEW_TICKS);
                    }
                } else {
                    if self.deadline.is_none() {
                        self.arm_deadline(cx.evidence().tick, SIDE_VIEW_TICKS);
                    }
                    if self.deadline_reached(cx.evidence().tick) {
                        return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                            "bank deposit view did not post",
                        ))));
                    }
                }
                PhaseStep::Pending
            }
            DepositScan::ViewExpired => PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank deposit view did not post",
            )))),
            DepositScan::Done => {
                let complete = match &self.request.action {
                    BankAction::DepositCapacity { slots, .. } => self.capacity_freed >= *slots,
                    _ => true,
                };
                PhaseStep::Ready(Ok(self.receipt(complete)))
            }
            DepositScan::SessionGone => self.try_session_lost(cx, "bank closed during deposit"),
            DepositScan::MissingRequired => PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "inventory products remain without a safe matching bank-side deposit operation",
            )))),
            DepositScan::Click(click) => self.emit_deposit_click(cx, click, side, pack),
        }
    }

    fn emit_deposit_click(
        &mut self,
        cx: &mut ActionContext<'_>,
        click: ops::DepositClick,
        side: Option<&[api::snapshot::ItemView]>,
        pack: Option<&[api::snapshot::ItemView]>,
    ) -> PhaseStep {
        if self.deposits >= MAX_DEPOSITS {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank deposit exceeded 32 item rows",
            ))));
        }
        let Some(before) = pack.map(|rows| ops::count_id(rows, click.id)) else {
            self.phase = Phase::Act;
            return PhaseStep::Pending;
        };
        if before <= 0 {
            self.phase = Phase::Act;
            return PhaseStep::Pending;
        }
        let snapshot = cx.snapshot();
        // Content rejects any positive addition to a saturated stack
        // (`bank.rs2:88-92`). Other capacity refusals use its post-send
        // message.
        if snapshot
            .bank()
            .is_some_and(|rows| ops::count_id(rows.value, click.id) == i32::MAX)
        {
            return PhaseStep::Ready(Err(ActionError::BankDeposit(
                ops::DepositFailure::FullStack,
            )));
        }
        let before_slots = matches!(self.request.action, BankAction::DepositCapacity { .. })
            .then(|| pack.map_or(0, pack_rows));
        let option = side
            .and_then(|side| deposit_option(side, click))
            .expect("a selected deposit has its posted operation label");
        let trace = Arc::new(BankDepositTrace {
            generation: self.session,
            transfer: self.deposits + 1,
            click_tick: cx.evidence().tick,
            sequence: cx.evidence().sequence,
            id: click.id,
            slot: click.slot,
            component: click.component,
            option: Arc::from(option),
            operation: click.operation,
            main_before: before,
            side_before: side.map(|side| ops::count_id(side, click.id)),
            bank_before: snapshot
                .bank()
                .map(|rows| ops::count_id(rows.value, click.id)),
            main_revision: snapshot.inventory_packet_generation(),
            side_revision: snapshot.bank_side_packet_generation(),
        });
        let request = match crate::native::defer_budget(
            cx.emit_bank_deposit(ops::deposit_req(click, self.session), &trace),
        ) {
            Poll::Pending => return PhaseStep::Pending,
            Poll::Ready(Err(error)) => return PhaseStep::Ready(Err(error)),
            Poll::Ready(Ok(request)) => request,
        };
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Debug,
            "bank-deposit-click run={:?} bank_generation={} transfer={} request={} click_tick={} sequence={} id={} slot={} component={} option={} operation={} main_before={} side_before={:?} bank_before={:?} main_revision={:?} side_revision={:?}",
            cx.evidence().run,
            trace.generation,
            trace.transfer,
            request,
            trace.click_tick,
            trace.sequence,
            trace.id,
            trace.slot,
            trace.component,
            trace.option,
            trace.operation,
            trace.main_before,
            trace.side_before,
            trace.bank_before,
            trace.main_revision,
            trace.side_revision,
        );
        self.deposit_log = Some(Box::new(DepositLogState {
            request,
            last_observation: None,
            last_logged_tick: trace.click_tick,
            trace: Arc::clone(&trace),
            dispatch_evidence: None,
            dispatch_accepted: None,
            chat_since: None,
        }));
        self.view_armed = false;
        self.deadline = None;
        self.phase = Phase::AwaitTransfer {
            before,
            before_slots,
            item_id: click.id,
            evidence: cx.evidence(),
        };
        PhaseStep::Pending
    }

    fn poll_reconcile_deposit(
        &mut self,
        cx: &mut ActionContext<'_>,
        evidence: EvidenceStamp,
        reason: ops::DepositFailure,
    ) -> PhaseStep {
        let snapshot = cx.snapshot();
        if !self.same_session(cx) {
            if self.interrupted {
                return PhaseStep::Ready(Err(ActionError::Cancelled));
            }
            return self.try_session_lost(cx, "bank closed before the transfer settled");
        }
        // An increased bank or decreased side count without the corresponding
        // held-count fall is an applied transfer whose inventory packet is
        // still delayed. This also covers notes, whose bank destination has a
        // different id. Retain the existing transfer wait bound; never replay
        // it.
        let (bank_before, side_before) = self.deposit_log.as_ref().map_or((None, None), |state| {
            (state.trace.bank_before, state.trace.side_before)
        });
        let transfer_ahead = self.in_flight.is_some_and(|flight| {
            let bank_ahead = bank_before.is_some_and(|before| {
                snapshot
                    .bank()
                    .is_some_and(|rows| ops::count_id(rows.value, flight.item_id) > before)
            });
            let side_ahead = side_before.is_some_and(|before| {
                snapshot
                    .bank_side()
                    .is_some_and(|rows| ops::count_id(rows.value, flight.item_id) < before)
            });
            (bank_ahead || side_ahead)
                && snapshot
                    .inventory()
                    .is_some_and(|rows| ops::count_id(rows.value, flight.item_id) >= flight.before)
        });
        // Reconcile the old transfer once in Act, before rescanning.
        if cx.evidence().run == evidence.run
            && cx.evidence().sequence > evidence.sequence
            && snapshot.inventory().is_some()
            && snapshot.bank().is_some()
            && !transfer_ahead
        {
            self.deposit_log = None;
            self.phase = Phase::Act;
            return PhaseStep::Continue;
        }
        if ops::observed_wait_expired(
            evidence.tick,
            cx.evidence().tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        ) {
            return PhaseStep::Ready(Err(if self.interrupted {
                ActionError::Cancelled
            } else {
                ActionError::BankDeposit(reason)
            }));
        }
        PhaseStep::Pending
    }

    fn poll_await_transfer(
        &mut self,
        cx: &mut ActionContext<'_>,
        before: i32,
        before_slots: Option<u8>,
        item_id: i32,
        evidence: EvidenceStamp,
    ) -> PhaseStep {
        if cx.evidence().run != evidence.run || cx.evidence().sequence <= evidence.sequence {
            return PhaseStep::Pending;
        }
        if self.deposit_log.is_some() {
            return self.poll_await_logged_deposit(cx, before, before_slots, item_id, evidence);
        }
        let snapshot = cx.snapshot();
        let pack = snapshot.inventory().map(|rows| rows.value);
        let same_session = cx.evidence().run == evidence.run
            && snapshot.bank_session().is_some_and(|session| {
                session.value.open && session.value.generation == self.session
            });
        let withdrawing = matches!(
            self.request.action,
            BankAction::Withdraw { .. }
                | BankAction::WithdrawAny { .. }
                | BankAction::WithdrawTo { .. }
        );
        if !same_session {
            // Withdrawals are held targets: the new session reads the held
            // count again and owes only the remainder.
            if !withdrawing {
                self.in_flight = Some(InFlightDeposit {
                    before,
                    before_slots,
                    item_id,
                });
            }
            if self.interrupted {
                return PhaseStep::Ready(Err(ActionError::Cancelled));
            }
            return self.try_session_lost(cx, "bank closed before the transfer settled");
        }
        if matches!(
            self.request.action,
            BankAction::DepositProducts { .. } | BankAction::DepositCapacity { .. }
        ) {
            match self.protected_unchanged(pack) {
                Some(true) => {}
                Some(false) if self.interrupted => {
                    return PhaseStep::Ready(Err(ActionError::Cancelled));
                }
                Some(false) => {
                    return PhaseStep::Ready(Err(ActionError::Blocked(Arc::from(
                        "protected inventory changed during bank deposit",
                    ))));
                }
                None => return PhaseStep::Pending,
            }
        }
        // The clicked id's held count: a withdraw raises it, a deposit lowers
        // it.
        let current = pack.map(|rows| ops::count_id(rows, item_id));
        let moved = if withdrawing {
            current.is_some_and(|now| now > before)
        } else {
            current.is_some_and(|now| now < before)
        };
        if moved {
            if !withdrawing {
                let after = current.unwrap_or(before);
                self.deposited = self
                    .deposited
                    .saturating_add(before.saturating_sub(after).max(0) as u32);
            }
            if let (Some(before_slots), Some(pack)) = (before_slots, pack) {
                let freed = before_slots.saturating_sub(pack_rows(pack));
                self.capacity_freed = self.capacity_freed.saturating_add(freed);
            }
            self.phase = Phase::Act;
            return PhaseStep::Continue;
        }
        if ops::observed_wait_expired(
            evidence.tick,
            cx.evidence().tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        ) {
            return PhaseStep::Ready(Err(if self.interrupted {
                ActionError::Cancelled
            } else {
                ActionError::Failed(Arc::from("bank transfer did not settle"))
            }));
        }
        PhaseStep::Pending
    }

    fn poll_await_logged_deposit(
        &mut self,
        cx: &mut ActionContext<'_>,
        before: i32,
        before_slots: Option<u8>,
        item_id: i32,
        evidence: EvidenceStamp,
    ) -> PhaseStep {
        match self.await_deposit_transfer(cx, before, before_slots, item_id, evidence) {
            Ok(TransferWait::Settled) => {
                self.phase = Phase::Act;
                PhaseStep::Continue
            }
            Ok(TransferWait::Pending) => PhaseStep::Pending,
            Ok(TransferWait::Retry(reason)) => {
                if reason == ops::DepositFailure::BankFull {
                    if let Some(bit) = best_effort_bank_full_bit(&self.request.action, item_id) {
                        self.best_effort_skipped |= bit;
                        self.deposit_log = None;
                        self.phase = Phase::Act;
                        api::host_log!(
                            api::hostlog::Category::BankOp,
                            api::hostlog::Level::Info,
                            "bank-deposit-skip run={:?} tick={} id={} reason=bank-full optional=1",
                            cx.evidence().run,
                            cx.evidence().tick,
                            item_id,
                        );
                        return PhaseStep::Continue;
                    }
                }
                if self.deposit_recovered {
                    return PhaseStep::Ready(Err(ActionError::BankDeposit(reason)));
                }
                self.deposit_recovered = true;
                self.in_flight = Some(InFlightDeposit {
                    before,
                    before_slots,
                    item_id,
                });
                api::host_log!(
                    api::hostlog::Category::BankOp,
                    api::hostlog::Level::Info,
                    "bank-deposit-recover run={:?} tick={} id={} reason={reason} recovery=1/1",
                    cx.evidence().run,
                    cx.evidence().tick,
                    item_id,
                );
                if let Some(state) = self.deposit_log.as_ref() {
                    cx.cancel_request(state.request);
                }
                self.phase = Phase::ReconcileDeposit {
                    evidence: cx.evidence(),
                    reason,
                };
                PhaseStep::Pending
            }
            Ok(TransferWait::SessionLost) => {
                self.in_flight = Some(InFlightDeposit {
                    before,
                    before_slots,
                    item_id,
                });
                if self.interrupted {
                    return PhaseStep::Ready(Err(ActionError::Cancelled));
                }
                self.try_session_lost(cx, "bank closed before the transfer settled")
            }
            Err(error) => PhaseStep::Ready(Err(error)),
        }
    }

    fn poll_await_close(
        &mut self,
        cx: &mut ActionContext<'_>,
        baseline: CloseBaseline,
        run: api::selected::RunKey,
    ) -> PhaseStep {
        let session = cx.snapshot().bank_session().map(|s| s.value);
        // Logged out: no session to read; the replaced login settles it
        // whatever the other facts say.
        let same_login = session.is_some() && cx.evidence().run == run;
        match ops::close_progress(
            session.is_some_and(|s| s.open),
            session.map_or(-1, |s| s.side),
            session.map_or(baseline.generation, |s| s.generation),
            baseline,
            same_login,
            self.deadline_reached(cx.evidence().tick),
        ) {
            CloseScan::Complete | CloseScan::AlreadyShut => {
                PhaseStep::Ready(Ok(self.receipt(true)))
            }
            CloseScan::Waiting | CloseScan::SideHeld => PhaseStep::Pending,
            CloseScan::SessionReplaced => PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank session replaced before the close settled",
            )))),
            CloseScan::TimedOut => {
                PhaseStep::Ready(Err(ActionError::Failed(Arc::from("bank did not close"))))
            }
        }
    }
}

struct NativeNpcContext<'a, 'frame> {
    cx: &'a mut ActionContext<'frame>,
    deadline: &'a mut Option<BankDeadline>,
    /// The core emitted a request in this step.
    sent: bool,
}

impl npc::Context for NativeNpcContext<'_, '_> {
    type Error = ActionError;

    fn bank_open(&self) -> bool {
        self.cx
            .snapshot()
            .bank_session()
            .is_some_and(|session| session.value.open)
    }

    fn bank_loaded(&self) -> bool {
        self.cx.snapshot().bank().is_some()
    }

    fn chat(&self) -> npc::Chat {
        let snapshot = self.cx.snapshot();
        let tick = self.cx.evidence().tick;
        match snapshot.chat_modal() {
            Some(chat) => npc::Chat {
                tick,
                modal: chat.value.root,
                can_continue: chat.value.continue_component_id >= 0,
            },
            None => npc::Chat {
                tick,
                modal: -1,
                can_continue: false,
            },
        }
    }

    fn banker(&self, name: &str, op: npc::NpcOp<'_>) -> Option<npc::Banker> {
        let snapshot = self.cx.snapshot();
        let here = snapshot.local_player()?.value.player.network;
        let npcs = snapshot.npcs()?;
        let (banker, action) = npc::banker_scan(npcs.value, here, name, op)?;
        Some(npc::Banker {
            name: banker.name.as_ref()?.clone(),
            action: action.to_owned(),
            index: i32::try_from(banker.index).ok()?,
        })
    }

    fn choice(&self, choose: &str) -> Option<i32> {
        self.cx
            .snapshot()
            .chat_options()?
            .value
            .iter()
            .position(|option| npc::option_matches(&option.text, choose))
            .and_then(|index| i32::try_from(index + 1).ok())
    }

    fn arm(&mut self, millis: u64) {
        let ticks = ops::observed_ticks_for_millis(millis);
        *self.deadline = Some(BankDeadline::after(self.cx.evidence().tick, ticks));
    }

    fn expired(&mut self) -> bool {
        (*self.deadline).is_some_and(|deadline| deadline.reached(self.cx.evidence().tick))
    }
    fn emit(&mut self, request: InteractReq) -> Result<(), Self::Error> {
        self.cx.emit(request)?;
        self.sent = true;
        Ok(())
    }
}

fn npc_intent(access: &BankStandAccess) -> Result<npc::Intent<'_>, ActionError> {
    let declared = access.bank.definition.and_then(|definition| definition.npc);
    let name: &str = match declared {
        Some(npc) => npc.name,
        None => access.name.as_deref().unwrap_or(""),
    };
    if name.trim().is_empty() {
        return Err(ActionError::Unavailable(Arc::from(
            "bank teller has no declared or packed NPC name",
        )));
    }
    let op = match declared {
        Some(npc) if !npc.op.trim().is_empty() => npc::NpcOp::Name(npc.op),
        Some(_) => {
            return Err(ActionError::Unavailable(Arc::from(
                "bank teller has no declared NPC operation",
            )));
        }
        None if access.stand_op > 0 => npc::NpcOp::Index(access.stand_op),
        None => {
            return Err(ActionError::Unavailable(Arc::from(
                "bank teller has no packed NPC action index",
            )));
        }
    };
    let choose: &str = match access
        .bank
        .definition
        .and_then(|definition| definition.choose)
    {
        Some(choose) => choose,
        None => access.choose.as_deref().unwrap_or(""),
    };
    Ok(npc::Intent { name, op, choose })
}

/// The kernel deposit spec of a deposit action, borrowed from its request:
/// a one-row deposit must move that id, deposit-all sweeps everything not
/// kept, and products must leave the pack.
fn deposit_spec(action: &BankAction, best_effort_skipped: u64) -> Option<DepositSpec<'_>> {
    match action {
        BankAction::Deposit { item } => Some(DepositSpec {
            kind: DepositKind::Required,
            keep: &[],
            keep_ids: &[],
            only: Some(std::slice::from_ref(&item.id)),
            best_effort_skipped: 0,
        }),
        BankAction::DepositAll { keep } => Some(DepositSpec {
            kind: DepositKind::UntilEmpty,
            keep: &[],
            keep_ids: keep,
            only: None,
            best_effort_skipped: 0,
        }),
        BankAction::DepositProducts { products, keep } => Some(DepositSpec {
            kind: DepositKind::Required,
            keep,
            keep_ids: &[],
            only: Some(products),
            best_effort_skipped,
        }),
        _ => None,
    }
}

fn best_effort_bank_full_bit(action: &BankAction, item_id: i32) -> Option<u64> {
    match action {
        BankAction::DepositProducts { keep, .. } => ops::best_effort_keep_bit(keep, item_id),
        _ => None,
    }
}

/// The held count, pack fullness and bank stock of one id this frame.
struct HeldView {
    held: i32,
    full: bool,
    available: i32,
}

impl HeldView {
    /// `None` until the inventory has posted.
    fn read(cx: &ActionContext<'_>, id: i32) -> Option<Self> {
        let snapshot = cx.snapshot();
        let inventory = snapshot.inventory()?.value;
        let size = snapshot
            .inventory_capacity()
            .map_or(0, |capacity| i32::from(capacity.value));
        Some(Self {
            held: ops::count_id(inventory, id),
            full: ops::pack_full(inventory, size),
            available: snapshot
                .bank()
                .map_or(0, |bank| ops::count_id(bank.value, id)),
        })
    }
}

/// What one withdraw click attempt did.
enum Clicked {
    /// The click (or the Item-mode step before it) was sent.
    Sent,
    /// The bank item table is gone.
    Closed,
    /// No bank row of the item has stock.
    NoStock,
    /// The row has no compatible withdraw op.
    NoOp,
}

/// What one deposit transfer wait observed this frame.
enum TransferWait {
    /// The held count fell: the click settled.
    Settled,
    /// Nothing terminal yet.
    Pending,
    /// The session closed or was replaced before the count fell.
    SessionLost,
    /// A refused or no-op dispatch needs a new observation and a fresh scan.
    Retry(ops::DepositFailure),
}

/// The bank session generation now, or `u64::MAX` before any session.
fn open_generation(cx: &ActionContext<'_>) -> u64 {
    cx.snapshot()
        .bank_session()
        .map_or(u64::MAX, |session| session.value.generation)
}

/// Occupied pack rows; the pack holds at most 28, so the count fits a byte.
fn pack_rows<R: ops::BankRow>(pack: &[R]) -> u8 {
    u8::try_from(pack.iter().filter(|row| row.count() > 0).count()).unwrap_or(u8::MAX)
}

impl BankMachine {
    fn arm_deadline(&mut self, start_tick: u64, tick_limit: u64) {
        self.deadline = Some(BankDeadline::after(start_tick, tick_limit));
    }

    fn deadline_reached(&self, tick: u64) -> bool {
        self.deadline.is_some_and(|deadline| deadline.reached(tick))
    }

    fn clear_wait_deadlines(&mut self) {
        self.deadline = None;
    }

    /// The stand a transfer verb can re-open its session from: an open
    /// request's own access, else the access its caller recorded.
    fn stand_access(&self) -> Option<&Arc<BankStandAccess>> {
        match &self.request.action {
            BankAction::OpenStand { access } => Some(access),
            _ => self.request.access.as_ref(),
        }
    }

    /// An open request that adopted an already-open modal and has sent no
    /// stand access of its own (every access it emits sets `opened_from`,
    /// except the opener's click on a chest lid, which is its own access and
    /// is waiting for the lid to open). That modal belongs to an earlier
    /// session or to another request, so its missing table says nothing about
    /// this request's access, and waiting on it again cannot recover: a soft
    /// reconnect (login response 15) keeps the client's modal fields but drops
    /// the item table (`client.rs:3735-3758`, `reset_packet_observations`).
    fn adopted_open_without_access(&self) -> bool {
        matches!(self.request.action, BankAction::OpenStand { .. })
            && self.opened_from.is_none()
            && !matches!(
                self.phase,
                Phase::AwaitOpen {
                    first_target: Some(_)
                }
            )
    }

    /// The open session is gone (closed, or replaced by a newer one) before
    /// this request settled. The engine closes the bank on any further
    /// client action packet or a strong-queued script (`Player.ts:760-814`,
    /// `:970-973`) and sends nothing a verb could resume on, so a transfer
    /// that knows its stand clicks it again and resumes from the live pack
    /// and table, bounded by [`MAX_BANK_REOPENS`]. Every verb reads its held
    /// counts again after the reopen: exact targets and product sweeps keep
    /// their meaning. A deposit click still in flight is kept as
    /// [`InFlightDeposit`] and credited from the new session's pack
    /// ([`Self::reconcile_in_flight`]) before any further click. An open
    /// request that sent its own access keeps its own semantics (its caller
    /// retries the stand); one that adopted a modal without sending an access
    /// clicks its stand once. That click sets `opened_from`, which bounds it.
    fn session_lost(
        &mut self,
        cx: &mut ActionContext<'_>,
        reason: &'static str,
    ) -> Result<(), ActionError> {
        let transfer = matches!(
            self.request.action,
            BankAction::Withdraw { .. }
                | BankAction::WithdrawAny { .. }
                | BankAction::WithdrawTo { .. }
                | BankAction::Deposit { .. }
                | BankAction::DepositAll { .. }
                | BankAction::DepositProducts { .. }
                | BankAction::DepositCapacity { .. }
        );
        let stand = if transfer || self.adopted_open_without_access() {
            self.stand_access().cloned()
        } else {
            None
        };
        let Some(stand) = stand else {
            return Err(ActionError::Failed(Arc::from(reason)));
        };
        if self.reopens >= MAX_BANK_REOPENS {
            api::host_log!(
                api::hostlog::Category::BankOp,
                api::hostlog::Level::Info,
                "bank-reopen run={:?} tick={} reason={reason} reopens={} limit={} result=exhausted",
                cx.evidence().run,
                cx.evidence().tick,
                self.reopens,
                MAX_BANK_REOPENS,
            );
            return Err(ActionError::Failed(Arc::from(reason)));
        }
        self.reopens = self.reopens.saturating_add(1);
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "bank-reopen run={:?} tick={} reason={reason} reopen={}/{} bank_generation={} stand={},{},{} kind={} deposited={}",
            cx.evidence().run,
            cx.evidence().tick,
            self.reopens,
            MAX_BANK_REOPENS,
            self.session,
            stand.stand_tile.x,
            stand.stand_tile.z,
            stand.stand_tile.level,
            stand.kind.as_str(),
            self.deposited,
        );
        // Per-session state only; the request, its protected counts, the
        // deposited tally and the in-flight deposit belong to the whole
        // transfer.
        self.session = 0;
        self.deposit_log = None;
        self.view_armed = false;
        self.item_mode_ensured = false;
        self.open_stage = 0;
        self.object_dialogue = ObjectDialogue::NotSent;
        self.opened_from = None;
        self.reopen_pending = true;
        self.withdraw_index = 0;
        self.withdraw_short = false;
        self.arm_deadline(cx.evidence().tick, ops::TRANSFER_OBSERVED_TICK_LIMIT);
        self.phase = Phase::Open;
        Ok(())
    }

    /// Credit what the lost session applied to the deposit that was in
    /// flight, exactly once, from the first pack of the new session: the
    /// clicked id's count fall is the deposited amount (the deposit's
    /// `UPDATE_INV` is flushed in the tick that applied it, before any later
    /// open, `World.ts:1116-1123`), and for a capacity deposit the pack's
    /// row count fall is the freed delta already delivered. A count that
    /// did not fall was not applied and the sweep resumes with nothing
    /// credited.
    fn reconcile_in_flight<R: ops::BankRow>(&mut self, cx: &ActionContext<'_>, pack: &[R]) {
        let Some(in_flight) = self.in_flight.take() else {
            return;
        };
        let after = ops::count_id(pack, in_flight.item_id);
        let fell = in_flight.before.saturating_sub(after).max(0);
        let freed = in_flight.before_slots.map_or(0, |before_slots| {
            before_slots.saturating_sub(pack_rows(pack))
        });
        if fell > 0 {
            self.deposited = self.deposited.saturating_add(fell as u32);
            self.capacity_freed = self.capacity_freed.saturating_add(freed);
            self.deposits = self.deposits.saturating_add(1);
        }
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "bank-reopen-reconcile run={:?} tick={} bank_generation={} id={} before={} after={} credited={} freed={} deposited={} capacity_freed={}",
            cx.evidence().run,
            cx.evidence().tick,
            self.session,
            in_flight.item_id,
            in_flight.before,
            after,
            fell,
            freed,
            self.deposited,
            self.capacity_freed,
        );
    }
    fn await_deposit_transfer(
        &mut self,
        cx: &mut ActionContext<'_>,
        before: i32,
        before_slots: Option<u8>,
        item_id: i32,
        evidence: EvidenceStamp,
    ) -> Result<TransferWait, ActionError> {
        let (dispatched, accepted, chat_since) = {
            let Some(state) = self.deposit_log.as_mut() else {
                return Ok(TransferWait::Pending);
            };
            if state.dispatch_evidence.is_none() {
                if let Some(receipt) = cx.interaction_receipt(state.request).copied() {
                    state.dispatch_evidence = Some(receipt.evidence);
                    state.dispatch_accepted = Some(
                        receipt.accepted
                            && receipt.evidence.run == evidence.run
                            && receipt.evidence.sequence >= evidence.sequence,
                    );
                    state.chat_since = Some(receipt.chat_since);
                }
            }
            (
                state.dispatch_evidence.unwrap_or(evidence),
                state.dispatch_accepted,
                state.chat_since,
            )
        };
        let stamp = cx.evidence();
        let snapshot = cx.snapshot();
        let pack = snapshot.inventory().map(|rows| rows.value);
        let main_now = pack.map(|rows| ops::count_id(rows, item_id));
        let side_now = snapshot
            .bank_side()
            .map(|rows| ops::count_id(rows.value, item_id));
        let bank_now = snapshot
            .bank()
            .map(|rows| ops::count_id(rows.value, item_id));
        let main_revision = snapshot.inventory_packet_generation();
        let side_revision = snapshot.bank_side_packet_generation();
        let observation = DepositObservationKey {
            main_now,
            side_now,
            bank_now,
            main_revision,
            side_revision,
        };
        let same_session = stamp.run == evidence.run
            && snapshot.bank_session().is_some_and(|session| {
                session.value.open && session.value.generation == self.session
            });
        let protected = if matches!(
            self.request.action,
            BankAction::DepositProducts { .. } | BankAction::DepositCapacity { .. }
        ) {
            self.protected_unchanged(pack)
        } else {
            Some(true)
        };
        let moved = main_now.is_some_and(|now| now < before);
        let timed_out = ops::observed_wait_expired(
            dispatched.tick,
            stamp.tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        );
        let click_main_revision = self
            .deposit_log
            .as_ref()
            .expect("deposit transfer carries its click trace")
            .trace
            .main_revision;
        let main_revision_advanced =
            click_main_revision.is_some_and(|click| main_revision.is_some_and(|now| now > click));
        let content_refusal = if accepted == Some(true) {
            chat_since.and_then(|since| {
                snapshot
                    .chat_lines(since)?
                    .value
                    .iter()
                    .filter(|line| line.type_ == 0 && line.username.is_none())
                    .find_map(|line| ops::deposit_content_refusal(&line.text))
            })
        } else {
            None
        };
        let decision = if !same_session {
            "session-gone"
        } else if protected == Some(false) {
            "protected-inventory-changed"
        } else if protected == Some(true) && moved {
            "settled-count-fell"
        } else if content_refusal.is_some() {
            "content-refused"
        } else if accepted == Some(false) {
            "dispatch-refused"
        } else if timed_out {
            "timeout-no-count-fall"
        } else if protected.is_none() || !main_revision_advanced {
            "pending-stale-evidence"
        } else {
            "pending-count-unchanged"
        };
        let terminal = !same_session
            || protected == Some(false)
            || timed_out
            || content_refusal.is_some()
            || accepted == Some(false)
            || (protected == Some(true) && moved);

        self.log_deposit_observation(stamp, observation, same_session, decision, terminal);
        if !same_session {
            self.log_deposit_result(
                stamp,
                observation,
                "aborted",
                "session-gone",
                api::hostlog::Level::Debug,
            );
            return Ok(TransferWait::SessionLost);
        }
        if protected == Some(false) {
            self.log_deposit_result(
                stamp,
                observation,
                "blocked",
                "protected-inventory-changed",
                api::hostlog::Level::Debug,
            );
            return Err(ActionError::Blocked(Arc::from(
                "protected inventory changed during bank deposit",
            )));
        }
        if protected == Some(true) && moved {
            self.log_deposit_result(
                stamp,
                observation,
                "settled",
                "main-count-fell",
                api::hostlog::Level::Debug,
            );
            let after = main_now.unwrap_or(before);
            self.deposited = self
                .deposited
                .saturating_add(before.saturating_sub(after).max(0) as u32);
            if let (Some(before_slots), Some(pack)) = (before_slots, pack) {
                let freed = before_slots.saturating_sub(pack_rows(pack));
                self.capacity_freed = self.capacity_freed.saturating_add(freed);
            }
            self.deposits = self.deposits.saturating_add(1);
            self.deposit_log = None;
            return Ok(TransferWait::Settled);
        }
        if let Some(reason) = content_refusal {
            self.log_deposit_result(
                stamp,
                observation,
                "blocked",
                "content-refused",
                api::hostlog::Level::Info,
            );
            if reason == ops::DepositFailure::BankFull
                && best_effort_bank_full_bit(&self.request.action, item_id).is_some()
            {
                return Ok(TransferWait::Retry(ops::DepositFailure::BankFull));
            }
            return Err(ActionError::BankDeposit(reason));
        }
        if accepted == Some(false) {
            self.log_deposit_result(
                stamp,
                observation,
                "recover",
                "dispatch-refused",
                api::hostlog::Level::Info,
            );
            return Ok(TransferWait::Retry(ops::DepositFailure::DispatchRefused));
        }
        if timed_out {
            self.log_deposit_result(
                stamp,
                observation,
                "timeout",
                "no-main-count-fall",
                api::hostlog::Level::Info,
            );
            return Ok(TransferWait::Retry(if accepted.is_none() {
                ops::DepositFailure::DispatchMissing
            } else {
                ops::DepositFailure::NoCountFall
            }));
        }
        Ok(TransferWait::Pending)
    }

    fn log_deposit_observation(
        &mut self,
        stamp: EvidenceStamp,
        observation: DepositObservationKey,
        same_session: bool,
        decision: &str,
        terminal: bool,
    ) {
        let Some(state) = self.deposit_log.as_mut() else {
            return;
        };
        let fresh = stamp.tick > state.last_logged_tick;
        if !terminal && !fresh && state.last_observation == Some(observation) {
            return;
        }
        let trace = &state.trace;
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Debug,
            "bank-deposit-observe run={:?} bank_generation={} transfer={} request={} click_tick={} tick={} sequence={} fresh={} id={} main_before={} main_now={:?} side_now={:?} bank_now={:?} main_revision={:?} side_revision={:?} same_session={} elapsed_observed_ticks={} decision={}",
            stamp.run,
            trace.generation,
            trace.transfer,
            state.request,
            trace.click_tick,
            stamp.tick,
            stamp.sequence,
            fresh,
            trace.id,
            trace.main_before,
            observation.main_now,
            observation.side_now,
            observation.bank_now,
            observation.main_revision,
            observation.side_revision,
            same_session,
            stamp.tick.saturating_sub(trace.click_tick),
            decision,
        );
        state.last_observation = Some(observation);
        state.last_logged_tick = stamp.tick;
    }

    fn log_deposit_result(
        &self,
        stamp: EvidenceStamp,
        observation: DepositObservationKey,
        result: &str,
        reason: &str,
        level: api::hostlog::Level,
    ) {
        let Some(state) = self.deposit_log.as_ref() else {
            return;
        };
        let trace = &state.trace;
        api::host_log!(
            api::hostlog::Category::BankOp,
            level,
            "bank-deposit-result run={:?} bank_generation={} transfer={} request={} click_tick={} tick={} id={} slot={} component={} option={} operation={} main_before={} main_now={:?} side_now={:?} bank_now={:?} elapsed_observed_ticks={} result={} reason={}",
            stamp.run,
            trace.generation,
            trace.transfer,
            state.request,
            trace.click_tick,
            stamp.tick,
            trace.id,
            trace.slot,
            trace.component,
            trace.option,
            trace.operation,
            trace.main_before,
            observation.main_now,
            observation.side_now,
            observation.bank_now,
            stamp.tick.saturating_sub(trace.click_tick),
            result,
            reason,
        );
    }

    fn same_session(&self, cx: &ActionContext<'_>) -> bool {
        cx.snapshot()
            .bank_session()
            .is_some_and(|session| session.value.open && session.value.generation == self.session)
    }

    /// Send the kernel's next click toward `goal`, after selecting Item mode
    /// once in a session not already known to be in Item mode.
    fn click_withdraw(
        &mut self,
        cx: &mut ActionContext<'_>,
        goal: &WithdrawGoal,
        held: i32,
    ) -> Poll<Result<Clicked, ActionError>> {
        let request = {
            let snapshot = cx.snapshot();
            let Some(bank) = snapshot.bank() else {
                return Poll::Ready(Ok(Clicked::Closed));
            };
            let Some(row) = bank
                .value
                .iter()
                .find(|row| row.def.id == goal.bank_item_id && row.count > 0)
            else {
                return Poll::Ready(Ok(Clicked::NoStock));
            };
            let Some(request) = ops::withdraw_click(row, ops::withdraw_remaining(goal, held), goal)
            else {
                return Poll::Ready(Ok(Clicked::NoOp));
            };
            request
        };
        if !self.item_mode_ensured && cx.bank_item_mode(self.session) {
            self.item_mode_ensured = true;
        }
        if !self.item_mode_ensured {
            let request_id = std::task::ready!(crate::native::defer_budget(
                cx.emit(ops::note_req(NoteIntent::Item))
            ))?;
            let evidence = cx.evidence();

            self.phase = Phase::AwaitNoteMode {
                request_id,
                evidence,
            };
            return Poll::Ready(Ok(Clicked::Sent));
        }
        std::task::ready!(crate::native::defer_budget(cx.emit(request)))?;

        self.phase = Phase::AwaitTransfer {
            before: held,
            before_slots: None,
            item_id: goal.lands_as_id,
            evidence: cx.evidence(),
        };
        Poll::Ready(Ok(Clicked::Sent))
    }

    fn protected_unchanged<R: ops::BankRow>(&self, inventory: Option<&[R]>) -> Option<bool> {
        let inventory = inventory?;
        Some(match &self.protected_before {
            ProtectedCounts::Products(before) => {
                let keep = match &self.request.action {
                    BankAction::DepositProducts { keep, .. } => keep.as_ref(),
                    _ => &[],
                };
                before.iter().all(|before| {
                    let current = ops::count_id(inventory, before.id);
                    let minimum = keep
                        .iter()
                        .filter(|rule| rule.id() == before.id)
                        .find_map(|rule| rule.minimum_count());
                    minimum.map_or(current == before.count, |minimum| current >= minimum)
                })
            }
            ProtectedCounts::Capacity(before) => {
                let BankAction::DepositCapacity {
                    keep, extra_keep, ..
                } = &self.request.action
                else {
                    unreachable!("capacity counts belong to a capacity request");
                };
                before
                    .iter()
                    .filter(|row| row.count > 0)
                    .all(|row| ops::count_id(inventory, row.id) == row.count)
                    && inventory
                        .iter()
                        .filter(|row| {
                            row.count() > 0
                                && (keep.contains(&row.id()) || *extra_keep == Some(row.id()))
                        })
                        .all(|row| {
                            before
                                .iter()
                                .any(|prior| prior.count > 0 && prior.id == row.id())
                        })
            }
        })
    }

    pub(crate) fn interrupt(&mut self) {
        self.interrupted = true;
    }

    pub(crate) fn transfer_in_flight(&self) -> bool {
        matches!(
            self.phase,
            Phase::AwaitTransfer { .. } | Phase::ReconcileDeposit { .. }
        )
    }

    fn receipt(&self, complete: bool) -> BankReceipt {
        BankReceipt {
            complete,
            deposited: self.deposited,
        }
    }
}

pub struct Select {
    request: Option<BankPickRequest>,
    request_id: Option<u64>,
    immediate: Option<SelectedBank>,
    fallback: Option<SelectFallback>,
}

impl Select {
    pub(crate) fn prereq_allow(
        &self,
        cx: &ActionContext<'_>,
    ) -> Option<crate::native::PrereqAllow> {
        let receipt = cx.bank_pick_receipt(self.request_id?)?;
        match &receipt.outcome {
            BankPickOutcome::NeedsStep { allow, .. } => Some(*allow),
            BankPickOutcome::Selected(_)
            | BankPickOutcome::NoCandidate { .. }
            | BankPickOutcome::Refused { .. } => None,
        }
    }

    pub(crate) fn no_candidate(&self, cx: &ActionContext<'_>) -> bool {
        self.fallback.is_none()
            && self
                .request_id
                .and_then(|id| cx.bank_pick_receipt(id))
                .is_some_and(|receipt| {
                    matches!(&receipt.outcome, BankPickOutcome::NoCandidate { .. })
                })
    }

    /// Keep the typed terminal until each caller applies its existing result contract.
    pub(crate) fn poll_outcome(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<BankPickOutcome, ActionError>> {
        if let Some(selected) = self.immediate.take() {
            return Poll::Ready(Ok(BankPickOutcome::Selected(selected)));
        }
        if let Some(receipt) = self.request_id.and_then(|id| cx.bank_pick_receipt(id)) {
            if let (BankPickOutcome::NoCandidate { .. }, Some(fallback)) =
                (&receipt.outcome, self.fallback.take())
            {
                return Poll::Ready(Ok(BankPickOutcome::Selected(fallback.selected)));
            }
            return Poll::Ready(Ok(receipt.outcome.clone()));
        }
        if self
            .fallback
            .as_ref()
            .and_then(|fallback| fallback.deadline)
            .is_some_and(|deadline| deadline.reached(cx.evidence().tick))
        {
            return Poll::Ready(Err(ActionError::Blocked(Arc::from(
                "bank selection timed out",
            ))));
        }
        if self.request_id.is_none() {
            let Some(request) = self.request.take() else {
                return Poll::Ready(Err(ActionError::Stale));
            };
            return match cx.bank_pick(request) {
                Ok(request_id) => {
                    self.request_id = Some(request_id);
                    // The bound counts from the dispatch, the host job's start.
                    if let Some(fallback) = self.fallback.as_mut() {
                        fallback.deadline = Some(BankDeadline::after(
                            cx.evidence().tick,
                            SELECT_FALLBACK_TICKS,
                        ));
                    }
                    Poll::Pending
                }
                Err(error) => Poll::Ready(Err(error)),
            };
        }
        Poll::Pending
    }
}

struct SelectFallback {
    selected: SelectedBank,
    /// Set when the pick request is dispatched; none before.
    deadline: Option<BankDeadline>,
}

impl Select {
    pub(crate) fn begin_with_mage_wilderness(
        args: SelectArgs,
        allow_mage_wilderness: bool,
        cx: &mut ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        Self::start(args, None, allow_mage_wilderness, cx)
    }

    /// Begins a pick. `avoid` is a bank to leave out of the candidates
    /// (see [`SelectOtherArgs::avoid`]).
    fn start(
        args: SelectArgs,
        avoid: Option<u16>,
        allow_mage_wilderness: bool,
        cx: &mut ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        let snapshot = cx.snapshot();
        let stats = snapshot.stats().map_or(&[][..], |rows| rows.value);
        let quests = snapshot.quest_statuses().map_or(&[][..], |rows| rows.value);
        let selector = BankSelector::new(Arc::clone(&args.facts), args.preferences);
        let mut eligible = selector.eligible_indices(stats, quests);
        let explicit_bank = args
            .explicit
            .as_deref()
            .and_then(|name| selector.named(name, stats, quests));
        if let Some(avoid) = avoid.filter(|_| explicit_bank.is_none()) {
            if eligible.iter().any(|&index| index != avoid) {
                eligible.retain(|&index| index != avoid);
            }
        }
        let explicit_unavailable = args.explicit.is_some() && explicit_bank.is_none();
        if args.allow_air_fallback {
            eligible.sort_by_key(|&index| {
                air_distance_squared(args.from, args.facts.banks()[usize::from(index)].air_tile())
            });
        }
        let eligible: Arc<[u16]> = Arc::from(eligible);
        if eligible.is_empty() || explicit_unavailable {
            return Ok(Self {
                request: None,
                request_id: None,
                immediate: Some(SelectedBank::no_candidate()),
                fallback: None,
            });
        }
        let fallback = if args.allow_air_fallback {
            explicit_bank
                .or_else(|| eligible.first().copied())
                .map(|bank_index| SelectFallback {
                    selected: SelectedBank {
                        bank_index,
                        access_tile: args.facts.banks()[usize::from(bank_index)].air_tile(),
                        kind: PickKind::AirFallback,
                        access: None,
                        assessment: None,
                    },
                    deadline: None,
                })
        } else {
            None
        };
        Ok(Self {
            request: Some(BankPickRequest {
                facts: args.facts,
                from: args.from,
                preferences: args.preferences,
                options: args.options,
                allow_mage_wilderness,
                eligible,
                explicit_bank,
                allow_air_fallback: args.allow_air_fallback,
                return_to: args.return_to,
            }),
            request_id: None,
            immediate: None,
            fallback,
        })
    }
}

impl NativeMachine for Select {
    type Args = SelectArgs;
    type Output = SelectedBank;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Self::start(args, None, false, cx)
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        self.poll_outcome(cx).map(|result| {
            result.and_then(|outcome| match outcome {
                BankPickOutcome::Selected(selected) => Ok(selected),
                BankPickOutcome::NeedsStep { gates, .. } => Err(ActionError::NeedsStep(gates)),
                BankPickOutcome::NoCandidate { detail } => Err(ActionError::Failed(detail)),
                BankPickOutcome::Refused { denial, .. } => Err(bank_pick_refused(denial)),
            })
        })
    }

    fn cancel(&mut self) {}
}

/// One typed off-pump service pick, without a service owner's retry policy.
///
/// The host applies the run/request fence and returns an explicit undecided
/// outcome on refusal or expiry. Owners decide whether that outcome merits a
/// retry; this machine never substitutes an air-nearest result.
pub struct SelectService {
    request: Option<ServicePickRequest>,
    request_id: Option<u64>,
    immediate: Option<ServicePickOutcome>,
    coin_reserve: i32,
}

impl SelectService {
    pub(crate) fn begin_reserving_coins(request: ServicePickRequest, coin_reserve: i32) -> Self {
        let immediate = if request.kind != request.facts.kind() {
            Some(ServicePickOutcome::NotSettled)
        } else if request.eligible.is_empty() {
            Some(ServicePickOutcome::NoCandidate)
        } else {
            None
        };
        Self {
            request: immediate.is_none().then_some(request),
            request_id: None,
            immediate,
            coin_reserve,
        }
    }
}

impl NativeMachine for SelectService {
    type Args = ServicePickRequest;
    type Output = ServicePickOutcome;

    fn begin(request: Self::Args, _: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Ok(Self::begin_reserving_coins(request, 0))
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        if let Some(outcome) = self.immediate.take() {
            return Poll::Ready(Ok(outcome));
        }
        if let Some(receipt) = self.request_id.and_then(|id| cx.service_pick_receipt(id)) {
            return Poll::Ready(Ok(receipt.outcome.clone()));
        }
        if self.request_id.is_none() {
            let Some(request) = self.request.take() else {
                return Poll::Ready(Err(ActionError::Stale));
            };
            return match cx.service_pick_reserving_coins(request, self.coin_reserve) {
                Ok(request_id) => {
                    self.request_id = Some(request_id);
                    Poll::Pending
                }
                Err(error) => Poll::Ready(Err(error)),
            };
        }
        Poll::Pending
    }

    fn cancel(&mut self) {
        self.request = None;
        self.request_id = None;
        self.immediate = None;
    }
}

/// The arguments of a pick that leaves one bank out.
#[derive(Debug, Clone)]
pub struct SelectOtherArgs {
    pub select: SelectArgs,
    /// A bank whose access the owner could not walk to. The pick drops it
    /// from its candidates when another bank is eligible and the owner named
    /// no bank. Otherwise it keeps the bank, so the pick never ends empty
    /// because of this request.
    pub avoid: u16,
}

/// A [`Select`] that leaves out the bank whose access the owner could not
/// reach (the Gatherer's second access recovery).
pub struct SelectOther {
    pick: Select,
}

impl SelectOther {
    pub(crate) fn prereq_allow(
        &self,
        cx: &ActionContext<'_>,
    ) -> Option<crate::native::PrereqAllow> {
        self.pick.prereq_allow(cx)
    }
}

impl NativeMachine for SelectOther {
    type Args = SelectOtherArgs;
    type Output = SelectedBank;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Ok(Self {
            pick: Select::start(args.select, Some(args.avoid), false, cx)?,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        self.pick.poll(cx)
    }

    fn cancel(&mut self) {
        self.pick.cancel();
    }
}

pub struct Open {
    core: BankMachine,
}

impl NativeMachine for Open {
    type Args = OpenArgs;
    type Output = ();

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let bank = args.access.bank;
        let core = BankMachine::begin(
            BankRequest {
                bank: Some(bank),
                action: BankAction::OpenStand {
                    access: args.access,
                },
                partial_ok: false,
                access: None,
            },
            cx,
        )?;
        Ok(Self { core })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        match self.core.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(_)) => Poll::Ready(Ok(())),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }

    fn cancel(&mut self) {
        self.core.cancel();
    }
}

pub struct Deposit {
    core: BankMachine,
}

impl NativeMachine for Deposit {
    type Args = DepositArgs;
    type Output = u32;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let core = BankMachine::begin(
            BankRequest {
                bank: None,
                action: BankAction::DepositProducts {
                    products: Arc::clone(&args.products),
                    keep: args.keep,
                },
                partial_ok: false,
                access: args.access,
            },
            cx,
        )?;
        Ok(Self { core })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        match self.core.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(receipt)) => Poll::Ready(Ok(receipt.deposited)),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }

    fn cancel(&mut self) {
        self.core.cancel();
    }
    fn interrupt(&mut self) {
        self.core.interrupt();
    }
}

impl Deposit {
    pub(crate) fn transfer_in_flight(&self) -> bool {
        self.core.transfer_in_flight()
    }
}

pub struct Withdraw {
    core: BankMachine,
}

impl NativeMachine for Withdraw {
    type Args = WithdrawArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let core = BankMachine::begin(
            BankRequest {
                bank: None,
                action: BankAction::WithdrawTo {
                    withdrawals: args.withdrawals,
                },
                partial_ok: false,
                access: args.access,
            },
            cx,
        )?;
        Ok(Self { core })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        match self.core.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(receipt)) => Poll::Ready(Ok(receipt.complete)),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }

    fn interrupt(&mut self) {
        self.core.interrupt();
    }

    fn cancel(&mut self) {
        self.core.cancel();
    }
}

impl Withdraw {}

pub struct Close {
    core: BankMachine,
}

impl NativeMachine for Close {
    type Args = ();
    type Output = ();

    fn begin(_: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let core = BankMachine::begin(
            BankRequest {
                bank: None,
                action: BankAction::Close,
                partial_ok: false,
                access: None,
            },
            cx,
        )?;
        Ok(Self { core })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        match self.core.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(_)) => Poll::Ready(Ok(())),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }

    fn cancel(&mut self) {
        self.core.cancel();
    }
}
