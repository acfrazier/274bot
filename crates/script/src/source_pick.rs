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
    #[cfg(test)]
    Tile(WorldTile),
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
    #[cfg(test)]
    sent: u8,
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
            #[cfg(test)]
            sent: 0,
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
                if !tick.cx.may_continue_this_tick() {
                    return Poll::Pending;
                }
                let Some(from) = self.origin.resolve(&tick.cx) else {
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
                #[cfg(test)]
                {
                    self.sent = self.sent.saturating_add(1);
                }
                self.active = Some((list_index, handle));
                break;
            }

            if self.active.is_some() {
                continue;
            }
            if self.next == MAX_LISTS {
                return Poll::Ready(Ok(self.finish()));
            }
            return Poll::Pending;
        }
    }

    pub(crate) fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some((_, handle)) = self.active.take() {
            actions.cancel(handle);
        }
    }

    /// Host picks started so far, for bounded-search assertions.
    #[cfg(test)]
    pub(crate) fn sent(&self) -> u8 {
        self.sent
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
            #[cfg(test)]
            Self::Tile(tile) => Some(tile),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{ledger::Ledger, HostEffect};
    use crate::quester::families::tests::with_tick_shop;
    use api::selected::ClientRevision;
    use api::service_pick::{ResolvedShopKeeper, ShopKeeperFacts};
    use api::snapshot::GameSnapshot;
    use std::task::Poll;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum FixtureKind {
        GroundSpawn,
        GatherSite,
        ShopKeeper,
    }

    impl KindBit for FixtureKind {
        fn bit(self) -> u8 {
            match self {
                Self::GroundSpawn => 1,
                Self::GatherSite => 2,
                Self::ShopKeeper => 4,
            }
        }
    }

    fn tile(x: i32) -> WorldTile {
        WorldTile {
            x,
            z: 3200,
            level: 0,
        }
    }

    fn fixture() -> (GameSnapshot, Arc<ShopKeeperFacts>) {
        let data = api::game_data::for_revision(ClientRevision::R289).expect("selected content");
        let gerrant = api::shop_facts::keepers(&data)
            .expect("keepers")
            .find(|row| row.keeper_config == "gerrant")
            .expect("gerrant");
        let harry = api::shop_facts::keepers(&data)
            .expect("keepers")
            .find(|row| row.keeper_config == "harry")
            .expect("harry");
        let rows = vec![
            ResolvedShopKeeper::new(0, gerrant, tile(3202), [tile(3201)]),
            ResolvedShopKeeper::new(1, harry, tile(3210), [tile(3209)]),
        ];
        let facts = Arc::new(ShopKeeperFacts::from_rows(rows.into_boxed_slice()));
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(crate::quester::families::tests::local_player(tile(3200)));
        (snapshot, facts)
    }

    fn candidates(
        kind: FixtureKind,
        facts: &Arc<ShopKeeperFacts>,
        eligible: &[u16],
    ) -> Candidates<FixtureKind> {
        Candidates {
            kind,
            facts: ServiceFacts::ShopKeeper(Arc::clone(facts)),
            eligible: Arc::from(eligible),
        }
    }

    fn source(lists: [Option<Candidates<FixtureKind>>; MAX_LISTS]) -> ClosestSource<FixtureKind> {
        ClosestSource::new(lists, PickOrigin::Player, WalkOptions::default(), 0)
    }

    fn pick_count(ledger: &Option<Box<Ledger>>) -> usize {
        ledger.as_ref().map_or(0, |ledger| {
            ledger
                .outbox
                .iter()
                .filter(|action| matches!(&action.effect, HostEffect::ServicePick(_)))
                .count()
        })
    }

    fn pick_request(ledger: &Option<Box<Ledger>>, ordinal: usize) -> &ServicePickRequest {
        ledger
            .as_ref()
            .expect("service-pick ledger")
            .outbox
            .iter()
            .filter_map(|action| match &action.effect {
                HostEffect::ServicePick(request) => Some(request),
                _ => None,
            })
            .nth(ordinal)
            .expect("service-pick request")
    }

    fn complete_pick(
        ledger: &mut Option<Box<Ledger>>,
        ordinal: usize,
        tick: u64,
        outcome: ServicePickOutcome,
    ) {
        let ledger = ledger.as_mut().expect("service-pick ledger");
        let authority = ledger
            .outbox
            .iter()
            .filter(|action| matches!(&action.effect, HostEffect::ServicePick(_)))
            .nth(ordinal)
            .expect("service-pick request")
            .authority();
        ledger.complete_service_pick(
            &authority,
            crate::native_bank::ServicePickReceipt {
                request_id: authority.request_id().get(),
                evidence: api::quest_progress::EvidenceStamp {
                    run: authority.run(),
                    tick,
                    sequence: tick,
                },
                outcome,
            },
        );
    }

    fn poll_at(
        source: &mut ClosestSource<FixtureKind>,
        snapshot: &GameSnapshot,
        facts: &Arc<ShopKeeperFacts>,
        ledger: &mut Option<Box<Ledger>>,
        tick: u64,
    ) -> Poll<Result<Closest<FixtureKind>, ActionError>> {
        with_tick_shop(snapshot, facts, None, ledger, tick, |native| {
            source.poll(native)
        })
    }

    fn dispatch_until(
        source: &mut ClosestSource<FixtureKind>,
        snapshot: &GameSnapshot,
        facts: &Arc<ShopKeeperFacts>,
        ledger: &mut Option<Box<Ledger>>,
        count: usize,
        from_tick: u64,
    ) -> u64 {
        for tick in from_tick..from_tick + 5 {
            assert!(poll_at(source, snapshot, facts, ledger, tick).is_pending());
            if usize::from(source.sent()) >= count && pick_count(ledger) != 0 {
                return tick;
            }
        }
        panic!("service-pick request was not sent");
    }

    fn finish(
        source: &mut ClosestSource<FixtureKind>,
        snapshot: &GameSnapshot,
        facts: &Arc<ShopKeeperFacts>,
        ledger: &mut Option<Box<Ledger>>,
        from_tick: u64,
    ) -> Closest<FixtureKind> {
        for tick in from_tick..from_tick + 5 {
            match poll_at(source, snapshot, facts, ledger, tick) {
                Poll::Ready(Ok(result)) => return result,
                Poll::Ready(Err(error)) => panic!("closest source failed: {error:?}"),
                Poll::Pending => {}
            }
        }
        panic!("closest-source result was not ready");
    }

    fn no_path(unjudged: u16) -> ServicePickOutcome {
        ServicePickOutcome::NoPath {
            unresolved: None,
            unjudged,
        }
    }

    fn routed(index: u16, cost: RouteCost, unjudged: u16) -> ServicePickOutcome {
        ServicePickOutcome::Routed {
            index,
            access_tile: if index == 0 { tile(3201) } else { tile(3209) },
            cost,
            coins_spent: 30,
            unjudged,
        }
    }

    #[test]
    fn half_tick_shop_beats_one_tick_ground() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        // The kinds are plain fixture labels. The route facts only supply valid rows.
        let mut source = source([
            Some(candidates(FixtureKind::GroundSpawn, &facts, &[0])),
            None,
            Some(candidates(FixtureKind::ShopKeeper, &facts, &[1])),
        ]);
        let mut ledger = None;
        dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
        complete_pick(
            &mut ledger,
            0,
            2,
            routed(0, RouteCost::from_half_ticks(2), 0),
        );
        let second_tick = dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 2, 3);
        complete_pick(
            &mut ledger,
            0,
            second_tick,
            routed(1, RouteCost::from_half_ticks(1), 0),
        );
        assert_eq!(
            finish(&mut source, &snapshot, &facts, &mut ledger, second_tick + 1),
            Closest::Proven(Routed {
                kind: FixtureKind::ShopKeeper,
                index: 1,
                access_tile: tile(3209),
                cost: RouteCost::from_half_ticks(1),
                coins_spent: 30,
            })
        );
        assert_eq!(source.sent(), 2);
    }

    #[test]
    fn equal_cost_prefers_the_earlier_kind_slot() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        let mut source = source([
            Some(candidates(FixtureKind::GroundSpawn, &facts, &[0])),
            None,
            Some(candidates(FixtureKind::ShopKeeper, &facts, &[1])),
        ]);
        let mut ledger = None;
        dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
        complete_pick(&mut ledger, 0, 2, routed(0, RouteCost::from_ticks(4), 0));
        let second_tick = dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 2, 3);
        complete_pick(
            &mut ledger,
            0,
            second_tick,
            routed(1, RouteCost::from_ticks(4), 0),
        );
        assert!(matches!(
            finish(&mut source, &snapshot, &facts, &mut ledger, second_tick + 1),
            Closest::Proven(Routed {
                kind: FixtureKind::GroundSpawn,
                index: 0,
                ..
            })
        ));
    }

    #[test]
    fn routed_plus_undecided_list_is_best_known() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        let mut source = source([
            Some(candidates(FixtureKind::GroundSpawn, &facts, &[0])),
            Some(candidates(FixtureKind::GatherSite, &facts, &[1])),
            None,
        ]);
        let mut ledger = None;
        dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
        complete_pick(&mut ledger, 0, 2, routed(0, RouteCost::from_ticks(2), 0));
        let second_tick = dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 2, 3);
        complete_pick(&mut ledger, 0, second_tick, ServicePickOutcome::NotSettled);
        let retry_tick = dispatch_until(
            &mut source,
            &snapshot,
            &facts,
            &mut ledger,
            3,
            second_tick + 1,
        );
        complete_pick(&mut ledger, 0, retry_tick, ServicePickOutcome::NotSettled);
        assert_eq!(
            finish(&mut source, &snapshot, &facts, &mut ledger, retry_tick + 1),
            Closest::BestKnown {
                best: Routed {
                    kind: FixtureKind::GroundSpawn,
                    index: 0,
                    access_tile: tile(3201),
                    cost: RouteCost::from_ticks(2),
                    coins_spent: 30,
                },
                unjudged: Unjudged {
                    kinds: {
                        let mut kinds = KindSet::default();
                        kinds.insert(FixtureKind::GatherSite);
                        kinds
                    },
                    rows: 0,
                },
            }
        );
        assert_eq!(source.sent(), 3);
    }

    #[test]
    fn routed_unjudged_rows_are_best_known() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        let mut source = source([
            None,
            None,
            Some(candidates(FixtureKind::ShopKeeper, &facts, &[0, 1])),
        ]);
        let mut ledger = None;
        dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
        complete_pick(&mut ledger, 0, 2, routed(0, RouteCost::from_ticks(2), 2));
        let mut kinds = KindSet::default();
        kinds.insert(FixtureKind::ShopKeeper);
        assert_eq!(
            finish(&mut source, &snapshot, &facts, &mut ledger, 3),
            Closest::BestKnown {
                best: Routed {
                    kind: FixtureKind::ShopKeeper,
                    index: 0,
                    access_tile: tile(3201),
                    cost: RouteCost::from_ticks(2),
                    coins_spent: 30,
                },
                unjudged: Unjudged { kinds, rows: 2 },
            }
        );
    }

    #[test]
    fn no_path_plus_undecided_list_is_undecided() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        let mut source = source([
            Some(candidates(FixtureKind::GroundSpawn, &facts, &[0])),
            Some(candidates(FixtureKind::GatherSite, &facts, &[1])),
            None,
        ]);
        let mut ledger = None;
        dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
        complete_pick(&mut ledger, 0, 2, no_path(0));
        let second_tick = dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 2, 3);
        complete_pick(&mut ledger, 0, second_tick, ServicePickOutcome::NotSettled);
        let retry_tick = dispatch_until(
            &mut source,
            &snapshot,
            &facts,
            &mut ledger,
            3,
            second_tick + 1,
        );
        complete_pick(&mut ledger, 0, retry_tick, ServicePickOutcome::NotSettled);
        assert_eq!(
            finish(&mut source, &snapshot, &facts, &mut ledger, retry_tick + 1),
            Closest::Undecided {
                unjudged: Unjudged {
                    kinds: {
                        let mut kinds = KindSet::default();
                        kinds.insert(FixtureKind::GatherSite);
                        kinds
                    },
                    rows: 0,
                },
            }
        );
    }

    #[test]
    fn unjudged_rows_never_give_unreachable() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        let mut source = source([
            None,
            None,
            Some(candidates(FixtureKind::ShopKeeper, &facts, &[0, 1])),
        ]);
        let mut ledger = None;
        dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
        complete_pick(&mut ledger, 0, 2, no_path(2));
        assert_eq!(
            finish(&mut source, &snapshot, &facts, &mut ledger, 3),
            Closest::Undecided {
                unjudged: Unjudged {
                    kinds: {
                        let mut kinds = KindSet::default();
                        kinds.insert(FixtureKind::ShopKeeper);
                        kinds
                    },
                    rows: 2,
                },
            }
        );
    }

    #[test]
    fn no_candidate_requires_empty_lists() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        let mut source = source([None, None, None]);
        let mut ledger = None;
        assert_eq!(
            poll_at(&mut source, &snapshot, &facts, &mut ledger, 2),
            Poll::Ready(Ok(Closest::NoCandidate))
        );
        assert_eq!(pick_count(&ledger), 0);
    }

    #[test]
    fn no_path_is_unreachable_without_spending_an_undecided_retry() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        let mut source = source([
            None,
            None,
            Some(candidates(FixtureKind::ShopKeeper, &facts, &[0, 1])),
        ]);
        source.origin = PickOrigin::Tile(tile(3300));
        let mut ledger = None;
        dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
        assert_eq!(pick_request(&ledger, 0).from, tile(3300));
        complete_pick(&mut ledger, 0, 2, no_path(0));
        assert_eq!(
            finish(&mut source, &snapshot, &facts, &mut ledger, 3),
            Closest::Unreachable { unresolved: None }
        );
        assert_eq!(source.sent(), 1);
    }

    #[test]
    fn every_undecided_pair_retries_once_then_stays_undecided() {
        if !api::test_support::game_data_available() {
            return;
        }
        for first_not_settled in [false, true] {
            for second in [
                ServicePickOutcome::BudgetExhausted,
                ServicePickOutcome::NotSettled,
            ] {
                let (snapshot, facts) = fixture();
                let mut source = source([
                    None,
                    None,
                    Some(candidates(FixtureKind::ShopKeeper, &facts, &[0, 1])),
                ]);
                let mut ledger = None;
                dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
                complete_pick(
                    &mut ledger,
                    0,
                    2,
                    if first_not_settled {
                        ServicePickOutcome::NotSettled
                    } else {
                        ServicePickOutcome::BudgetExhausted
                    },
                );
                let retry_tick = dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 2, 3);
                complete_pick(&mut ledger, 0, retry_tick, second);
                assert_eq!(
                    finish(&mut source, &snapshot, &facts, &mut ledger, retry_tick + 1),
                    Closest::Undecided {
                        unjudged: Unjudged {
                            kinds: {
                                let mut kinds = KindSet::default();
                                kinds.insert(FixtureKind::ShopKeeper);
                                kinds
                            },
                            rows: 0,
                        },
                    }
                );
                assert_eq!(source.sent(), 2);
            }
        }
    }

    #[test]
    fn invalid_or_non_access_routed_results_fail_closed() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (eligible, index, access_tile) in [
            (&[0][..], 1, tile(3209)),
            (&[0][..], 0, tile(3202)),
            (&[0][..], u16::MAX, tile(3201)),
        ] {
            let (snapshot, facts) = fixture();
            let mut source = source([
                None,
                None,
                Some(candidates(FixtureKind::ShopKeeper, &facts, eligible)),
            ]);
            let mut ledger = None;
            dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
            complete_pick(
                &mut ledger,
                0,
                2,
                ServicePickOutcome::Routed {
                    index,
                    access_tile,
                    cost: RouteCost::ZERO,
                    coins_spent: 0,
                    unjudged: 0,
                },
            );
            assert!(matches!(
                poll_at(&mut source, &snapshot, &facts, &mut ledger, 3),
                Poll::Ready(Err(ActionError::Stale))
            ));
        }
    }

    #[test]
    fn later_selected_key_routes_when_the_first_key_has_no_route() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        // Synthetic site 0 has keys 0 and 1. Only key 1 returns a route.
        let mut source = source([
            Some(candidates(FixtureKind::GatherSite, &facts, &[0, 1])),
            None,
            None,
        ]);
        let mut ledger = None;
        dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
        assert_eq!(&*pick_request(&ledger, 0).eligible, &[0, 1]);
        complete_pick(&mut ledger, 0, 2, routed(1, RouteCost::from_ticks(3), 0));
        assert_eq!(
            finish(&mut source, &snapshot, &facts, &mut ledger, 3),
            Closest::Proven(Routed {
                kind: FixtureKind::GatherSite,
                index: 1,
                access_tile: tile(3209),
                cost: RouteCost::from_ticks(3),
                coins_spent: 30,
            })
        );
    }

    #[test]
    fn closest_source_poll_and_cancel_allocate_nothing() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, facts) = fixture();
        let mut source = source([
            None,
            None,
            Some(candidates(FixtureKind::ShopKeeper, &facts, &[0, 1])),
        ]);
        let mut ledger = None;
        dispatch_until(&mut source, &snapshot, &facts, &mut ledger, 1, 2);
        let measured = with_tick_shop(&snapshot, &facts, None, &mut ledger, 3, |native| {
            allocation_counter::measure(|| {
                for _ in 0..8 {
                    assert!(source.poll(native).is_pending());
                }
                source.cancel(native.actions);
            })
        });
        assert_eq!(measured.count_total, 0);
        assert!(std::mem::size_of::<ClosestSource>() <= 512);
        println!(
            "S4 ClosestSource: size={} bytes, steady polls/cancel allocations={} bytes={}",
            std::mem::size_of::<ClosestSource>(),
            measured.count_total,
            measured.bytes_total
        );
        assert!(ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .filter(|action| matches!(&action.effect, HostEffect::ServicePick(_)))
            .all(|action| !action.live()));
    }
}
