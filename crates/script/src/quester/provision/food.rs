//! The planned food walk that sizes survival food for a route crossing a zone.
use super::{FoodAssessment, FoodAssessmentKey, Provisioner};
use crate::quester::compile::StepContext;
use api::snapshot::WorldTile;

impl Provisioner {
    /// The existing advisory planner computes geometry only. It cannot walk,
    /// eat, wait for combat or otherwise change the account.
    pub(super) fn poll_food_assessment(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        stage: usize,
        destination: Option<WorldTile>,
    ) -> bool {
        let key = self.food_key(cx, stage, destination);
        if self
            .preparation
            .food
            .as_ref()
            .is_none_or(|state| !state.is_current(&key))
        {
            self.restart_food_assessment(cx, key, destination);
        }
        let state = self
            .preparation
            .food
            .as_mut()
            .expect("food assessment was initialized above");
        if state.complete {
            return true;
        }
        let Some(receipt) = cx.tick.cx.take_assess_receipt(state.request_id) else {
            return false;
        };
        state.route = receipt.food_route;
        state.complete = true;
        #[cfg(any(test, feature = "test-hooks"))]
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "quester food route tick={} request_id={} origin={:?} target={:?} route_ticks={} run_ticks={} measured={} refusal={:?}",
            cx.tick.cx.evidence().tick,
            state.request_id,
            state.key.origin,
            state.key.destination,
            receipt.route_ticks,
            state.key.run_ticks,
            state.route.is_some(),
            receipt.refusal,
        );
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "quester food exposure: {}",
            if state.route.is_some() {
                "planned route at observed speed"
            } else {
                "walking hunt-range fallback (assessment failed)"
            },
        );
        true
    }

    /// The key that names one food walk: the stage, the origin and destination
    /// tiles, the observed run ticks, and the selected plan revision.
    fn food_key(
        &self,
        cx: &StepContext<'_, '_>,
        stage: usize,
        destination: Option<WorldTile>,
    ) -> FoodAssessmentKey {
        let snapshot = cx.tick.cx.snapshot();
        FoodAssessmentKey {
            stage,
            origin: snapshot.here().map(|here| here.value),
            destination,
            run_ticks: crate::combat::frame::Frame::borrow(snapshot).map_or(0, |frame| {
                crate::combat::risk::RiskInput::observed_run_ticks(&frame)
            }),
            // The selected immutable plan includes cross, radius and options.
            plan_revision: self.preparation.food_plan_revision,
        }
    }

    /// Replaces the food walk with one for `key`, cancelling the stale request.
    fn restart_food_assessment(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        key: FoodAssessmentKey,
        destination: Option<WorldTile>,
    ) {
        // A new or discarded route changes food sizing. The route-free
        // walking fallback does not restart a bank trip already refused.
        if destination.is_some()
            || self
                .preparation
                .food
                .as_ref()
                .is_some_and(|state| state.key.destination.is_some())
        {
            self.survival_stage = if self.preparation.survival_refused_stage == key.stage {
                key.stage
            } else {
                usize::MAX
            };
        }
        if let Some(previous) = self.preparation.food.take() {
            cx.tick.cx.cancel_request(previous.request_id);
        }
        let request_id = destination.and_then(|tile| self.request_food_walk(cx, tile));
        #[cfg(any(test, feature = "test-hooks"))]
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "quester food request tick={} request_id={} stage={} origin={:?} target={destination:?} run_ticks={} plan_revision={}",
            cx.tick.cx.evidence().tick,
            request_id.unwrap_or(0),
            key.stage,
            key.origin,
            key.run_ticks,
            key.plan_revision,
        );
        self.preparation.food = Some(FoodAssessment {
            key,
            request_id: request_id.unwrap_or(0),
            complete: request_id.is_none(),
            route: None,
        });
        if request_id.is_none() {
            api::host_log!(
                api::hostlog::Category::BankOp,
                api::hostlog::Level::Info,
                "quester food exposure: walking hunt-range fallback (no planned route)",
            );
        }
    }

    /// Asks the assessor for a walk to `tile`, preferring the selected plan's
    /// own request. `None` when the assessor refuses it.
    fn request_food_walk(&self, cx: &mut StepContext<'_, '_>, tile: WorldTile) -> Option<u64> {
        let request = self
            .preparation
            .food_plan
            .as_ref()
            .and_then(|plan| plan.provisioning_walk_request(cx.tick.cx.evidence()))
            .unwrap_or_else(|| {
                crate::quester::families::reach::walk_request(tile, 0, None, cx.tick.cx.evidence())
            });
        cx.tick.cx.assess_walk(request).ok()
    }
}
