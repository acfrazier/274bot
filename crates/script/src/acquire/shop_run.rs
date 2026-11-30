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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::ledger::{HostEffect, Ledger};
    use crate::quester::families::tests::{with_tick_bank, with_tick_shop};
    use api::bank_memory::BankMemory;
    use api::service_pick::ResolvedShopKeeper;
    use api::snapshot::{GameSnapshot, ItemActionFamily, ItemContainer, ItemView, WorldStateView};

    fn tile(x: i32) -> WorldTile {
        WorldTile {
            x,
            z: 3200,
            level: 0,
        }
    }

    fn fixture() -> (AcquireRequest, Purchase, GameSnapshot, Arc<ShopKeeperFacts>) {
        let data = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
        let item = data.item_by_alias("harpoon").unwrap().id;
        let gerrant = shop_facts::keepers(&data)
            .unwrap()
            .find(|row| row.keeper_config == "gerrant")
            .unwrap();
        let harry = shop_facts::keepers(&data)
            .unwrap()
            .find(|row| row.keeper_config == "harry")
            .unwrap();
        let facts = Arc::new(ShopKeeperFacts::from_rows(
            vec![
                ResolvedShopKeeper::new(0, gerrant, tile(3202), [tile(3201)]),
                ResolvedShopKeeper::new(1, harry, tile(3210), [tile(3209)]),
                ResolvedShopKeeper::new(2, gerrant, tile(3220), [tile(3219)]),
            ]
            .into_boxed_slice(),
        ));
        let request = AcquireRequest {
            needs: Arc::from([Need {
                item,
                name: Arc::from("Harpoon"),
                target: 5,
                minimum: 3,
                presence: Presence::Held,
                kind: NeedKind::Required,
                sources: SourceSet::PACK | SourceSet::SHOP,
                alternatives: Arc::from([]),
                fetch: Default::default(),
            }]),
            deposit: None,
            bank: BankChoice {
                bank: None,
                explicit: None,
                required: false,
            },
            stage: BankStage::Planned,
            partial_ok: true,
            close: CloseBank::Close,
            vendor: VendorChoice::Explicit {
                keeper_config: Arc::from("gerrant"),
                anchor: None,
            },
            coins: CoinPolicy::ForPurchase {
                sources: SourceSet::PACK | SourceSet::BANK,
            },
            walk: WalkOptions::default(),
            required_after: api::quest_progress::EvidenceStamp {
                run: api::selected::RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 0,
                sequence: 0,
            },
        };
        let purchase = Purchase {
            need: 0,
            item,
            target: 5,
            minimum: 3,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(crate::quester::families::tests::local_player(tile(3200)));
        snapshot.seed_inventory(Vec::new(), 28);
        snapshot.seed_equipment(Vec::new());
        (request, purchase, snapshot, facts)
    }

    fn row(id: i32, count: i32) -> ItemView {
        ItemView {
            def: crate::quester::families::tests::def(id, "Observed item"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count,
            actions: Vec::new(),
            component_id: 3214,
        }
    }

    fn start(
        request: &AcquireRequest,
        purchase: Purchase,
        snapshot: &GameSnapshot,
        facts: &Arc<ShopKeeperFacts>,
        ledger: &mut Option<Box<Ledger>>,
    ) -> ShopRun {
        with_tick_shop(snapshot, facts, None, ledger, 1, |tick| {
            ShopRun::new(request, purchase, &tick.cx).unwrap()
        })
    }

    fn receipt(held: i32, bought: u32, refusal: PurchaseRefusal) -> BuyReceipt {
        BuyReceipt {
            held,
            bought,
            refusal: Some(refusal),
            stock: 0,
            restock_at: None,
        }
    }

    fn complete_service_pick(
        ledger: &mut Option<Box<Ledger>>,
        tick: u64,
        outcome: crate::native_bank::ServicePickOutcome,
    ) {
        let ledger = ledger.as_mut().expect("service pick queued");
        let authority = ledger
            .outbox
            .iter()
            .rev()
            .find(|action| matches!(&action.effect, HostEffect::ServicePick(_)))
            .expect("service pick request exists")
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

    fn poll_shop(
        run: &mut ShopRun,
        request: &AcquireRequest,
        snapshot: &GameSnapshot,
        facts: &Arc<ShopKeeperFacts>,
        ledger: &mut Option<Box<Ledger>>,
        tick_number: u64,
    ) -> Poll<Result<Outcome, ActionError>> {
        with_tick_shop(snapshot, facts, None, ledger, tick_number, |tick| {
            run.poll(request, tick, OpenGate::Open)
        })
    }

    fn routed_shop(index: u16, access_tile: WorldTile) -> crate::native_bank::ServicePickOutcome {
        crate::native_bank::ServicePickOutcome::Routed {
            index,
            access_tile,
            cost: api::service_pick::RouteCost::ZERO,
            coins_spent: 0,
            unjudged: 0,
        }
    }

    fn start_nearest_first_walk(
        request: &mut AcquireRequest,
        purchase: Purchase,
        snapshot: &GameSnapshot,
        facts: &Arc<ShopKeeperFacts>,
        ledger: &mut Option<Box<Ledger>>,
    ) -> ShopRun {
        request.vendor = VendorChoice::Nearest;
        let mut run = start(request, purchase, snapshot, facts, ledger);
        assert!(poll_shop(&mut run, request, snapshot, facts, ledger, 2).is_pending());
        complete_service_pick(ledger, 2, routed_shop(0, tile(3201)));
        assert!(poll_shop(&mut run, request, snapshot, facts, ledger, 3).is_pending());
        assert_eq!(last_walk_request(ledger).target, tile(3201));
        run
    }

    fn finish_walk(
        ledger: &mut Option<Box<Ledger>>,
        tick: u64,
        end: crate::native::WalkEnd,
        detail: &str,
        blocked: Option<Arc<[nav_planner::contract::ZoneKey]>>,
        refusal: Option<crate::native::WalkRefusal>,
    ) {
        let (request_id, run) = {
            let ledger = ledger.as_ref().expect("walk request queued");
            let action = ledger
                .outbox
                .iter()
                .rev()
                .find(|action| matches!(&action.effect, HostEffect::Walk(_)))
                .expect("walk request queued");
            (action.request_id.get(), action.authority().run())
        };
        ledger.as_mut().expect("walk request queued").walk = Some(crate::native::WalkReceipt {
            goal: None,
            request_id,
            evidence: api::quest_progress::EvidenceStamp {
                run,
                tick,
                sequence: tick,
            },
            end,
            blocked,
            detail: Some(Arc::from(detail)),
            refusal,
            assessment: None,
            escape: None,
            prereq_allow: None,
        });
    }

    fn walk_request_id(ledger: &Option<Box<Ledger>>) -> u64 {
        ledger
            .as_ref()
            .expect("walk request queued")
            .outbox
            .iter()
            .find(|action| matches!(&action.effect, HostEffect::Walk(_)))
            .expect("walk request queued")
            .request_id
            .get()
    }

    fn last_walk_request(ledger: &Option<Box<Ledger>>) -> &crate::native::WalkRequest {
        ledger
            .as_ref()
            .expect("walk request queued")
            .outbox
            .iter()
            .rev()
            .find_map(|action| match &action.effect {
                HostEffect::Walk(request) => Some(request),
                _ => None,
            })
            .expect("walk request queued")
    }

    fn service_pick_eligible(ledger: &Option<Box<Ledger>>) -> Arc<[u16]> {
        Arc::clone(
            ledger
                .as_ref()
                .expect("service pick queued")
                .outbox
                .iter()
                .rev()
                .find_map(|action| match &action.effect {
                    HostEffect::ServicePick(pick) => Some(&pick.eligible),
                    _ => None,
                })
                .expect("service pick request exists"),
        )
    }

    fn tiered_pickaxe_fixture() -> (
        AcquireRequest,
        Purchase,
        GameSnapshot,
        Arc<ShopKeeperFacts>,
        i32,
        i32,
    ) {
        let data = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
        let rune = data.item_by_alias("rune_pickaxe").unwrap().id;
        let bronze = data.item_by_alias("bronze_pickaxe").unwrap().id;
        let nurmof = shop_facts::keepers(&data)
            .unwrap()
            .find(|row| row.keeper_config == "nurmof")
            .unwrap();
        let bob = shop_facts::keepers(&data)
            .unwrap()
            .find(|row| row.keeper_config == "bob")
            .unwrap();
        let facts = Arc::new(ShopKeeperFacts::from_rows(
            vec![
                ResolvedShopKeeper::new(0, nurmof, tile(3204), [tile(3203)]),
                ResolvedShopKeeper::new(1, bob, tile(3210), [tile(3209)]),
            ]
            .into_boxed_slice(),
        ));
        let request = AcquireRequest {
            needs: Arc::from([Need {
                item: rune,
                name: Arc::from("Rune pickaxe"),
                target: 1,
                minimum: 1,
                presence: Presence::Wielded,
                kind: NeedKind::Required,
                sources: SourceSet::PACK | SourceSet::WORN | SourceSet::SHOP,
                alternatives: Arc::from([rune, bronze]),
                fetch: Default::default(),
            }]),
            deposit: None,
            bank: BankChoice {
                bank: None,
                explicit: None,
                required: false,
            },
            stage: BankStage::Planned,
            partial_ok: false,
            close: CloseBank::Close,
            vendor: VendorChoice::Nearest,
            coins: CoinPolicy::ForPurchase {
                sources: SourceSet::PACK,
            },
            walk: WalkOptions::default(),
            required_after: api::quest_progress::EvidenceStamp {
                run: api::selected::RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 0,
                sequence: 0,
            },
        };
        let purchase = Purchase {
            need: 0,
            item: rune,
            target: 1,
            minimum: 1,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(crate::quester::families::tests::local_player(tile(3200)));
        let rune_quote = plan::keeper_minimum_shop_quote(&data, "nurmof", rune, false, 1).unwrap();
        snapshot.seed_inventory(vec![row(995, i32::try_from(rune_quote).unwrap())], 27);
        snapshot.seed_equipment(Vec::new());
        (request, purchase, snapshot, facts, rune, bronze)
    }

    #[test]
    fn nearest_shop_walk_retries_later_then_switches_placement() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (mut request, purchase, mut snapshot, facts) = fixture();
        let mut ledger = None;
        let mut run =
            start_nearest_first_walk(&mut request, purchase, &snapshot, &facts, &mut ledger);
        let first_walk_id = walk_request_id(&ledger);

        finish_walk(
            &mut ledger,
            4,
            crate::native::WalkEnd::NoPath,
            "first shop route failed",
            None,
            None,
        );
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 4).is_pending());
        assert_eq!(
            walk_request_id(&ledger),
            first_walk_id,
            "same-tick retries are deferred"
        );

        snapshot.seed_local_player(crate::quester::families::tests::local_player(tile(3204)));
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 5).is_pending());
        assert_ne!(
            walk_request_id(&ledger),
            first_walk_id,
            "the later tick issues a new walk"
        );
        assert_eq!(last_walk_request(&ledger).target, tile(3201));
        assert_eq!(last_walk_request(&ledger).required_after.tick, 5);

        finish_walk(
            &mut ledger,
            6,
            crate::native::WalkEnd::NoPath,
            "first shop retry failed",
            None,
            None,
        );
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 6).is_pending());
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 7).is_pending());
        assert_eq!(&*service_pick_eligible(&ledger), &[1, 2]);

        complete_service_pick(&mut ledger, 7, routed_shop(1, tile(3209)));
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 8).is_pending());
        assert_eq!(last_walk_request(&ledger).target, tile(3209));
        assert_eq!(last_walk_request(&ledger).required_after.tick, 8);
    }

    #[test]
    fn typed_refusal_and_blocked_zone_receipts_are_terminal_after_a_retry() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (end, blocked, refusal) in [
            (
                crate::native::WalkEnd::Refused,
                None,
                Some(crate::native::WalkRefusal::RouteTooLarge {
                    required_bytes: 10,
                    maximum_bytes: 1,
                }),
            ),
            (
                crate::native::WalkEnd::NoPath,
                Some(Arc::from([nav_planner::contract::ZoneKey::Zone(7)])),
                None,
            ),
        ] {
            let (mut request, purchase, snapshot, facts) = fixture();
            let mut ledger = None;
            let mut run =
                start_nearest_first_walk(&mut request, purchase, &snapshot, &facts, &mut ledger);
            let first_walk_id = walk_request_id(&ledger);
            finish_walk(
                &mut ledger,
                4,
                crate::native::WalkEnd::NoPath,
                "retryable route failure",
                None,
                None,
            );
            assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 4).is_pending());
            assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 5).is_pending());
            let retry_walk_id = walk_request_id(&ledger);
            assert_ne!(retry_walk_id, first_walk_id);
            assert_eq!(last_walk_request(&ledger).required_after.tick, 5);
            finish_walk(
                &mut ledger,
                6,
                end,
                "terminal walk receipt",
                blocked,
                refusal,
            );
            assert!(matches!(
                poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 6),
                Poll::Ready(Err(ActionError::Blocked(_)))
            ));
            assert_eq!(
                walk_request_id(&ledger),
                retry_walk_id,
                "terminal evidence is not retried"
            );
        }
    }

    #[test]
    fn shop_retry_budget_is_shared_and_terminal_block_keeps_last_walk_detail() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (mut request, purchase, snapshot, facts) = fixture();
        let mut ledger = None;
        let mut run =
            start_nearest_first_walk(&mut request, purchase, &snapshot, &facts, &mut ledger);
        let mut walk_ids = vec![walk_request_id(&ledger)];

        for (first_failure, retry_failure, keeper, access, eligible) in [
            (4, 6, 1, 3209, &[1_u16, 2][..]),
            (9, 11, 2, 3219, &[2_u16][..]),
        ] {
            finish_walk(
                &mut ledger,
                first_failure,
                crate::native::WalkEnd::NoPath,
                "shop access failed",
                None,
                None,
            );
            assert!(poll_shop(
                &mut run,
                &request,
                &snapshot,
                &facts,
                &mut ledger,
                first_failure
            )
            .is_pending());
            assert!(poll_shop(
                &mut run,
                &request,
                &snapshot,
                &facts,
                &mut ledger,
                first_failure + 1
            )
            .is_pending());
            assert_eq!(
                last_walk_request(&ledger).required_after.tick,
                first_failure + 1
            );
            let retry_id = walk_request_id(&ledger);
            assert!(retry_id > *walk_ids.last().unwrap());
            walk_ids.push(retry_id);
            finish_walk(
                &mut ledger,
                retry_failure,
                crate::native::WalkEnd::NoPath,
                "shop access retry failed",
                None,
                None,
            );
            assert!(poll_shop(
                &mut run,
                &request,
                &snapshot,
                &facts,
                &mut ledger,
                retry_failure
            )
            .is_pending());
            assert!(poll_shop(
                &mut run,
                &request,
                &snapshot,
                &facts,
                &mut ledger,
                retry_failure + 1
            )
            .is_pending());
            assert_eq!(&*service_pick_eligible(&ledger), eligible);
            complete_service_pick(
                &mut ledger,
                retry_failure + 1,
                routed_shop(keeper, tile(access)),
            );
            assert!(poll_shop(
                &mut run,
                &request,
                &snapshot,
                &facts,
                &mut ledger,
                retry_failure + 2
            )
            .is_pending());
            let fallback_id = walk_request_id(&ledger);
            assert!(fallback_id > *walk_ids.last().unwrap());
            assert_eq!(
                last_walk_request(&ledger).required_after.tick,
                retry_failure + 2
            );
            walk_ids.push(fallback_id);
        }

        finish_walk(
            &mut ledger,
            14,
            crate::native::WalkEnd::NoPath,
            "last eligible shop route detail",
            None,
            None,
        );
        let mut result = poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 14);
        if result.is_pending() {
            result = poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 15);
        }
        let Poll::Ready(Ok(Outcome::Blocked(block))) = result else {
            panic!("exhausted nearest shops must produce a terminal block");
        };
        assert_eq!(
            block.reason,
            BlockReason::VendorUnreachable,
            "a failed access walk proves the vendor unreachable, not absent"
        );
        assert!(
            block
                .message
                .contains("Gerrant, Harry cannot be reached from here"),
            "{}",
            block.message
        );
        assert!(block
            .message
            .contains("waiting: Stop, move closer, then Start"));
        assert!(block
            .message
            .contains("last shop access walk: last eligible shop route detail"));
        assert!(
            block
                .looked
                .vendors
                .iter()
                .flatten()
                .all(|tried| tried.outcome == VendorOutcome::NoPath),
            "excluded placements stay recorded as unreachable"
        );
        assert_eq!(walk_ids.len(), 5, "two shared retries cover all shops");
        assert_eq!(
            walk_request_id(&ledger),
            *walk_ids.last().unwrap(),
            "the terminal block issues no walk"
        );
    }

    #[test]
    fn explicit_anchor_queues_only_the_authored_walk_without_a_vendor_pick() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (mut request, purchase, snapshot, facts) = fixture();
        request.vendor = VendorChoice::Explicit {
            keeper_config: Arc::from("gerrant"),
            anchor: Some(tile(3300)),
        };
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        assert!(!run.nearest);
        assert!(run.facts.is_none());
        with_tick_bank(&snapshot, None, &mut ledger, 2, |tick| {
            assert!(run.poll(&request, tick, OpenGate::Open).is_pending());
        });
        let outbox = &ledger.as_ref().unwrap().outbox;
        assert_eq!(outbox.len(), 1);
        assert!(matches!(&outbox[0].effect, HostEffect::Walk(walk)
            if walk.target == tile(3300) && walk.radius == 6 && walk.options == request.walk));
    }

    #[test]
    fn nearest_pick_carries_one_shared_domain_and_cancellation_revokes_it() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (mut request, purchase, snapshot, facts) = fixture();
        request.vendor = VendorChoice::Nearest;
        let mut ledger = None;
        assert!(with_tick_bank(&snapshot, None, &mut ledger, 1, |tick| {
            ShopRun::new(&request, purchase, &tick.cx)
        })
        .is_err());
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        assert_eq!(Arc::strong_count(&facts), 2);
        with_tick_bank(&snapshot, None, &mut ledger, 2, |tick| {
            assert!(run.poll(&request, tick, OpenGate::Open).is_pending());
        });
        let action = &ledger.as_ref().unwrap().outbox[0];
        let authority = action.authority();
        match &action.effect {
            HostEffect::ServicePick(pick) => {
                assert_eq!(pick.kind, ServiceKind::ShopKeeper);
                assert_eq!(pick.options, request.walk);
                assert_eq!(&*pick.eligible, &[0, 1, 2]);
                assert!(pick.prefer_order);
                assert!(
                    matches!(&pick.facts, ServiceFacts::ShopKeeper(shared) if Arc::ptr_eq(shared, &facts))
                );
            }
            _ => panic!("nearest must submit a complete service domain"),
        }
        with_tick_bank(&snapshot, None, &mut ledger, 3, |tick| {
            run.cancel(tick.actions)
        });
        assert!(!authority.live());
        assert!(ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .all(|action| !action.live()));
    }

    #[test]
    fn advance_tier_visits_unmarked_then_marked() {
        if !api::test_support::game_data_available() {
            return;
        }
        let data = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
        let bronze = data.item_by_alias("bronze_pickaxe").unwrap().id;
        let iron = data.item_by_alias("iron_pickaxe").unwrap().id;
        let rune = data.item_by_alias("rune_pickaxe").unwrap().id;
        let keeper = shop_facts::keepers(&data)
            .unwrap()
            .find(|keeper| {
                [bronze, rune, iron].into_iter().all(|item| {
                    plan::keeper_minimum_shop_quote(&data, keeper.keeper_config, item, true, 1)
                        .is_some()
                })
            })
            .expect("a 289 shop stocks all three pickaxe tiers");
        let rune_quote =
            plan::keeper_minimum_shop_quote(&data, keeper.keeper_config, rune, true, 1).unwrap();
        let facts = Arc::new(ShopKeeperFacts::from_rows(
            vec![ResolvedShopKeeper::new(0, keeper, tile(3204), [tile(3203)])].into_boxed_slice(),
        ));
        let request = AcquireRequest {
            needs: Arc::from([Need {
                item: bronze,
                name: Arc::from("Bronze pickaxe"),
                target: 1,
                minimum: 1,
                presence: Presence::Carried,
                kind: NeedKind::Required,
                sources: SourceSet::PACK | SourceSet::SHOP,
                alternatives: Arc::from([bronze, rune, iron]),
                fetch: FetchOptions { tried_last: 1 << 1 },
            }]),
            deposit: None,
            bank: BankChoice {
                bank: None,
                explicit: None,
                required: false,
            },
            stage: BankStage::Planned,
            partial_ok: false,
            close: CloseBank::Close,
            vendor: VendorChoice::Nearest,
            coins: CoinPolicy::ForPurchase {
                sources: SourceSet::PACK,
            },
            walk: WalkOptions::default(),
            required_after: api::quest_progress::EvidenceStamp {
                run: api::selected::RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 0,
                sequence: 0,
            },
        };
        let purchase = Purchase {
            need: 0,
            item: bronze,
            target: 1,
            minimum: 1,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_world(WorldStateView {
            members: true,
            ..WorldStateView::default()
        });
        snapshot.seed_local_player(crate::quester::families::tests::local_player(tile(3200)));
        snapshot.seed_inventory(vec![row(995, i32::try_from(rune_quote).unwrap())], 27);
        snapshot.seed_equipment(Vec::new());
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);

        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 2).is_pending());
        let first_request_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .find(|action| matches!(&action.effect, HostEffect::ServicePick(_)))
            .expect("first service pick request exists")
            .request_id
            .get();
        let first = ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .find_map(|action| match &action.effect {
                HostEffect::ServicePick(pick) => Some(pick),
                _ => None,
            })
            .unwrap();
        assert_eq!(&*first.eligible, &[0]);
        complete_service_pick(
            &mut ledger,
            2,
            crate::native_bank::ServicePickOutcome::NoPath {
                unresolved: None,
                unjudged: 0,
            },
        );
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 3).is_pending());
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 4).is_pending());

        assert_eq!(run.purchase.item, iron);
        let second = ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .find_map(|action| match &action.effect {
                HostEffect::ServicePick(pick) if action.request_id.get() != first_request_id => {
                    Some(pick)
                }
                _ => None,
            })
            .expect("the unmarked iron tier gets a new service pick");
        assert_eq!(&*second.eligible, &[0]);

        with_tick_bank(&snapshot, None, &mut ledger, 5, |tick| {
            run.cancel(tick.actions)
        });
    }

    #[test]
    fn undecided_shop_pick_records_the_domain_without_claiming_unreachable() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (mut request, purchase, snapshot, facts) = fixture();
        request.vendor = VendorChoice::Nearest;
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 2).is_pending());
        complete_service_pick(
            &mut ledger,
            2,
            crate::native_bank::ServicePickOutcome::NotSettled,
        );
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 3).is_pending());
        complete_service_pick(
            &mut ledger,
            3,
            crate::native_bank::ServicePickOutcome::NotSettled,
        );
        let Poll::Ready(Ok(Outcome::Blocked(block))) =
            poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 4)
        else {
            panic!("an undecided shop pick must block after one retry");
        };
        assert_eq!(block.reason, BlockReason::VendorPickUndecided);
        assert_eq!(block.looked.vendors.iter().flatten().count(), 2);
        assert!(block
            .looked
            .vendors
            .iter()
            .flatten()
            .all(|vendor| vendor.outcome == VendorOutcome::Undecided));
    }

    #[test]
    fn routed_shop_pick_records_the_rounded_route_cost() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (mut request, purchase, snapshot, facts) = fixture();
        request.vendor = VendorChoice::Nearest;
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 2).is_pending());
        complete_service_pick(
            &mut ledger,
            2,
            crate::native_bank::ServicePickOutcome::Routed {
                index: 1,
                access_tile: tile(3209),
                cost: api::service_pick::RouteCost::from_half_ticks(13),
                coins_spent: 0,
                unjudged: 0,
            },
        );
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 3).is_pending());
        assert_eq!(
            run.looked.vendors[0],
            Some(crate::acquire::VendorTried {
                keeper_id: facts.rows()[1].keeper.keeper_id,
                outcome: VendorOutcome::Routed { cost: 7 },
            })
        );
    }

    #[test]
    fn stale_shop_route_does_not_change_vendor_records() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (mut request, purchase, snapshot, facts) = fixture();
        request.vendor = VendorChoice::Nearest;
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        run.eligible = Some(Arc::from(&[0_u16][..]));
        let records_before = run.looked.clone();
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 2).is_pending());
        complete_service_pick(
            &mut ledger,
            2,
            crate::native_bank::ServicePickOutcome::Routed {
                index: 1,
                access_tile: tile(3209),
                cost: api::service_pick::RouteCost::from_ticks(1),
                coins_spent: 0,
                unjudged: 0,
            },
        );
        let mut result = poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 3);
        assert_eq!(run.looked, records_before);
        if result.is_pending() {
            result = poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 4);
        }
        assert_eq!(run.looked, records_before);
        assert!(matches!(result, Poll::Ready(Err(ActionError::Stale))));
    }

    #[test]
    fn undecided_tiered_shop_pick_does_not_select_a_lower_tier() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (request, purchase, snapshot, facts, rune, _) = tiered_pickaxe_fixture();
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 2).is_pending());
        complete_service_pick(
            &mut ledger,
            2,
            crate::native_bank::ServicePickOutcome::NotSettled,
        );
        assert!(poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 3).is_pending());
        complete_service_pick(
            &mut ledger,
            3,
            crate::native_bank::ServicePickOutcome::NotSettled,
        );
        let outcome = poll_shop(&mut run, &request, &snapshot, &facts, &mut ledger, 4);
        let Poll::Ready(Ok(Outcome::Blocked(block))) = outcome else {
            panic!("an undecided tiered pick must block");
        };
        assert_eq!(block.reason, BlockReason::VendorPickUndecided);
        assert_eq!(run.purchase.item, rune);
        assert_eq!(run.candidate_index, 0);
        assert!(block
            .looked
            .vendors
            .iter()
            .flatten()
            .all(|vendor| vendor.outcome == VendorOutcome::Undecided));
    }

    #[test]
    fn no_path_on_best_tool_routes_the_complete_lower_tier_domain_and_wears_its_item() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (request, purchase, snapshot, facts, _rune, bronze) = tiered_pickaxe_fixture();
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);

        with_tick_shop(&snapshot, &facts, None, &mut ledger, 2, |tick| {
            assert!(run.poll(&request, tick, OpenGate::Open).is_pending());
        });
        let first = ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .find_map(|action| match &action.effect {
                HostEffect::ServicePick(pick) => Some(pick),
                _ => None,
            })
            .unwrap();
        assert_eq!(&*first.eligible, &[0], "Rune is sold only by Nurmof");
        let mut picks = vec![Arc::clone(&first.eligible)];
        complete_service_pick(
            &mut ledger,
            2,
            crate::native_bank::ServicePickOutcome::NoPath {
                unresolved: None,
                unjudged: 0,
            },
        );

        with_tick_shop(&snapshot, &facts, None, &mut ledger, 3, |tick| {
            assert!(run.poll(&request, tick, OpenGate::Open).is_pending());
        });
        with_tick_shop(&snapshot, &facts, None, &mut ledger, 4, |tick| {
            assert!(run.poll(&request, tick, OpenGate::Open).is_pending());
        });
        picks.extend(ledger.as_ref().unwrap().outbox.iter().filter_map(
            |action| match &action.effect {
                HostEffect::ServicePick(pick) => Some(Arc::clone(&pick.eligible)),
                _ => None,
            },
        ));
        assert_eq!(picks.len(), 2);
        assert_eq!(
            &*picks[1],
            &[0, 1],
            "the lower tier keeps every stocked eligible placement"
        );
        complete_service_pick(
            &mut ledger,
            4,
            crate::native_bank::ServicePickOutcome::Routed {
                index: 1,
                access_tile: tile(3209),
                cost: api::service_pick::RouteCost::from_ticks(9),
                coins_spent: 0,
                unjudged: 0,
            },
        );
        with_tick_shop(&snapshot, &facts, None, &mut ledger, 5, |tick| {
            assert!(run.poll(&request, tick, OpenGate::Open).is_pending());
        });
        with_tick_shop(&snapshot, &facts, None, &mut ledger, 6, |tick| {
            assert!(run.poll(&request, tick, OpenGate::Open).is_pending());
        });
        assert_eq!(run.purchase.item, bronze);
        assert_eq!(run.item_name.as_ref(), "Bronze pickaxe");
        let outcome = with_tick_shop(&snapshot, &facts, None, &mut ledger, 7, |tick| {
            run.bought(&request, receipt(1, 1, PurchaseRefusal::Coins), tick)
                .unwrap()
                .unwrap()
        });
        assert!(matches!(
            outcome,
            Outcome::Complete {
                wear: Some(id),
                ..
            } if id == bronze
        ));
        with_tick_bank(&snapshot, None, &mut ledger, 8, |tick| {
            run.cancel(tick.actions)
        });
    }

    #[test]
    fn held_minimum_and_optional_shortage_continue_with_exact_observed_units() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (mut request, purchase, mut snapshot, facts) = fixture();
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        snapshot.seed_inventory(vec![row(purchase.item, 3)], 25);
        let outcome = with_tick_bank(&snapshot, None, &mut ledger, 8, |tick| {
            run.bought(&request, receipt(3, 300, PurchaseRefusal::Coins), tick)
                .unwrap()
                .unwrap()
        });
        assert!(matches!(
            outcome,
            Outcome::Complete {
                bought: 300,
                short: true,
                ..
            }
        ));

        Arc::get_mut(&mut request.needs).unwrap()[0].kind = NeedKind::Optional;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        let outcome = with_tick_bank(&snapshot, None, &mut ledger, 9, |tick| {
            run.bought(&request, receipt(1, 1, PurchaseRefusal::Space), tick)
                .unwrap()
                .unwrap()
        });
        assert!(matches!(
            outcome,
            Outcome::Complete {
                bought: 1,
                short: true,
                ..
            }
        ));
    }

    #[test]
    fn live_coins_and_space_refusals_use_the_missing_minimum_not_the_target() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (request, purchase, mut snapshot, facts) = fixture();
        snapshot.seed_inventory(vec![row(purchase.item, 1), row(995, 7)], 26);
        let data = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
        let fact = shop_facts::vendor_by_keeper_config(&data, "gerrant", purchase.item)
            .unwrap()
            .unwrap();
        let expected_quote = shop_facts::quote(fact.record, fact.item, 2, 0);
        for origin in [Origin::Session, Origin::Hint] {
            let bank = BankMemory::seeded(&[(995, 80)], origin);
            let mut ledger = None;
            let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
            let outcome = with_tick_bank(&snapshot, Some(&bank), &mut ledger, 8, |tick| {
                run.bought(&request, receipt(1, 1, PurchaseRefusal::Coins), tick)
                    .unwrap()
                    .unwrap()
            });
            match outcome {
                Outcome::Blocked(block) => {
                    assert_eq!(
                        block.reason,
                        BlockReason::TooFewCoins {
                            needed: expected_quote,
                            held: 7,
                            banked: if origin == Origin::Session { 80 } else { 0 },
                        }
                    );
                    assert!(block
                        .message
                        .starts_with("no Harpoon in the pack, worn, or "));
                    assert!(block.message.contains("Gerrant asks"));
                }
                _ => panic!("required minimum must block"),
            }
        }
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        let outcome = with_tick_bank(&snapshot, None, &mut ledger, 8, |tick| {
            run.bought(&request, receipt(1, 1, PurchaseRefusal::Space), tick)
                .unwrap()
                .unwrap()
        });
        assert!(matches!(
            outcome,
            Outcome::Blocked(AcquireBlock {
                reason: BlockReason::NoSpace { slots_needed: 2 },
                ..
            })
        ));
    }

    #[test]
    fn exhausted_stock_excludes_every_placement_before_the_next_complete_pick() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (mut request, purchase, snapshot, facts) = fixture();
        request.vendor = VendorChoice::Nearest;
        let mut ledger = None;
        let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
        run.keeper = Some(facts.rows()[0].keeper);
        let result = with_tick_bank(&snapshot, None, &mut ledger, 8, |tick| {
            run.bought(&request, receipt(1, 1, PurchaseRefusal::Stock), tick)
                .unwrap()
        });
        assert!(result.is_none());
        assert_eq!(run.eligible.as_deref(), Some(&[1_u16][..]));
        assert!(run.keeper.is_none());
        assert_eq!(
            run.looked.vendors[0].unwrap().outcome,
            VendorOutcome::OutOfStock
        );
        with_tick_bank(&snapshot, None, &mut ledger, 9, |tick| {
            assert!(run.poll(&request, tick, OpenGate::Open).is_pending());
        });
        assert!(matches!(&ledger.as_ref().unwrap().outbox[0].effect,
            HostEffect::ServicePick(pick) if *pick.eligible == [1]));
    }

    #[test]
    fn final_stock_refusal_reports_the_next_observed_restock_edge() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (request, purchase, snapshot, facts) = fixture();
        let data = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
        let fact = shop_facts::vendor_by_keeper_config(&data, "gerrant", purchase.item)
            .unwrap()
            .unwrap();
        let rate = u64::try_from(fact.item.restock_ticks).unwrap();
        for aligned_to in [None, Some(4)] {
            let now = 4 + rate * 2;
            let mut ledger = None;
            let mut run = start(&request, purchase, &snapshot, &facts, &mut ledger);
            let mut result = receipt(0, 0, PurchaseRefusal::Stock);
            result.restock_at = aligned_to;
            let outcome = with_tick_bank(&snapshot, None, &mut ledger, now, |tick| {
                run.bought(&request, result, tick).unwrap().unwrap()
            });
            match outcome {
                Outcome::Blocked(block) => {
                    assert_eq!(
                        block.reason,
                        BlockReason::NoStock {
                            restock_ticks: fact.item.restock_ticks,
                            refused_at_tick: now,
                            aligned_to,
                            revisit_due: now + rate,
                        }
                    );
                    assert_eq!(
                        block.looked.vendors[0].unwrap().keeper_id,
                        facts.rows()[0].keeper.keeper_id
                    );
                }
                _ => panic!("no remaining vendor must block"),
            }
        }
    }
}
