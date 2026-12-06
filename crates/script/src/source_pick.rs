//! Complete-domain, route-cost selection across source kinds.

use crate::native::{ActionError, ActionHandle, NativeActions, NativeTick, WalkOptions};
use crate::native_bank::{SelectService, ServiceFacts, ServicePickOutcome, ServicePickRequest};
use api::selected::QuestGate;
use api::service_pick::{RouteCost, ServiceKind};
use api::snapshot::WorldTile;
use std::sync::Arc;
use std::task::Poll;

pub(crate) const MAX_LISTS: usize = 3;

/// The kind labels also identify one bit in [`KindSet`].
pub(crate) trait KindBit: Copy + Eq {
    fn bit(self) -> u8;
}

impl KindBit for ServiceKind {
    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

pub(crate) struct Candidates<K = ServiceKind> {
    /// In production this matches `facts.kind()`. Tests can use plain labels.
    pub kind: K,
    pub facts: ServiceFacts,
    /// The complete eligible set, air-nearest first for equal-cost ties.
    pub eligible: Arc<[u16]>,
}

/// One bit for each service kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct KindSet(u8);

impl KindSet {
    pub(crate) fn contains<K: KindBit>(self, kind: K) -> bool {
        self.0 & kind.bit() != 0
    }

    fn insert<K: KindBit>(&mut self, kind: K) {
        self.0 |= kind.bit();
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Routed<K = ServiceKind> {
    pub kind: K,
    pub index: u16,
    pub access_tile: WorldTile,
    pub cost: RouteCost,
    pub coins_spent: i32,
}

/// What the machine could not judge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Unjudged {
    /// Lists that stayed undecided after their one retry.
    pub kinds: KindSet,
    /// Rows with unknown stand coverage, across every list.
    pub rows: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Closest<K = ServiceKind> {
    /// Every list was judged in full. This row has the lowest cost.
    Proven(Routed<K>),
    /// The cheapest judged row. A cheaper row can remain unknown.
    BestKnown { best: Routed<K>, unjudged: Unjudged },
    /// Every list was empty.
    NoCandidate,
    /// Every non-empty list was judged in full, and none has a route.
    Unreachable {
        unresolved: Option<Arc<[QuestGate]>>,
    },
    /// No row routed, and at least one result remained unknown.
    Undecided { unjudged: Unjudged },
}

/// Where the search starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickOrigin {
    Player,
}

/// One list for each source kind, ordered `GroundSpawn`, `GatherSite`, `ShopKeeper`.
/// The order is also the equal-cost preference order.
pub(crate) struct ClosestSource<K: KindBit = ServiceKind> {
    lists: [Option<Candidates<K>>; MAX_LISTS],
    origin: PickOrigin,
    walk: WalkOptions,
    route_coin_reserve: i32,
    next: usize,
    retry_used: [bool; MAX_LISTS],
    active: Option<(usize, ActionHandle<SelectService>)>,
    best: Option<Routed<K>>,
    best_list: Option<usize>,
    unjudged: Unjudged,
    unresolved: Option<Arc<[QuestGate]>>,
    searched: bool,
}

impl<K: KindBit> ClosestSource<K> {
    pub(crate) fn new(
        lists: [Option<Candidates<K>>; MAX_LISTS],
        origin: PickOrigin,
        walk: WalkOptions,
        route_coin_reserve: i32,
    ) -> Self {
        Self {
            lists,
            origin,
            walk,
            next: 0,
            route_coin_reserve,
            retry_used: [false; MAX_LISTS],
            active: None,
            best: None,
            best_list: None,
            unjudged: Unjudged::default(),
            unresolved: None,
            searched: false,
        }
    }

    pub(crate) fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Poll<Result<Closest<K>, ActionError>> {
        loop {
            if let Some((list_index, handle)) = self.active.take() {
                match tick.actions.poll(&handle, &mut tick.cx) {
                    Poll::Pending => {
                        self.active = Some((list_index, handle));
                        return Poll::Pending;
                    }
                    Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                    Poll::Ready(Ok(outcome)) => {
                        if self.observe(list_index, outcome)? {
                            continue;
                        }
                        self.next = list_index + 1;
                    }
                }
            }

            while self.next < MAX_LISTS {
                let list_index = self.next;
                let Some(candidates) = self.lists[list_index].as_ref() else {
                    self.next += 1;
                    continue;
                };
                if candidates.eligible.is_empty() {
                    self.next += 1;
                    continue;
                }
                let Some(from) = tick
                    .cx
                    .may_continue_this_tick()
                    .then(|| self.origin.resolve(&tick.cx))
                    .flatten()
                else {
                    return Poll::Pending;
                };
                let handle = tick.actions.begin_with(&mut tick.cx, |_| {
                    Ok(SelectService::begin_reserving_coins(
                        ServicePickRequest {
                            kind: candidates.facts.kind(),
                            from,
                            options: self.walk,
                            facts: candidates.facts.clone(),
                            eligible: Arc::clone(&candidates.eligible),
                            prefer_order: true,
                        },
                        self.route_coin_reserve,
                    ))
                })?;
                self.active = Some((list_index, handle));
                break;
            }

            if self.active.is_some() {
                continue;
            }
            return if self.next == MAX_LISTS {
                Poll::Ready(Ok(self.finish()))
            } else {
                Poll::Pending
            };
        }
    }

    pub(crate) fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some((_, handle)) = self.active.take() {
            actions.cancel(handle);
        }
    }

    /// A `true` result repeats the same list once before advancing.
    fn observe(
        &mut self,
        list_index: usize,
        outcome: ServicePickOutcome,
    ) -> Result<bool, ActionError> {
        let candidates = self.lists[list_index]
            .as_ref()
            .expect("active source list retained");
        match outcome {
            ServicePickOutcome::Routed {
                index,
                access_tile,
                cost,
                coins_spent,
                unjudged,
            } => {
                self.validate_route(candidates, index, access_tile)?;
                let routed = Routed {
                    kind: candidates.kind,
                    index,
                    access_tile,
                    cost,
                    coins_spent,
                };
                if self.best.is_none_or(|best| {
                    cost < best.cost
                        || (cost == best.cost
                            && list_index < self.best_list.expect("best list retained"))
                }) {
                    self.best = Some(routed);
                    self.best_list = Some(list_index);
                }
                if unjudged != 0 {
                    self.unjudged.rows = self.unjudged.rows.saturating_add(unjudged);
                    self.unjudged.kinds.insert(candidates.kind);
                }
                Ok(false)
            }
            ServicePickOutcome::NoCandidate => Ok(false),
            ServicePickOutcome::NoPath {
                unresolved,
                unjudged,
            } => {
                if unjudged != 0 {
                    self.unjudged.rows = self.unjudged.rows.saturating_add(unjudged);
                    self.unjudged.kinds.insert(candidates.kind);
                } else {
                    self.searched = true;
                    if self.unresolved.is_none() {
                        self.unresolved = unresolved;
                    }
                }
                Ok(false)
            }
            ServicePickOutcome::BudgetExhausted | ServicePickOutcome::NotSettled => {
                if self.retry_used[list_index] {
                    self.unjudged.kinds.insert(candidates.kind);
                    Ok(false)
                } else {
                    self.retry_used[list_index] = true;
                    Ok(true)
                }
            }
        }
    }

    fn validate_route(
        &self,
        candidates: &Candidates<K>,
        index: u16,
        access_tile: WorldTile,
    ) -> Result<(), ActionError> {
        if !candidates.eligible.contains(&index) {
            return Err(ActionError::Stale);
        }
        let valid = match &candidates.facts {
            ServiceFacts::ShopKeeper(facts) => facts
                .rows()
                .get(usize::from(index))
                .is_some_and(|row| row.index == index && row.access().contains(&access_tile)),
            ServiceFacts::GroundSpawn(data) => data
                .obj_spawns()
                .get(usize::from(index))
                .is_some_and(|row| api::service_pick::ground_stand_is_valid(row, access_tile)),
            // Banks use the bank selector, not acquisition source lists.
            ServiceFacts::Bank(_) => false,
        };
        if valid {
            Ok(())
        } else {
            Err(ActionError::Stale)
        }
    }

    fn finish(&self) -> Closest<K> {
        let unknown = !self.unjudged.kinds.is_empty() || self.unjudged.rows != 0;
        if let Some(best) = self.best {
            if unknown {
                Closest::BestKnown {
                    best,
                    unjudged: self.unjudged,
                }
            } else {
                Closest::Proven(best)
            }
        } else if unknown {
            Closest::Undecided {
                unjudged: self.unjudged,
            }
        } else if self.searched {
            Closest::Unreachable {
                unresolved: self.unresolved.as_ref().map(Arc::clone),
            }
        } else {
            Closest::NoCandidate
        }
    }
}

impl PickOrigin {
    fn resolve(self, cx: &crate::native::ActionContext<'_>) -> Option<WorldTile> {
        match self {
            Self::Player => cx.snapshot().here().map(|here| here.value),
        }
    }
}
