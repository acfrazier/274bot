//! Off-pump service picks over the shared service fact rows.

use crate::native::{ActionContext, ActionError, NativeMachine, WalkOptions};
use api::game_data::SelectedGameData;
use api::named_banks::NamedBankFacts;
use api::quest_progress::EvidenceStamp;
use api::selected::QuestGate;
use api::service_pick::{RouteCost, ServiceKind, ShopKeeperFacts};
use api::snapshot::WorldTile;
use std::sync::Arc;
use std::task::Poll;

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
    ShopKeeper(Arc<ShopKeeperFacts>),
    /// Ground rows are `data.obj_spawns()`. The host owns their stand tiles,
    /// which it resolves once for each loaded world on the first ground pick.
    GroundSpawn(Arc<SelectedGameData>),
}

impl ServiceFacts {
    /// The row domain this shared selected-content owner contains.
    pub fn kind(&self) -> ServiceKind {
        match self {
            Self::Bank(_) => ServiceKind::Bank,
            Self::ShopKeeper(_) => ServiceKind::ShopKeeper,
            Self::GroundSpawn(_) => ServiceKind::GroundSpawn,
        }
    }
}

/// One off-pump route-cost pick over the complete account-eligible row domain.
#[derive(Debug, Clone)]
pub struct ServicePickRequest {
    /// Must match `facts.kind()`; a mismatch is not a selectable domain.
    pub kind: ServiceKind,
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
        cost: RouteCost,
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
        unresolved: Option<Arc<[QuestGate]>>,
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
