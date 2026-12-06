//! Routing a nearest-vendor run to a shop keeper: reading the selector's
//! answer, paying the trip, and excluding shops that cannot be reached.

use super::*;
use crate::native::NativeTick;
use crate::source_pick::{Closest, Routed};
use api::service_pick::ServiceKind;
use std::task::Poll;

impl ShopRun {
    /// Acts on the selector's answer: a routed keeper, a block, or a retry.
    pub(super) fn route_closest(
        &mut self,
        closest: Closest,
        request: &AcquireRequest,
        tick: &NativeTick<'_>,
    ) -> Result<Flow, ActionError> {
        let reason = self.closest_reason(closest, tick)?;
        if self.walk_retry.recovering() && reason.is_some() {
            self.walk_retry.alternatives_exhausted();
            self.phase = Phase::Walk;
            return Ok(Flow::Again);
        }
        let Some(reason) = reason else {
            return Ok(Flow::Next);
        };
        if !(self.tiered
            && matches!(
                &reason,
                BlockReason::NoVendor | BlockReason::VendorUnreachable
            ))
        {
            return Ok(Flow::Return(Poll::Ready(Ok(
                self.block(request, reason, tick)
            ))));
        }
        match self.advance_tier(request, tick) {
            TierAdvance::Advanced => Ok(Flow::Next),
            TierAdvance::Exhausted => Ok(Flow::Return(Poll::Ready(Ok(
                self.block(request, reason, tick)
            )))),
            TierAdvance::Undecided => Ok(Flow::Return(Poll::Ready(Ok(self.block(
                request,
                BlockReason::VendorPickUndecided,
                tick,
            ))))),
        }
    }

    /// Records the selector's domain outcome and returns the block it implies,
    /// if any. A proven or best-known route is recorded and continues.
    fn closest_reason(
        &mut self,
        closest: Closest,
        tick: &NativeTick<'_>,
    ) -> Result<Option<BlockReason>, ActionError> {
        Ok(match closest {
            Closest::Proven(routed) => {
                self.record_routed_shop(routed, tick)?;
                None
            }
            Closest::BestKnown { best, unjudged } => {
                if unjudged.kinds.contains(ServiceKind::ShopKeeper) {
                    self.record_domain(VendorOutcome::Undecided);
                }
                self.record_routed_shop(best, tick)?;
                None
            }
            Closest::NoCandidate => Some(BlockReason::NoVendor),
            Closest::Unreachable { .. } => {
                self.record_domain(VendorOutcome::NoPath);
                Some(BlockReason::VendorUnreachable)
            }
            Closest::Undecided { .. } => {
                self.record_domain(VendorOutcome::Undecided);
                Some(BlockReason::VendorPickUndecided)
            }
        })
    }

    fn record_domain(&mut self, outcome: VendorOutcome) {
        vendor::record_domain(
            self.facts.as_ref().expect("nearest facts retained"),
            self.eligible.as_deref().expect("nearest indices retained"),
            &mut self.looked,
            outcome,
        );
    }

    pub(super) fn select_keeper(&mut self, index: u16, access_tile: WorldTile) {
        let facts = self.facts.as_ref().expect("nearest facts retained");
        self.keeper = Some(facts.rows()[usize::from(index)].keeper);
        self.keeper_index = Some(index);
        self.target = Some(access_tile);
        if !self.walk_retry.recovering() {
            self.walk_retry = WalkRecovery::new(usize::from(self.nearest));
            self.alternate_shop = false;
        }
        self.phase = Phase::Walk;
    }

    pub(super) fn exclude_route_candidate(&mut self, index: u16) {
        let eligible = self.eligible.as_deref().expect("nearest indices retained");
        self.eligible = Some(vendor::exclude_placements(eligible, &[index]));
        if !self.walk_retry.recovering() {
            self.keeper = None;
            self.keeper_index = None;
            self.target = None;
            self.walk_retry.reset();
        }
        self.phase = Phase::Select;
    }

    pub(super) fn exclude_failed_shop(&mut self) -> Result<(), ActionError> {
        let detail = self
            .last_walk_failure
            .as_ref()
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::from("shop access walk failed"));
        let Some(index) = self.keeper_index.filter(|_| self.nearest) else {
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
        self.alternate_shop = true;
        self.phase = Phase::Select;
        Ok(())
    }

    pub(super) fn record_routed_shop(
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

    pub(super) fn can_pay_trip(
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

    pub(super) fn attach_last_walk(&self, error: ActionError) -> ActionError {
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
}
