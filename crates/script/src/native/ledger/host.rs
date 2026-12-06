//! Typed host work: deposit traces, host actions, custody and authority.

use super::*;

/// Typed host work retains an owner, never a frame borrow. The host must check
/// `live` again immediately before applying the work or advancing its follower.
/// Immutable evidence carried with a native deposit click until host dispatch.
#[derive(Debug, Clone)]
pub struct BankDepositTrace {
    pub generation: u64,
    pub transfer: u8,
    pub click_tick: u64,
    pub sequence: u64,
    pub id: i32,
    pub slot: i32,
    pub component: i32,
    pub option: Arc<str>,
    pub operation: i32,
    pub main_before: i32,
    pub side_before: Option<i32>,
    pub bank_before: Option<i32>,
    pub main_revision: Option<u64>,
    pub side_revision: Option<u64>,
}

pub struct HostAction {
    pub(crate) custody: HostCustody,
    pub request_id: NonZeroU64,
    pub(crate) detail: HostActionDetail,
    pub effect: HostEffect,
    pub observed_walk_outcome_seq: u64,
    pub(crate) protected_items: Option<Arc<[crate::combat::FoodReserve]>>,
}

/// Mutually exclusive dispatch data, kept within the existing outbox row.
pub(crate) enum HostActionDetail {
    None,
    Batch(NonZeroU64),
    BankDeposit(Arc<BankDepositTrace>),
    RouteCoinReserve(i32),
    BankWalk(Arc<crate::combat::risk::RouteAssessment>),
}

/// The owner of one queued host action, and the host's custody of a single
/// interaction or walk. The host takes queued work only through
/// `SlotScript::take_native_action`, which releases the custody, and it
/// records the interaction's receipt in that same observation pass. Every
/// other way out of the queue drops the action unsent: a held tick
/// (`SlotScript::seat_held_tick`, `GameplaySeat::held_tick`), a guardian
/// hold (`GameplaySeat::hold`), a seat refusal, a session reset or a
/// cancellation. Dropping armed custody marks the owner's current interaction
/// as unsent, so a machine can tell a request that still waits for an eligible
/// dispatch pass from one that no pass will ever send. A cancelled or
/// superseded request is no longer the owner's current interaction, so the
/// mark ignores it: `ActionContext::interaction_dispatch` already reports it
/// unsent from that ownership.
pub(crate) struct HostCustody {
    pub(super) owner: Arc<Owner>,
    pub(super) unsent: Option<NonZeroU64>,
}

impl HostCustody {
    /// Custody of a single interaction: the request is marked unsent if it
    /// leaves the queue other than through the host's take.
    pub(crate) fn interaction(owner: Arc<Owner>, request: NonZeroU64) -> Self {
        Self {
            owner,
            unsent: Some(request),
        }
    }

    /// Custody of a walk: the request is marked unsent if it leaves the queue
    /// other than through the host's take, so its machine can tell a route the
    /// host never armed from one that is still being followed.
    pub(crate) fn walk(owner: Arc<Owner>, request: NonZeroU64) -> Self {
        Self {
            owner,
            unsent: Some(request),
        }
    }

    /// Owner-only custody: batches, picks and assessments keep their own
    /// receipt rules.
    pub(crate) fn owner(owner: Arc<Owner>) -> Self {
        Self {
            owner,
            unsent: None,
        }
    }
}

impl Drop for HostCustody {
    fn drop(&mut self) {
        if let Some(request) = self.unsent {
            self.owner.note_unsent(request);
        }
    }
}

pub enum HostEffect {
    Interaction(InteractReq),
    Walk(WalkRequest),
    BankPick(BankPickRequest),
    /// Compute a typed service route choice under the same foreground fence.
    ServicePick(ServicePickRequest),
    AssessWalk(WalkRequest),
    ServerOrdered(crate::surface::ServerOrderedEnvelope),
}

/// A host continuation retains this fence after consuming the request payload.
/// It grants no authority after handle drop, cancellation or session rollover.
#[derive(Clone)]
pub struct HostAuthority {
    pub(super) owner: Arc<Owner>,
    pub(super) request: NonZeroU64,
    pub(super) walk: bool,
    pub(super) route_coin_reserve: i32,
    pub(super) protected_items: Option<Arc<[crate::combat::FoodReserve]>>,
}

impl HostAuthority {
    pub fn live(&self) -> bool {
        if self.walk {
            self.owner.walk_live(self.request)
        } else {
            self.owner.interaction_live(self.request)
        }
    }

    /// Observe the action owner's lifetime independently of this request.
    /// This is not dispatch authority: request continuations must use `live`.
    pub fn owner_live(&self) -> bool {
        self.owner.live()
    }

    pub fn run(&self) -> RunKey {
        self.owner.run
    }
    pub fn action_id(&self) -> NonZeroU64 {
        self.owner.id
    }
    /// Coins unavailable to the planner for this request, including replans.
    pub fn route_coin_reserve(&self) -> i32 {
        self.route_coin_reserve
    }
    /// Path counts reserved from food selection for this authorized walk.
    pub fn protected_items(&self) -> Option<&[crate::combat::FoodReserve]> {
        self.protected_items.as_deref()
    }
    /// Share the compiled Path allocation with a persistent route guard.
    pub fn clone_protected_items(&self) -> Option<Arc<[crate::combat::FoodReserve]>> {
        self.protected_items.as_ref().map(Arc::clone)
    }
    pub fn request_id(&self) -> NonZeroU64 {
        self.request
    }

    /// Revoke only this request at a real dispatch boundary in integration tests.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn cancel_request_for_test(&self) {
        self.owner.cancel_interaction(self.request);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietReadOwner {
    pub run: RunKey,
    pub action_id: NonZeroU64,
    pub request_id: NonZeroU64,
}

impl HostAction {
    pub fn batch(&self) -> u64 {
        match self.detail {
            HostActionDetail::Batch(id) => id.get(),
            _ => 0,
        }
    }

    pub fn take_bank_deposit(&mut self) -> Option<Arc<BankDepositTrace>> {
        if !matches!(self.detail, HostActionDetail::BankDeposit(_)) {
            return None;
        }
        let HostActionDetail::BankDeposit(trace) =
            std::mem::replace(&mut self.detail, HostActionDetail::None)
        else {
            unreachable!("checked deposit metadata")
        };
        Some(trace)
    }

    pub fn bank_walk_assessment(&self) -> Option<&Arc<crate::combat::risk::RouteAssessment>> {
        match &self.detail {
            HostActionDetail::BankWalk(assessment) => Some(assessment),
            _ => None,
        }
    }

    pub fn live(&self) -> bool {
        let owner = &self.custody.owner;
        match &self.effect {
            HostEffect::Interaction(_)
            | HostEffect::BankPick(_)
            | HostEffect::ServicePick(_)
            | HostEffect::AssessWalk(_) => owner.interaction_live(self.request_id),
            HostEffect::Walk(_) => owner.walk_live(self.request_id),
            HostEffect::ServerOrdered(_) => owner.batch_live(self.request_id),
        }
    }
    pub fn run(&self) -> RunKey {
        self.custody.owner.run
    }
    pub fn action_id(&self) -> NonZeroU64 {
        self.custody.owner.id
    }
    pub fn authority(&self) -> HostAuthority {
        HostAuthority {
            owner: Arc::clone(&self.custody.owner),
            request: self.request_id,
            walk: matches!(self.effect, HostEffect::Walk(_)),
            route_coin_reserve: match self.detail {
                HostActionDetail::RouteCoinReserve(count) => count,
                _ => 0,
            },
            protected_items: self.protected_items.as_ref().map(Arc::clone),
        }
    }
    /// The host has taken this action for dispatch in an eligible pass.
    pub(crate) fn release_custody(&mut self) {
        self.custody.unsent = None;
    }
}
