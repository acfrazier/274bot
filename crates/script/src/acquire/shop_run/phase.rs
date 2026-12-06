//! The run's per-tick state machine: the active sub-machine first, then the
//! phase that starts the next one.

use super::super::buy::BuyRequest;
use super::*;
use crate::native::walk::Walk;
use crate::native::{
    NativeTick, WalkAttempt, WalkOptions, WalkRecoveryFailure, WalkRecoveryFrame, WalkRequest,
};
use crate::native_bank::ServiceFacts;
use crate::source_pick::{Candidates, PickOrigin};
use api::service_pick::ServiceKind;
use std::task::Poll;

impl ShopRun {
    pub(in crate::acquire) fn poll(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Poll<Result<Outcome, ActionError>> {
        loop {
            if let Some(outcome) = self.owned_outcome(request, tick) {
                return Poll::Ready(Ok(outcome));
            }
            match self.step(request, tick, gate) {
                Ok(Flow::Next | Flow::Again) => {}
                Ok(Flow::Return(poll)) => return poll,
                Err(error) => return Poll::Ready(Err(error)),
            }
        }
    }

    /// A tier the pack already holds ends the run before any new work starts.
    fn owned_outcome(&self, request: &AcquireRequest, tick: &NativeTick<'_>) -> Option<Outcome> {
        if !self.tiered || !matches!(&self.active, Active::None) {
            return None;
        }
        let need = &request.needs[usize::from(self.purchase.need)];
        let stock = tick.cx.snapshot().stock();
        let id = self.owned_tier(need, &stock)?;
        Some(Outcome::Complete {
            bought: self.bought,
            short: false,
            wear: self.wear_after_shop(need, id),
        })
    }

    fn step(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<Flow, ActionError> {
        match self.poll_active(request, tick)? {
            Flow::Next => {}
            other => return Ok(other),
        }
        if !tick.cx.may_continue_this_tick() {
            return Ok(Flow::Return(Poll::Pending));
        }
        self.poll_phase(request, tick, gate)
    }

    fn poll_active(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
    ) -> Result<Flow, ActionError> {
        match std::mem::take(&mut self.active) {
            Active::None => Ok(Flow::Next),
            Active::Select(source) => self.poll_select(source, request, tick),
            Active::Walk(handle) => self.poll_walk(handle, tick),
            Active::Buy(handle) => self.poll_buy(handle, request, tick),
        }
    }

    fn poll_select(
        &mut self,
        mut source: ClosestSource,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
    ) -> Result<Flow, ActionError> {
        let closest = match source.poll(tick) {
            Poll::Pending => {
                self.active = Active::Select(source);
                return Ok(Flow::Return(Poll::Pending));
            }
            Poll::Ready(Err(error)) => {
                return Ok(Flow::Return(Poll::Ready(Err(self.attach_last_walk(error)))));
            }
            Poll::Ready(Ok(closest)) => closest,
        };
        self.route_closest(closest, request, tick)
    }

    fn poll_walk(
        &mut self,
        handle: ActionHandle<Walk>,
        tick: &mut NativeTick<'_>,
    ) -> Result<Flow, ActionError> {
        let receipt = match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.active = Active::Walk(handle);
                return Ok(Flow::Return(Poll::Pending));
            }
            Poll::Ready(Err(error)) => {
                return Ok(Flow::Return(Poll::Ready(Err(self.attach_last_walk(error)))));
            }
            Poll::Ready(Ok(receipt)) => receipt,
        };
        if receipt.end != crate::native::WalkEnd::Arrived {
            self.last_walk_failure = Some(receipt.failure_detail_or_fallback());
        }
        match self
            .walk_retry
            .observe(receipt, WalkRecoveryFrame::new(&tick.cx), false)
        {
            None => {}
            Some(Err(error)) => {
                return Ok(Flow::Return(Poll::Ready(Err(error.into_action_error()))));
            }
            Some(Ok(_)) => {
                self.walk_retry.reset();
                self.last_walk_failure = None;
                self.phase = Phase::Buy;
            }
        }
        Ok(Flow::Next)
    }

    fn poll_buy(
        &mut self,
        handle: Box<ActionHandle<BuyMachine>>,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
    ) -> Result<Flow, ActionError> {
        let receipt = match tick.actions.poll(&*handle, &mut tick.cx) {
            Poll::Pending => {
                self.active = Active::Buy(handle);
                return Ok(Flow::Return(Poll::Pending));
            }
            Poll::Ready(Err(error)) => return Err(error),
            Poll::Ready(Ok(receipt)) => receipt,
        };
        match self.bought(request, receipt, tick)? {
            Some(outcome) => Ok(Flow::Return(Poll::Ready(Ok(outcome)))),
            None => Ok(Flow::Next),
        }
    }

    fn poll_phase(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<Flow, ActionError> {
        match self.phase {
            Phase::Select => self.select_phase(request, tick),
            Phase::Walk => self.walk_phase(request, tick),
            Phase::Buy => self.buy_phase(request, tick, gate),
        }
    }

    fn select_phase(
        &mut self,
        request: &AcquireRequest,
        tick: &NativeTick<'_>,
    ) -> Result<Flow, ActionError> {
        if self
            .eligible
            .as_ref()
            .expect("nearest indices retained")
            .is_empty()
        {
            if self.walk_retry.recovering() {
                self.walk_retry.alternatives_exhausted();
                self.phase = Phase::Walk;
                return Ok(Flow::Again);
            }
            return Ok(match self.advance_tier(request, tick) {
                TierAdvance::Advanced => Flow::Again,
                TierAdvance::Undecided => Flow::Return(Poll::Ready(Ok(self.block(
                    request,
                    BlockReason::VendorPickUndecided,
                    tick,
                )))),
                TierAdvance::Exhausted => {
                    // A walk that failed proves reachability, not
                    // supply: the content still lists these vendors.
                    let reason = if self.excluded_shops.is_empty() {
                        BlockReason::NoVendor
                    } else {
                        BlockReason::VendorUnreachable
                    };
                    Flow::Return(Poll::Ready(Ok(self.block(request, reason, tick))))
                }
            });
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
        Ok(Flow::Next)
    }

    fn walk_phase(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
    ) -> Result<Flow, ActionError> {
        let Some(target) = self.target else {
            self.phase = Phase::Buy;
            return Ok(Flow::Again);
        };
        let attempt = match self.walk_retry.next(WalkRecoveryFrame::new(&tick.cx)) {
            Poll::Pending => return Ok(Flow::Return(Poll::Pending)),
            Poll::Ready(attempt) => attempt.map_err(WalkRecoveryFailure::into_action_error)?,
        };
        if matches!(attempt, WalkAttempt::Alternative(_)) && !self.alternate_shop {
            self.exclude_failed_shop()?;
            return Ok(Flow::Again);
        }
        let reserve = self.route_coin_reserve;
        let walk = self.walk_request(request, target, tick);
        let handle =
            match crate::native::defer_budget(tick.actions.begin_with(&mut tick.cx, |cx| {
                Walk::begin_reserving_coins(walk, reserve, cx)
            })) {
                Poll::Pending => return Ok(Flow::Return(Poll::Pending)),
                Poll::Ready(handle) => handle.map_err(|error| self.attach_last_walk(error))?,
            };
        self.walk_retry
            .submitted(attempt, WalkRecoveryFrame::new(&tick.cx), None);
        self.active = Active::Walk(handle);
        Ok(Flow::Next)
    }

    fn walk_request(
        &self,
        request: &AcquireRequest,
        target: WorldTile,
        tick: &NativeTick<'_>,
    ) -> WalkRequest {
        WalkRequest {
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
        }
    }

    fn buy_phase(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<Flow, ActionError> {
        if gate == OpenGate::Hold {
            return Ok(Flow::Return(Poll::Pending));
        }
        let Some(keeper) = self.keeper else {
            return Ok(Flow::Return(Poll::Ready(Ok(self.block(
                request,
                BlockReason::NoVendor,
                tick,
            )))));
        };
        if self.return_fare > 0 && !self.can_pay_trip(tick, keeper, 0, self.return_fare)? {
            return Ok(Flow::Return(Poll::Ready(Err(ActionError::Blocked(
                Arc::from("not enough coins to buy the tool and still pay the return fare"),
            )))));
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
        Ok(Flow::Next)
    }
}
