//! Bank pick: the route-ranked selection of one bank, and its air fallback.

use super::deadline::BankDeadline;
use super::facts::{air_distance_squared, BankSelector};
use super::stand::BankStandAccess;
use super::BANK_PICK_HOST_WINDOW_MS;
use crate::bank::ops;
use crate::native::{
    ActionContext, ActionError, NativeMachine, PrereqAllow, WalkDenial, WalkOptions,
};
use api::named_banks::{BankPreferences, NamedBankFacts};
use api::prereq_steps::ActionableGate;
use api::quest_progress::EvidenceStamp;
use api::snapshot::{QuestStatusView, StatView, WorldTile};
use std::sync::Arc;
use std::task::Poll;

/// `Select`'s receipt deadline in observed ticks, rounded up to whole
/// production server ticks. A receipt on the bound tick still wins.
const SELECT_FALLBACK_TICKS: u64 = ops::observed_ticks_for_millis(BANK_PICK_HOST_WINDOW_MS);

const _: () = assert!(std::mem::size_of::<SelectedBank>() <= 40);
const _: () = assert!(std::mem::size_of::<BankPickReceipt>() <= 104);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PickKind {
    NearShortcut = 1,
    Reachable = 2,
    AirFallback = 3,
    NoCandidate = 4,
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
        gates: Arc<[ActionableGate]>,
        allow: PrereqAllow,
    },
    NoCandidate {
        detail: Arc<str>,
    },
    Refused {
        denial: WalkDenial,
        assessment: Option<Arc<crate::combat::risk::RouteAssessment>>,
    },
}

#[derive(Debug, Clone)]
pub struct BankPickReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub outcome: BankPickOutcome,
}

pub(crate) fn bank_pick_refused(denial: WalkDenial) -> ActionError {
    ActionError::Blocked(
        denial
            .detail
            .unwrap_or_else(|| Arc::from(denial.reason.to_string())),
    )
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

/// A bank pick over the roster that routes to the nearest reachable access.
pub struct Select {
    request: Option<BankPickRequest>,
    request_id: Option<u64>,
    immediate: Option<SelectedBank>,
    fallback: Option<SelectFallback>,
}

/// The air-nearest bank a select-only pick falls back to when routing fails.
struct SelectFallback {
    selected: SelectedBank,
    /// Set when the pick request is dispatched; none before.
    deadline: Option<BankDeadline>,
}

impl Select {
    pub(crate) fn prereq_allow(&self, cx: &ActionContext<'_>) -> Option<PrereqAllow> {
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
            return Poll::Ready(Ok(self.settled(receipt)));
        }
        if self.fallback_expired(cx) {
            return Poll::Ready(Err(ActionError::Blocked(Arc::from(
                "bank selection timed out",
            ))));
        }
        if self.request_id.is_some() {
            return Poll::Pending;
        }
        self.dispatch(cx)
    }

    /// The receipt's outcome. An undecided no-candidate result yields the air
    /// fallback this request reserved; the reservation is always consumed.
    fn settled(&mut self, receipt: &BankPickReceipt) -> BankPickOutcome {
        match (&receipt.outcome, self.fallback.take()) {
            (BankPickOutcome::NoCandidate { .. }, Some(fallback)) => {
                BankPickOutcome::Selected(fallback.selected)
            }
            _ => receipt.outcome.clone(),
        }
    }

    fn fallback_expired(&self, cx: &ActionContext<'_>) -> bool {
        self.fallback
            .as_ref()
            .and_then(|fallback| fallback.deadline)
            .is_some_and(|deadline| deadline.reached(cx.evidence().tick))
    }

    /// Sends the pick request once. The fallback bound counts from the dispatch.
    fn dispatch(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<BankPickOutcome, ActionError>> {
        let Some(request) = self.request.take() else {
            return Poll::Ready(Err(ActionError::Stale));
        };
        match cx.bank_pick(request) {
            Ok(request_id) => {
                self.request_id = Some(request_id);
                if let Some(fallback) = self.fallback.as_mut() {
                    fallback.deadline = Some(BankDeadline::after(
                        cx.evidence().tick,
                        SELECT_FALLBACK_TICKS,
                    ));
                }
                Poll::Pending
            }
            Err(error) => Poll::Ready(Err(error)),
        }
    }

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
        let selected = api::game_data::for_revision(cx.revision).ok();
        let selector = BankSelector::new(Arc::clone(&args.facts), args.preferences)
            .with_game_data(selected.as_deref());
        let (mut eligible, explicit_bank) = select_candidates(&selector, &args, stats, quests);
        if let Some(avoid) = avoid.filter(|_| explicit_bank.is_none()) {
            without_avoided(&mut eligible, avoid);
        }
        let explicit_unavailable = args.explicit.is_some() && explicit_bank.is_none();
        if args.allow_air_fallback {
            sort_air_nearest(&mut eligible, args.from, &args.facts);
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
                .map(|bank_index| air_fallback(&args.facts, bank_index))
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

/// Candidate indices and explicit lookup under the pick's air-fallback contract.
fn select_candidates(
    selector: &BankSelector,
    args: &SelectArgs,
    stats: &[StatView],
    quests: &[QuestStatusView],
) -> (Vec<u16>, Option<u16>) {
    if args.allow_air_fallback {
        let eligible = selector.eligible_indices(stats, quests);
        let explicit = args
            .explicit
            .as_deref()
            .and_then(|name| selector.named(name, stats, quests));
        (eligible, explicit)
    } else {
        let eligible = selector.route_eligible_indices(stats, quests);
        let explicit = args
            .explicit
            .as_deref()
            .and_then(|name| selector.route_named(name, stats, quests));
        (eligible, explicit)
    }
}

/// The eligible rows without the avoided bank, when another bank is eligible.
fn without_avoided(eligible: &mut Vec<u16>, avoid: u16) {
    if eligible.iter().any(|&index| index != avoid) {
        eligible.retain(|&index| index != avoid);
    }
}

/// Air-nearest first, with stable catalog ties.
fn sort_air_nearest(eligible: &mut [u16], from: WorldTile, facts: &NamedBankFacts) {
    eligible.sort_by_key(|&index| {
        air_distance_squared(from, facts.banks()[usize::from(index)].air_tile())
    });
}

fn air_fallback(facts: &NamedBankFacts, bank_index: u16) -> SelectFallback {
    SelectFallback {
        selected: SelectedBank {
            bank_index,
            access_tile: facts.banks()[usize::from(bank_index)].air_tile(),
            kind: PickKind::AirFallback,
            access: None,
            assessment: None,
        },
        deadline: None,
    }
}

fn select_result(
    result: Result<BankPickOutcome, ActionError>,
) -> Result<SelectedBank, ActionError> {
    match result? {
        BankPickOutcome::Selected(selected) => Ok(selected),
        BankPickOutcome::NeedsStep { gates, .. } => Err(ActionError::NeedsStep(gates)),
        BankPickOutcome::NoCandidate { detail } => Err(ActionError::Failed(detail)),
        BankPickOutcome::Refused { denial, .. } => Err(bank_pick_refused(denial)),
    }
}

impl NativeMachine for Select {
    type Args = SelectArgs;
    type Output = SelectedBank;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Self::start(args, None, false, cx)
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        self.poll_outcome(cx).map(select_result)
    }

    fn cancel(&mut self) {}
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
    pub(crate) fn prereq_allow(&self, cx: &ActionContext<'_>) -> Option<PrereqAllow> {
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
