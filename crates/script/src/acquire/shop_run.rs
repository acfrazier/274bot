//! One active shop need, with routing outside the content-timed buyer.

use super::buy::{BuyMachine, BuyReceipt, BuyRequest, PurchaseRefusal};
use super::vendor;
use super::*;
use crate::native::walk::Walk;
use crate::native::{
    ActionHandle, NativeActions, NativeTick, WalkRequest, WalkRetryState, GATHER_WALK_MAX_ATTEMPTS,
};
use crate::native_bank::ServiceFacts;
use crate::source_pick::{Candidates, Closest, ClosestSource, PickOrigin, Routed};
use api::service_pick::{ServiceKind, ShopKeeperFacts};
use api::shop_facts::{self, KeeperFact};
use api::stock::Stock;
use std::fmt::Write;
use std::task::Poll;
// AGENTS.md:131 retries a failed walk from the observed position and lets a
// machine try another target; USER-0.2.3-GATHERER §4 requires a finite budget.
// Two retries across this need's placements cover one alternate shop after the
// per-identity recovery and keep a large catalog from multiplying requests.
const MAX_SHOP_ACCESS_RETRIES: u8 = 2;

#[derive(Clone, Copy)]
enum Phase {
    Select,
    Walk,
    Buy,
}

#[derive(Clone, Copy)]
enum TierAdvance {
    Advanced,
    Exhausted,
    Undecided,
}

#[expect(
    clippy::large_enum_variant,
    reason = "Keep ClosestSource inline to avoid allocating for every shop selection."
)]
#[derive(Default)]
enum Active {
    #[default]
    None,
    Select(ClosestSource),
    Walk(ActionHandle<Walk>),
    /// Boxed: the buy machine is the one large handle, and a shop run holds it
    /// only for the length of one purchase.
    Buy(Box<ActionHandle<BuyMachine>>),
}

pub(super) enum Outcome {
    Complete {
        bought: u32,
        short: bool,
        wear: Option<i32>,
    },
    Blocked(AcquireBlock),
}

pub(super) struct ShopRun {
    purchase: Purchase,
    best_item: i32,
    item_name: Arc<str>,
    candidate_index: usize,
    tiered: bool,
    data: Option<Arc<api::game_data::SelectedGameData>>,
    phase: Phase,
    active: Active,
    facts: Option<Arc<ShopKeeperFacts>>,
    eligible: Option<Arc<[u16]>>,
    keeper: Option<KeeperFact<'static>>,
    keeper_index: Option<u16>,
    target: Option<WorldTile>,
    nearest: bool,
    walk_retry: WalkRetryState,
    total_walk_retries: u8,
    excluded_shops: Vec<u16>,
    return_fare: i32,
    route_coin_reserve: i32,
    last_walk_failure: Option<Arc<str>>,
    looked: Looked,
    bought: u32,
}

impl ShopRun {
    pub(super) fn new(
        request: &AcquireRequest,
        purchase: Purchase,
        cx: &crate::native::ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        let data = api::game_data::for_revision(cx.revision)
            .map_err(|error| ActionError::Unavailable(Arc::from(format!("{error:?}"))))?;
        let snapshot = cx.snapshot();
        let need = &request.needs[usize::from(purchase.need)];
        let tiered = plan::tiered_shop_need(need);
        let candidate_index = plan::fetch_ids(need)
            .position(|id| id == purchase.item)
            .unwrap_or(0);
        let item_name = plan::item_name(Some(&data), need, purchase.item);
        let best_item = purchase.item;
        let looked = plan::looked(&snapshot.stock(), need, purchase.item);
        let mut run = Self {
            purchase,
            best_item,
            item_name,
            candidate_index,
            tiered,
            data: tiered.then(|| Arc::clone(&data)),
            phase: Phase::Buy,
            active: Active::None,
            facts: None,
            eligible: None,
            keeper: None,
            keeper_index: None,
            target: None,
            nearest: false,
            walk_retry: WalkRetryState::with_max_attempts(GATHER_WALK_MAX_ATTEMPTS),
            total_walk_retries: 0,
            excluded_shops: Vec::new(),
            return_fare: 0,
            route_coin_reserve: 0,
            last_walk_failure: None,
            looked,
            bought: 0,
        };
        match &request.vendor {
            VendorChoice::None => {}
            VendorChoice::Explicit {
                keeper_config,
                anchor,
            } => {
                run.keeper = shop_facts::keepers(&data)
                    .map_err(|error| ActionError::Unavailable(Arc::from(format!("{error:?}"))))?
                    .find(|keeper| keeper.keeper_config == keeper_config.as_ref());
                run.target = *anchor;
                if anchor.is_some() {
                    run.phase = Phase::Walk;
                }
            }
            VendorChoice::Nearest => {
                let facts = cx.shop_keepers.ok_or_else(|| {
                    ActionError::Unavailable(Arc::from("bound shop keeper facts unavailable"))
                })?;
                let from = snapshot
                    .here()
                    .ok_or_else(|| {
                        ActionError::Unavailable(Arc::from(
                            "player position unavailable for vendor selection",
                        ))
                    })?
                    .value;
                let members = snapshot.world().is_some_and(|world| world.value.members);
                let stock = snapshot.stock();
                let (held_coins, banked_coins, _) = plan::purchase_coins(&stock, request.coins);
                let budget = i64::from(held_coins).saturating_add(i64::from(banked_coins));
                let units = need
                    .minimum
                    .saturating_sub(plan::present(&stock, need, purchase.item))
                    .max(0);
                let tiered = run.tiered;
                let item_id = run.purchase.item;
                run.eligible = Some(vendor::eligible_indices(
                    facts,
                    &data,
                    item_id,
                    members,
                    from,
                    |candidate| {
                        !tiered
                            || (plan::wieldable_for_need(&data, need, item_id)
                                && plan::keeper_minimum_shop_quote(
                                    &data,
                                    candidate.keeper.keeper_config,
                                    item_id,
                                    members,
                                    units,
                                )
                                .is_some_and(|price| price <= budget))
                    },
                ));
                run.facts = Some(Arc::clone(facts));
                run.nearest = true;
                run.phase = Phase::Select;
            }
        }
        Ok(run)
    }

    pub(super) fn cancel(&mut self, actions: &mut NativeActions) {
        match std::mem::take(&mut self.active) {
            Active::None => {}
            Active::Select(mut source) => source.cancel(actions),
            Active::Walk(handle) => actions.cancel(handle),
            Active::Buy(handle) => actions.cancel(*handle),
        }
    }

    pub(super) fn poll(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Poll<Result<Outcome, ActionError>> {
        loop {
            if self.tiered && matches!(&self.active, Active::None) {
                let need = &request.needs[usize::from(self.purchase.need)];
                let stock = tick.cx.snapshot().stock();
                if let Some(id) = self.owned_tier(need, &stock) {
                    return Poll::Ready(Ok(Outcome::Complete {
                        bought: self.bought,
                        short: false,
                        wear: self.wear_after_shop(need, id),
                    }));
                }
            }
            if self.wait_for_access_retry(tick.cx.evidence().tick) {
                return Poll::Pending;
            }
            match std::mem::take(&mut self.active) {
                Active::None => {}
                Active::Select(mut source) => match source.poll(tick) {
                    Poll::Pending => {
                        self.active = Active::Select(source);
                        return Poll::Pending;
                    }
                    Poll::Ready(Err(error)) => {
                        return Poll::Ready(Err(self.attach_last_walk(error)));
                    }
                    Poll::Ready(Ok(closest)) => {
                        let reason = match closest {
                            Closest::Proven(routed) => {
                                self.record_routed_shop(routed, tick)?;
                                None
                            }
                            Closest::BestKnown { best, unjudged } => {
                                if unjudged.kinds.contains(ServiceKind::ShopKeeper) {
                                    vendor::record_domain(
                                        self.facts.as_ref().expect("nearest facts retained"),
                                        self.eligible.as_deref().expect("nearest indices retained"),
                                        &mut self.looked,
                                        VendorOutcome::Undecided,
                                    );
                                }
                                self.record_routed_shop(best, tick)?;
                                None
                            }
                            Closest::NoCandidate => Some(BlockReason::NoVendor),
                            Closest::Unreachable { .. } => {
                                vendor::record_domain(
                                    self.facts.as_ref().expect("nearest facts retained"),
                                    self.eligible.as_deref().expect("nearest indices retained"),
                                    &mut self.looked,
                                    VendorOutcome::NoPath,
                                );
                                Some(BlockReason::VendorUnreachable)
                            }
                            Closest::Undecided { .. } => {
                                vendor::record_domain(
                                    self.facts.as_ref().expect("nearest facts retained"),
                                    self.eligible.as_deref().expect("nearest indices retained"),
                                    &mut self.looked,
                                    VendorOutcome::Undecided,
                                );
                                Some(BlockReason::VendorPickUndecided)
                            }
                        };
                        if let Some(reason) = reason {
                            if self.tiered
                                && matches!(
                                    &reason,
                                    BlockReason::NoVendor | BlockReason::VendorUnreachable
                                )
                            {
                                match self.advance_tier(request, tick) {
                                    TierAdvance::Advanced => {}
                                    TierAdvance::Exhausted => {
                                        return Poll::Ready(Ok(self.block(request, reason, tick)));
                                    }
                                    TierAdvance::Undecided => {
                                        return Poll::Ready(Ok(self.block(
                                            request,
                                            BlockReason::VendorPickUndecided,
                                            tick,
                                        )));
                                    }
                                }
                            } else {
                                return Poll::Ready(Ok(self.block(request, reason, tick)));
                            }
                        }
                    }
                },
                Active::Walk(handle) => match tick.actions.poll(&handle, &mut tick.cx) {
                    Poll::Pending => {
                        self.active = Active::Walk(handle);
                        return Poll::Pending;
                    }
                    Poll::Ready(Err(error)) => {
                        return Poll::Ready(Err(self.attach_last_walk(error)));
                    }
                    Poll::Ready(Ok(receipt))
                        if matches!(&receipt.end, crate::native::WalkEnd::Arrived) =>
                    {
                        self.walk_retry.reset();
                        self.last_walk_failure = None;
                        self.phase = Phase::Buy;
                    }
                    Poll::Ready(Ok(receipt)) => {
                        if !WalkRetryState::retryable_receipt(&receipt) {
                            return Poll::Ready(Err(receipt
                                .into_arrival()
                                .expect_err("non-arrival is an error")));
                        }
                        let now = tick.cx.evidence().tick;
                        self.last_walk_failure = Some(receipt.failure_detail_or_fallback());
                        let retry = self.total_walk_retries < MAX_SHOP_ACCESS_RETRIES
                            && self.walk_retry.observe_approach_failure(&receipt, now);
                        if !retry {
                            if let Err(error) = self.exclude_failed_shop(now) {
                                return Poll::Ready(Err(error));
                            }
                        }
                    }
                },
                Active::Buy(handle) => match tick.actions.poll(&*handle, &mut tick.cx) {
                    Poll::Pending => {
                        self.active = Active::Buy(handle);
                        return Poll::Pending;
                    }
                    Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                    Poll::Ready(Ok(receipt)) => {
                        if let Some(outcome) = self.bought(request, receipt, tick)? {
                            return Poll::Ready(Ok(outcome));
                        }
                    }
                },
            }
            if self.wait_for_access_retry(tick.cx.evidence().tick) {
                return Poll::Pending;
            }
            if !tick.cx.may_continue_this_tick() {
                return Poll::Pending;
            }
            match self.phase {
                Phase::Select => {
                    if self
                        .eligible
                        .as_ref()
                        .expect("nearest indices retained")
                        .is_empty()
                    {
                        match self.advance_tier(request, tick) {
                            TierAdvance::Advanced => continue,
                            TierAdvance::Undecided => {
                                return Poll::Ready(Ok(self.block(
                                    request,
                                    BlockReason::VendorPickUndecided,
                                    tick,
                                )));
                            }
                            TierAdvance::Exhausted => {
                                // A walk that failed proves reachability, not
                                // supply: the content still lists these vendors.
                                let reason = if self.excluded_shops.is_empty() {
                                    BlockReason::NoVendor
                                } else {
                                    BlockReason::VendorUnreachable
                                };
                                return Poll::Ready(Ok(self.block(request, reason, tick)));
                            }
                        }
                    }
                    let facts = self.facts.as_ref().expect("nearest facts retained");
                    let eligible = self.eligible.as_ref().expect("nearest indices retained");
                    let candidates = Candidates {
                        kind: ServiceKind::ShopKeeper,
                        facts: ServiceFacts::ShopKeeper(Arc::clone(facts)),
                        eligible: Arc::clone(eligible),
                    };
                    self.active = Active::Select(ClosestSource::new(
                        [None, None, Some(candidates)],
                        PickOrigin::Player,
                        request.walk,
                        self.route_coin_reserve,
                    ));
                }
                Phase::Walk => {
                    let Some(target) = self.target else {
                        self.phase = Phase::Buy;
                        continue;
                    };
                    let retrying = self.walk_retry.pending();
                    let reserve = self.route_coin_reserve;
                    let walk = WalkRequest {
                        dialogue_prefer: None,
                        target,
                        candidate_goals: None,
                        loc_id: None,
                        radius: if self.nearest { 0 } else { 6 },
                        arrival: nav_planner::contract::ArrivalKind::Reach,
                        options: if self.tiered && self.nearest {
                            // Match the service selector's route permissions.
                            WalkOptions {
                                allow_teleports: crate::native::WalkBit::Forbid,
                                ..request.walk
                            }
                        } else {
                            request.walk
                        },
                        required_after: tick.cx.evidence(),
                        evidence: None,
                        cross: Box::default(),
                        protect: false,
                        food_guard: false,
                        allow: Default::default(),
                        avoid: Box::new([]),
                        cure_guard: false,
                    };
                    let handle = tick
                        .actions
                        .begin_with(&mut tick.cx, |cx| {
                            Walk::begin_reserving_coins(walk, reserve, cx)
                        })
                        .map_err(|error| self.attach_last_walk(error))?;
                    if retrying {
                        self.walk_retry.action_submitted();
                        self.total_walk_retries = self.total_walk_retries.saturating_add(1);
                    }
                    self.active = Active::Walk(handle);
                }
                Phase::Buy => {
                    if gate == OpenGate::Hold {
                        return Poll::Pending;
                    }
                    let Some(keeper) = self.keeper else {
                        return Poll::Ready(Ok(self.block(request, BlockReason::NoVendor, tick)));
                    };
                    if self.return_fare > 0
                        && !self.can_pay_trip(tick, keeper, 0, self.return_fare)?
                    {
                        return Poll::Ready(Err(ActionError::Blocked(Arc::from(
                            "not enough coins to buy the tool and still pay the return fare",
                        ))));
                    }
                    self.active = Active::Buy(Box::new(tick.actions.begin::<BuyMachine>(
                        BuyRequest {
                            npc_id: keeper.keeper_id,
                            npc_name: Arc::from(keeper.keeper_name),
                            item_id: self.purchase.item,
                            item_name: Arc::clone(&self.item_name),
                            qty: self.purchase.target,
                            restock: None,
                        },
                        &mut tick.cx,
                    )?));
                }
            }
        }
    }

    fn owned_tier(&self, need: &Need, stock: &Stock<'_>) -> Option<i32> {
        plan::acceptable_ids(need).find(|&id| plan::present(stock, need, id) >= need.target)
    }

    fn wear_after_shop(&self, need: &Need, id: i32) -> Option<i32> {
        (self.tiered
            && need.presence == Presence::Wielded
            && self
                .data
                .as_deref()
                .is_some_and(|data| plan::wieldable_for_need(data, need, id)))
        .then_some(id)
    }
    fn can_pay_trip(
        &self,
        tick: &NativeTick<'_>,
        keeper: KeeperFact<'_>,
        outbound_fare: i32,
        return_fare: i32,
    ) -> Result<bool, ActionError> {
        let data = self.data.as_deref().expect("tiered shop facts retained");
        let fact =
            shop_facts::vendor_by_keeper_config(data, keeper.keeper_config, self.purchase.item)
                .ok()
                .flatten()
                .ok_or(ActionError::Stale)?;
        let stock = tick.cx.snapshot().stock();
        let held_coins = stock.held(plan::COINS_ITEM_ID).ok_or(ActionError::Stale)?;
        let units = self
            .purchase
            .target
            .saturating_sub(stock.held(self.purchase.item).unwrap_or(0));
        // The last in-stock unit is the most expensive (shop.rs2:131-147).
        let price =
            shop_facts::quote(fact.record, fact.item, 1, 1).saturating_mul(i64::from(units.max(0)));
        // Karamja crossings charge the same fare both ways (static_routes.rs:
        // 124-247). Bank withdrawals have already run; only the pack pays.
        let required = price
            .saturating_add(i64::from(outbound_fare))
            .saturating_add(i64::from(return_fare));
        Ok(i64::from(held_coins) >= required)
    }

    fn select_keeper(&mut self, index: u16, access_tile: WorldTile) {
        let facts = self.facts.as_ref().expect("nearest facts retained");
        self.keeper = Some(facts.rows()[usize::from(index)].keeper);
        self.keeper_index = Some(index);
        self.target = Some(access_tile);
        self.walk_retry.reset();
        self.phase = Phase::Walk;
    }

    fn exclude_route_candidate(&mut self, index: u16) {
        let eligible = self.eligible.as_deref().expect("nearest indices retained");
        self.eligible = Some(vendor::exclude_placements(eligible, &[index]));
        self.keeper = None;
        self.keeper_index = None;
        self.target = None;
        self.walk_retry.reset();
        self.phase = Phase::Select;
    }

    fn advance_tier(&mut self, request: &AcquireRequest, tick: &NativeTick<'_>) -> TierAdvance {
        if !self.tiered || !self.nearest || !matches!(&request.vendor, VendorChoice::Nearest) {
            return TierAdvance::Exhausted;
        }
        let Some(data) = self.data.as_ref().map(Arc::clone) else {
            return TierAdvance::Undecided;
        };
        let Some(facts) = self.facts.as_ref().map(Arc::clone) else {
            return TierAdvance::Undecided;
        };
        let snapshot = tick.cx.snapshot();
        let stock = snapshot.stock();
        let Some(from) = snapshot.here().map(|here| here.value) else {
            return TierAdvance::Undecided;
        };
        let members = snapshot.world().is_some_and(|world| world.value.members);
        let (held_coins, banked_coins, unknown_bank) = plan::purchase_coins(&stock, request.coins);
        let budget = i64::from(held_coins).saturating_add(i64::from(banked_coins));
        let need = &request.needs[usize::from(self.purchase.need)];
        for (index, id) in plan::fetch_ids(need)
            .enumerate()
            .skip(self.candidate_index.saturating_add(1))
        {
            if !plan::wieldable_for_need(&data, need, id) {
                continue;
            }
            let units = need
                .minimum
                .saturating_sub(plan::present(&stock, need, id))
                .max(0);
            let Some(price) =
                plan::minimum_shop_quote(Some(&data), &request.vendor, id, members, units)
            else {
                continue;
            };
            if price > budget {
                if unknown_bank && i64::from(held_coins) < price {
                    return TierAdvance::Undecided;
                }
                continue;
            }
            let eligible =
                vendor::eligible_indices(&facts, &data, id, members, from, |candidate| {
                    plan::keeper_minimum_shop_quote(
                        &data,
                        candidate.keeper.keeper_config,
                        id,
                        members,
                        units,
                    )
                    .is_some_and(|price| price <= budget)
                });
            let eligible = if self.excluded_shops.is_empty() {
                eligible
            } else {
                vendor::exclude_placements(&eligible, &self.excluded_shops)
            };
            if eligible.is_empty() {
                continue;
            }
            let worn = plan::worn(&stock, need, id);
            self.purchase.item = id;
            self.purchase.target = need.target.saturating_sub(worn).max(0);
            self.purchase.minimum = need.minimum.saturating_sub(worn).max(0);
            self.item_name = plan::item_name(Some(&data), need, id);
            self.candidate_index = index;
            self.eligible = Some(eligible);
            self.keeper = None;
            self.keeper_index = None;
            self.target = None;
            self.walk_retry.reset();
            self.phase = Phase::Select;
            return TierAdvance::Advanced;
        }
        TierAdvance::Exhausted
    }

    fn wait_for_access_retry(&mut self, now: u64) -> bool {
        self.walk_retry.waiting_for_next_tick(now)
    }

    fn exclude_failed_shop(&mut self, now: u64) -> Result<(), ActionError> {
        let detail = self
            .last_walk_failure
            .as_ref()
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::from("shop access walk failed"));
        let Some(index) = self.keeper_index.take().filter(|_| self.nearest) else {
            return Err(ActionError::Blocked(detail));
        };
        if self.excluded_shops.contains(&index) {
            return Err(ActionError::Blocked(detail));
        }
        self.excluded_shops.push(index);
        let eligible = self.eligible.as_deref().unwrap_or_default();
        self.eligible = Some(vendor::exclude_placements(eligible, &[index]));
        if let Some(row) = self
            .facts
            .as_ref()
            .and_then(|facts| facts.rows().get(usize::from(index)))
        {
            vendor::record_vendor(
                &mut self.looked,
                row.keeper.keeper_id,
                VendorOutcome::NoPath,
            );
        }
        self.keeper = None;
        self.target = None;
        self.walk_retry.reset();
        self.walk_retry.hold_next_tick(now);
        self.phase = Phase::Select;
        Ok(())
    }

    fn record_routed_shop(
        &mut self,
        routed: Routed,
        tick: &NativeTick<'_>,
    ) -> Result<(), ActionError> {
        if routed.kind != ServiceKind::ShopKeeper {
            return Err(ActionError::Stale);
        }
        let row = self
            .facts
            .as_ref()
            .and_then(|facts| facts.rows().get(usize::from(routed.index)))
            .filter(|row| row.index == routed.index && row.access().contains(&routed.access_tile))
            .ok_or(ActionError::Stale)?;
        vendor::record_vendor(
            &mut self.looked,
            row.keeper.keeper_id,
            VendorOutcome::Routed {
                cost: routed.cost.ticks_ceil(),
            },
        );
        let keeper = row.keeper;
        if self.tiered {
            let held = tick
                .cx
                .snapshot()
                .stock()
                .held(plan::COINS_ITEM_ID)
                .unwrap_or(0);
            let return_fare = self.return_fare.max(routed.coins_spent);
            if return_fare > 0
                && !self.can_pay_trip(tick, keeper, routed.coins_spent, return_fare)?
            {
                // Retry the complete domain without spending the purchase reserve on fares.
                if routed.coins_spent > 0 && held > self.route_coin_reserve {
                    self.route_coin_reserve = held;
                    self.phase = Phase::Select;
                } else {
                    self.exclude_route_candidate(routed.index);
                }
                return Ok(());
            }
            self.return_fare = return_fare;
            self.route_coin_reserve = held.saturating_sub(routed.coins_spent);
        }
        self.select_keeper(routed.index, routed.access_tile);
        Ok(())
    }

    fn attach_last_walk(&self, error: ActionError) -> ActionError {
        let Some(detail) = self.last_walk_failure.as_ref() else {
            return error;
        };
        match error {
            ActionError::Blocked(message) => ActionError::Blocked(Arc::from(format!(
                "{message}; last shop access walk: {detail}"
            ))),
            ActionError::Failed(message) => ActionError::Failed(Arc::from(format!(
                "{message}; last shop access walk: {detail}"
            ))),
            ActionError::Unavailable(message) => ActionError::Unavailable(Arc::from(format!(
                "{message}; last shop access walk: {detail}"
            ))),
            other => other,
        }
    }

    fn bought(
        &mut self,
        request: &AcquireRequest,
        receipt: BuyReceipt,
        tick: &NativeTick<'_>,
    ) -> Result<Option<Outcome>, ActionError> {
        self.bought = self
            .bought
            .checked_add(receipt.bought)
            .ok_or_else(|| ActionError::Failed(Arc::from("observed purchase count exceeds u32")))?;
        let need = &request.needs[usize::from(self.purchase.need)];
        if receipt.held >= self.purchase.minimum || need.kind == NeedKind::Optional {
            return Ok(Some(Outcome::Complete {
                bought: self.bought,
                short: receipt.held < self.purchase.target,
                wear: self.wear_after_shop(need, self.purchase.item),
            }));
        }
        let keeper = self.keeper.expect("buyer retained exact keeper");
        let data = api::game_data::for_revision(tick.cx.revision)
            .map_err(|error| ActionError::Unavailable(Arc::from(format!("{error:?}"))))?;
        let fact =
            shop_facts::vendor_by_keeper_config(&data, keeper.keeper_config, self.purchase.item)
                .ok()
                .flatten()
                .ok_or(ActionError::Stale)?;
        let reason = match receipt.refusal.ok_or(ActionError::Stale)? {
            PurchaseRefusal::Coins => {
                let stock = tick.cx.snapshot().stock();
                let banked = if stock.banked_origin() == Origin::Session {
                    stock.banked(995).unwrap_or(0)
                } else {
                    0
                };
                BlockReason::TooFewCoins {
                    needed: shop_facts::quote(
                        fact.record,
                        fact.item,
                        self.purchase.minimum.saturating_sub(receipt.held),
                        receipt.stock,
                    ),
                    held: i64::from(stock.held(995).unwrap_or(0)),
                    banked: i64::from(banked),
                }
            }
            PurchaseRefusal::Space => BlockReason::NoSpace {
                slots_needed: Stock::incoming_slots(
                    receipt.held,
                    self.purchase.minimum,
                    fact.item.stackable,
                    i32::MAX,
                ),
            },
            PurchaseRefusal::Stock => {
                vendor::record_vendor(
                    &mut self.looked,
                    keeper.keeper_id,
                    VendorOutcome::OutOfStock,
                );
                if let (Some(facts), Some(eligible)) = (&self.facts, &self.eligible) {
                    let count = eligible
                        .iter()
                        .filter(|&&index| {
                            facts.rows()[usize::from(index)].keeper.keeper_id != keeper.keeper_id
                        })
                        .count();
                    if count > 0 {
                        let mut remaining = eligible.iter().copied().filter(|&index| {
                            facts.rows()[usize::from(index)].keeper.keeper_id != keeper.keeper_id
                        });
                        self.eligible = Some(
                            (0..count)
                                .map(|_| remaining.next().expect("counted remaining vendor"))
                                .collect(),
                        );
                        self.keeper = None;
                        self.target = None;
                        self.phase = Phase::Select;
                        return Ok(None);
                    }
                }
                let tick_now = tick.cx.evidence().tick;
                let rate = u64::try_from(fact.item.restock_ticks)
                    .ok()
                    .filter(|&rate| rate > 0)
                    .ok_or_else(|| {
                        ActionError::Unavailable(Arc::from("shop has no positive restock interval"))
                    })?;
                let revisit_due = receipt.restock_at.map_or_else(
                    || tick_now.saturating_add(rate),
                    |edge| {
                        edge.saturating_add(
                            tick_now
                                .saturating_sub(edge)
                                .checked_div(rate)
                                .unwrap_or(0)
                                .saturating_add(1)
                                .saturating_mul(rate),
                        )
                    },
                );
                BlockReason::NoStock {
                    restock_ticks: fact.item.restock_ticks,
                    refused_at_tick: tick_now,
                    aligned_to: receipt.restock_at,
                    revisit_due,
                }
            }
        };
        Ok(Some(self.block(request, reason, tick)))
    }

    fn block(
        &mut self,
        request: &AcquireRequest,
        reason: BlockReason,
        tick: &NativeTick<'_>,
    ) -> Outcome {
        let need = &request.needs[usize::from(self.purchase.need)];
        let stock = tick.cx.snapshot().stock();
        let held = stock.held(self.purchase.item).unwrap_or(0);
        if held >= self.purchase.minimum || need.kind == NeedKind::Optional {
            return Outcome::Complete {
                bought: self.bought,
                short: held < self.purchase.target,
                wear: self.wear_after_shop(need, self.purchase.item),
            };
        }
        let mut looked = plan::looked(&stock, need, self.purchase.item);
        looked.vendors = self.looked.vendors;
        looked.more_vendors = self.looked.more_vendors;
        let line = match &reason {
            BlockReason::NoVendor if self.tiered => format!(
                "best tier {} fails condition: no eligible vendor placement is in the pinned accessible set",
                plan::item_name(self.data.as_deref(), need, self.best_item)
            ),
            BlockReason::NoVendor => "nobody sells it in the pinned eligible set".to_string(),
            BlockReason::TooFewCoins { needed, held, banked } => format!(
                "{} asks {needed} gp for the usable remainder at live stock; you hold {held} gp and the bank holds {banked} gp",
                self.keeper.expect("live buyer keeper").keeper_name,
            ),
            BlockReason::NoSpace { .. } => format!(
                "{} could not add the usable minimum to the pack",
                self.keeper.expect("live buyer keeper").keeper_name
            ),
            BlockReason::NoStock { .. } => format!(
                "{} had none (seen now)",
                self.keeper.expect("live buyer keeper").keeper_name
            ),
            BlockReason::VendorUnreachable | BlockReason::VendorPickUndecided => {
                let mut names = String::new();
                if let Some(facts) = &self.facts {
                    for (position, tried) in looked.vendors.iter().flatten().enumerate() {
                        if let Some(row) = facts
                            .rows()
                            .iter()
                            .find(|row| row.keeper.keeper_id == tried.keeper_id)
                        {
                            if position > 0 {
                                names.push_str(", ");
                            }
                            names.push_str(row.keeper.keeper_name);
                        }
                    }
                }
                if looked.more_vendors > 0 {
                    let _ = write!(names, " and {} more keepers", looked.more_vendors);
                }
                if reason == BlockReason::VendorUnreachable {
                    format!("{names} cannot be reached from here")
                } else {
                    format!("the route to {names} is undecided")
                }
            }
            BlockReason::AuthoredShortage | BlockReason::SupplyMissing => {
                unreachable!("shop refusal reason")
            }
        };
        let line = match self.last_walk_failure.as_deref() {
            Some(detail) => format!("{line}; last shop access walk: {detail}"),
            None => line,
        };
        let item = if self.tiered && matches!(&reason, BlockReason::NoVendor) {
            plan::item_name(self.data.as_deref(), need, self.best_item)
        } else {
            Arc::clone(&need.name)
        };
        let message = plan::block_message(
            &item,
            &reason,
            &looked,
            &line,
            std::time::SystemTime::now(),
            tick.cx.evidence().tick,
        );
        Outcome::Blocked(AcquireBlock {
            item,
            need: self.purchase.need,
            reason,
            looked,
            message,
        })
    }
}
