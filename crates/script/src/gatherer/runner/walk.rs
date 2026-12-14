use super::hazard::hazard_retreat_stand;
use super::*;
use crate::gatherer::gather::{observe_target, TargetObservation};
use crate::gatherer::select::{
    resource_return_target, tile_loaded, ResourceReturn, ReturnObservation, SelectedTarget,
    RESOURCE_APPROACH_RADIUS,
};
use crate::gatherer::RecoveryState;
use crate::native::walk::Walk;
use crate::native::{
    ActionError, NativeTick, WalkAttempt, WalkBit, WalkEnd, WalkOptions, WalkReceipt, WalkRecovery,
    WalkRecoveryFailure, WalkRecoveryFrame, WalkRefusal, WalkRequest,
};
use crate::quester::prereq::walk::PrereqWalk;
use api::snapshot::WorldTile;
use nav_planner::contract::ArrivalKind;
use std::sync::Arc;
use std::task::Poll;

fn walk_failure_message(receipt: &WalkReceipt) -> String {
    if matches!(receipt.refusal, Some(WalkRefusal::SearchIncomplete { .. })) {
        return match receipt.failure_detail().filter(|detail| !detail.is_empty()) {
            Some(detail) => format!("walk search incomplete: {detail}"),
            None => "walk search incomplete".to_owned(),
        };
    }
    match receipt.failure_detail().filter(|detail| !detail.is_empty()) {
        Some(detail) => format!("walk ended with {:?}: {detail}", receipt.end),
        None => format!("walk ended with {:?}", receipt.end),
    }
}

fn walk_event(kind: GatherWalkKind, attempt: WalkAttempt) -> &'static str {
    match (kind, attempt) {
        (GatherWalkKind::Return, WalkAttempt::Initial) => "returning to work area",
        (GatherWalkKind::Resource, WalkAttempt::Initial) => "approaching target",
        (GatherWalkKind::Hazard, WalkAttempt::Initial) => "walking away from hazard",
        (GatherWalkKind::Return, _) => {
            "return recovery action submitted from the observed position"
        }
        (GatherWalkKind::Resource, _) => {
            "resource approach retry submitted from the observed position"
        }
        (GatherWalkKind::Hazard, _) => "hazard escape retry submitted from the observed position",
    }
}

impl Gatherer {
    pub(super) fn trip_walk(
        &mut self,
        target: WorldTile,
        radius: u16,
        arrival: ArrivalKind,
        candidate_goals: Option<crate::native::WalkGoals>,
        tick: &mut NativeTick<'_>,
    ) {
        let request = WalkRequest {
            dialogue_prefer: None,
            target,
            candidate_goals,
            loc_id: None,
            radius,
            arrival,
            options: WalkOptions::default(),
            required_after: tick.cx.evidence(),
            evidence: None,
            cross: Box::default(),
            avoid: Box::new([]),
            protect: false,
            food_guard: true,
            cure_guard: false,
            allow: crate::native::WalkAllow {
                food: true,
                ..Default::default()
            },
        };
        self.submit_walk(request, GatherWalkKind::Return, tick);
    }

    pub(super) fn submit_walk(
        &mut self,
        mut request: WalkRequest,
        kind: GatherWalkKind,
        tick: &mut NativeTick<'_>,
    ) {
        let state = &mut self.scratch.walk;
        let attempt = state.attempt.unwrap_or(WalkAttempt::Initial);
        if attempt == WalkAttempt::Initial {
            state.retry = WalkRecovery::new(match kind {
                GatherWalkKind::Resource => RESOURCE_WALK_ALTERNATIVES,
                GatherWalkKind::Return => 1,
                GatherWalkKind::Hazard => 0,
            });
        }
        request.required_after = tick.cx.evidence();
        let active = if kind == GatherWalkKind::Hazard {
            tick.actions
                .begin::<Walk>(request.clone(), &mut tick.cx)
                .map(Active::EscapeWalk)
        } else {
            PrereqWalk::begin(request.clone(), tick.actions, &mut tick.cx).map(Active::Walk)
        };
        match active {
            Ok(active) => self.walk_begun(active, request, kind, attempt, tick),
            Err(ActionError::BudgetExhausted) if attempt != WalkAttempt::Initial => {
                self.scratch.walk.prepared = Some(request);
            }
            Err(error) => self.action_failure(error),
        }
    }

    /// Records a walk the owner accepted and names it in the status line.
    fn walk_begun(
        &mut self,
        active: Active,
        request: WalkRequest,
        kind: GatherWalkKind,
        attempt: WalkAttempt,
        tick: &NativeTick<'_>,
    ) {
        let state = &mut self.scratch.walk;
        state
            .retry
            .submitted(attempt, WalkRecoveryFrame::new(&tick.cx), None);
        state.kind = kind;
        self.scratch.observation_walk = request.candidate_goals.is_some();
        let state = &mut self.scratch.walk;
        state.request = Some(request);
        state.attempt = None;
        self.active = active;
        self.set_event(walk_event(kind, attempt));
    }

    /// Return true while this episode owns the frame. Return false only when
    /// the owner must select another resource or observation stand.
    pub(super) fn poll_walk_recovery(&mut self, tick: &mut NativeTick<'_>) -> bool {
        self.scratch.walk.retry.recovering() && self.recovery_frame(tick)
    }

    /// Advances the owned recovery one step. Returns true while the episode
    /// keeps the frame; false hands the frame to the owner.
    fn recovery_frame(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let attempt = match self
            .scratch
            .walk
            .retry
            .next(WalkRecoveryFrame::new(&tick.cx))
        {
            Poll::Pending => return true,
            Poll::Ready(Err(error)) => {
                self.fail_walk_recovery(error, tick);
                return true;
            }
            Poll::Ready(Ok(attempt)) => attempt,
        };
        if !tick.cx.may_continue_this_tick() {
            return true;
        }
        if matches!(attempt, WalkAttempt::Alternative(_)) && self.scratch.walk.prepared.is_none() {
            self.hold_prior_plan(attempt);
            return false;
        }
        let state = &mut self.scratch.walk;
        let kind = state.kind;
        let Some(request) = state.prepared.take().or_else(|| state.request.clone()) else {
            return true;
        };
        state.attempt = Some(attempt);
        self.submit_walk(request, kind, tick);
        true
    }

    /// The first alternative search keeps the prior target avoided until a
    /// distinct one is ranked.
    fn hold_prior_plan(&mut self, attempt: WalkAttempt) {
        if self.scratch.walk.attempt.is_none() {
            self.scratch.walk.attempt = Some(attempt);
            if let Some(target) = self.target.as_ref() {
                self.avoid(target.tile, u64::from(u32::MAX));
            }
        }
    }

    pub(super) fn no_walk_alternative(&mut self) {
        self.scratch.walk.attempt = None;
        self.scratch.walk.retry.alternatives_exhausted();
    }

    pub(super) fn return_to_resources(&mut self, tick: &mut NativeTick<'_>) {
        let now = tick.cx.evidence().tick;
        if self.wait_until.is_some_and(|until| now < until)
            && self
                .last_event
                .as_ref()
                .starts_with("waiting for excluded resource")
        {
            return;
        }
        let Some(area) = self.area else {
            self.fail("return-failed", "the resource work area is unavailable");
            return;
        };
        let snapshot = tick.cx.snapshot();
        let Some(here) = snapshot.here() else {
            return;
        };
        let outcome = resource_return_target(
            &self.prepared.catalog,
            &self.prepared.methods,
            self.settings(),
            area,
            ReturnObservation {
                walk_danger: tick.walk_danger,
                here: here.value,
                now: tick.cx.evidence().tick,
                skill_stat: self.skill_stat(snapshot.stats()),
                avoided: &self.avoid,
                collision: tick.frame.compiled.collision,
            },
        );
        self.resource_return_outcome(outcome, here.value, tick);
    }

    fn resource_return_outcome(
        &mut self,
        outcome: ResourceReturn,
        here: WorldTile,
        tick: &mut NativeTick<'_>,
    ) {
        match outcome {
            ResourceReturn::Ready(selected) => self.return_to_selected(selected, tick),
            ResourceReturn::ExcludedUntil { until }
                if until == u64::from(u32::MAX) && self.scratch.walk.attempt.is_some() =>
            {
                self.no_walk_alternative();
            }
            ResourceReturn::ExcludedUntil { until } => {
                self.wait_until = Some(until);
                self.set_event(&self.block_context(
                    Some(here),
                    &format!("waiting for excluded resource until {until}"),
                ));
            }
            ResourceReturn::Unavailable { reason } => {
                self.fail("return-failed", self.block_context(Some(here), reason));
            }
            ResourceReturn::InvalidGoals(error) => {
                self.fail("return-failed", format!("observation goals: {error}"));
            }
            ResourceReturn::Danger(failure) => {
                self.fail(
                    "return-failed",
                    self.block_context(Some(here), &failure.to_string()),
                );
            }
        }
    }

    /// Walks to the observation stand of a ranked resource, unless the prior
    /// plan is the one already walked.
    fn return_to_selected(&mut self, selected: SelectedTarget, tick: &mut NativeTick<'_>) {
        if self.scratch.walk.attempt.is_some()
            && self
                .scratch
                .walk
                .request
                .as_ref()
                .is_some_and(|prior| prior.target == selected.plan.tile)
        {
            self.no_walk_alternative();
            return;
        }
        self.wait_until = None;
        let stand = selected.plan.tile;
        let goals = selected.observation_goals;
        let radius = if goals.is_some() {
            0
        } else {
            RESOURCE_APPROACH_RADIUS
        };
        self.method = Arc::clone(&selected.plan.alias);
        self.target = Some(selected.plan);
        self.trip_walk(stand, radius, ArrivalKind::Area, goals, tick);
        self.dirty = true;
    }

    pub(super) fn resource_return_arrived(&self, tick: &NativeTick<'_>) -> bool {
        let Some(target) = self.target.as_ref() else {
            return false;
        };
        let Some(player) = tick.cx.snapshot().local_player() else {
            return false;
        };
        let tile = player.value.player.network;
        tile.level == target.tile.level
            && tile
                .x
                .abs_diff(target.tile.x)
                .max(tile.z.abs_diff(target.tile.z))
                <= u32::from(RESOURCE_APPROACH_RADIUS)
    }

    pub(super) fn fail_walk_recovery(
        &mut self,
        error: WalkRecoveryFailure,
        tick: &mut NativeTick<'_>,
    ) {
        if error.is_death() {
            self.latch_recovery(tick);
            return;
        }
        let code = if self.scratch.walk.kind == GatherWalkKind::Return {
            "return-failed"
        } else {
            "walk-failed"
        };
        let message = match &error {
            WalkRecoveryFailure::Receipt(receipt) if receipt.end == WalkEnd::UserInput => None,
            WalkRecoveryFailure::Interrupted(ActionError::UserInput) => None,
            WalkRecoveryFailure::Receipt(receipt) => Some(walk_failure_message(receipt)),
            WalkRecoveryFailure::Interrupted(error) => Some(error.to_string()),
        };
        if let Some(target) = self.target.take() {
            if message.is_some() {
                self.avoid(target.tile, u64::from(u32::MAX));
            }
        }
        self.reset_walk_retry();
        match message {
            Some(message) => self.fail(
                code,
                self.block_context(tick.cx.snapshot().here().map(|here| here.value), &message),
            ),
            None => self.fail("manual-movement", "cancelled by user input"),
        }
    }

    pub(super) fn fail_last_walk(&mut self, code: &'static str, reason: &str) -> bool {
        let Some(detail) = self.scratch.walk.last_detail.as_ref() else {
            return false;
        };
        self.fail(code, format!("{reason}; last walk failure: {detail}"));
        true
    }

    pub(super) fn handle_walk(&mut self, result: WalkReceipt, tick: &mut NativeTick<'_>) {
        if api::hostlog::debug_enabled() {
            self.log_walk_end(&result, tick);
        }
        if result.end == WalkEnd::RouteEnded
            && self.scratch.walk.kind == GatherWalkKind::Resource
            && self.route_target_gone(tick)
        {
            self.reset_walk_retry();
            self.target = None;
            self.set_event("target gone during approach; observing resources");
            return;
        }
        if result.end != WalkEnd::Arrived {
            self.scratch.walk.last_detail = Some(result.failure_detail_or_fallback());
        }
        let Some(result) = self.recovery_observed(result, tick) else {
            return;
        };
        if std::mem::take(&mut self.scratch.observation_walk)
            && !self.apply_observation_goal(result.goal)
        {
            return;
        }
        self.reset_walk_retry();
        if self.retained.recovery == (RecoveryState::Pending { step: 5 }) {
            self.finish_recovery_return(tick);
            return;
        }
        if self.walk_trip_arrival(tick) {
            return;
        }
        if self.hazard_escape.take().is_some() {
            self.needs_validate = true;
        }
        self.arrived_reselect();
    }

    fn log_walk_end(&self, result: &WalkReceipt, tick: &NativeTick<'_>) {
        let server = tick
            .cx
            .snapshot()
            .local_player()
            .map(|player| player.value.player.network);
        let arrived_at = self.target.as_ref().and_then(|target| {
            let api::selected::EntityId::Loc(id) = target.entity else {
                return None;
            };
            api::query::loc_approach::arrived_at(
                tick.frame.snapshot?,
                server?,
                target.tile,
                i32::from(RESOURCE_APPROACH_RADIUS),
                id,
            )
        });
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "gather-approach walk-end tick={} request={} end={:?} trip={:?} target={:?} server={server:?} arrived_at={arrived_at:?}",
            tick.cx.evidence().tick,
            result.request_id,
            result.end,
            self.trip,
            self.target.as_ref().map(|target| (target.entity, target.tile)),
        );
    }

    /// The loaded resource a route ended beside has gone (depleted or
    /// removed) while the walk ran. That is not a failed reach: re-observe.
    fn route_target_gone(&self, tick: &NativeTick<'_>) -> bool {
        let snapshot = tick.cx.snapshot();
        let Some(target) = self.target.as_ref() else {
            return false;
        };
        if !matches!(target.entity, api::selected::EntityId::Loc(_)) {
            return false;
        }
        if !snapshot
            .world()
            .is_some_and(|world| tile_loaded(target.tile, world.value))
        {
            return false;
        }
        if !matches!(
            observe_target(snapshot, &self.prepared.catalog, target),
            Some(TargetObservation::Gone | TargetObservation::Depleted)
        ) {
            return false;
        }
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "gather-approach clear reason=route-target-gone target={:?}",
            (target.entity, target.tile),
        );
        true
    }

    /// Feeds the receipt to the recovery core. None when the core owns the
    /// outcome (a recovery was started, or it failed the run).
    fn recovery_observed(
        &mut self,
        result: WalkReceipt,
        tick: &mut NativeTick<'_>,
    ) -> Option<WalkReceipt> {
        let untyped = self.scratch.walk.kind != GatherWalkKind::Return;
        match self
            .scratch
            .walk
            .retry
            .observe(result, WalkRecoveryFrame::new(&tick.cx), untyped)
        {
            None => {
                self.scratch.observation_walk = false;
                self.set_event("recovering walk from the observed position");
                None
            }
            Some(Err(error)) => {
                self.fail_walk_recovery(error, tick);
                None
            }
            Some(Ok(result)) => Some(result),
        }
    }

    /// Moves the kept target onto the goal an observation walk reached.
    /// Returns false (failing the run) when the walk reached no goal.
    fn apply_observation_goal(&mut self, goal: Option<WorldTile>) -> bool {
        let Some(goal) = goal else {
            let code = if self.scratch.walk.kind == GatherWalkKind::Return {
                "return-failed"
            } else {
                "walk-failed"
            };
            self.fail(code, "observation walk returned no selected goal");
            return false;
        };
        if let Some(target) = self.target.as_mut() {
            target.tile = goal;
        }
        true
    }

    /// Settles a walk that ended in the trip's own step. Returns true when
    /// that step ends the frame.
    fn walk_trip_arrival(&mut self, tick: &mut NativeTick<'_>) -> bool {
        match self.trip {
            TripStep::Return => {
                if !self.resource_return_arrived(tick) {
                    if self.scratch.return_arrival_retries < MAX_RETURN_ARRIVAL_RETRIES {
                        self.scratch.return_arrival_retries =
                            self.scratch.return_arrival_retries.saturating_add(1);
                        let attempt = self.scratch.return_arrival_retries;
                        api::host_log!(
                            api::hostlog::Category::NavTrace,
                            api::hostlog::Level::Info,
                            "gatherer-return-arrival-retry attempt={attempt}/{MAX_RETURN_ARRIVAL_RETRIES}",
                        );
                        self.target = None;
                        self.needs_validate = true;
                        self.set_event("return stand not yet reached; retrying walk");
                        return true;
                    }
                    self.fail(
                        "return-failed",
                        "return receipt did not establish arrival at the resource observation stand",
                    );
                    return true;
                }
                self.scratch.return_arrival_retries = 0;
                self.clear_transient_retries();
                self.trips = self.trips.saturating_add(1);
                self.advance_trip(TripStep::Idle);
                self.needs_validate = true;
                false
            }
            TripStep::Idle if self.target.is_some() => {
                self.hazard_escape = None;
                self.set_event("arrived; observing selected resource");
                true
            }
            _ => false,
        }
    }

    /// Bank returns and hazard escapes establish an observation stand,
    /// not a selected resource identity.
    fn arrived_reselect(&mut self) {
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "gather-approach clear reason=arrived-reselect target={:?}",
            self.target
                .as_ref()
                .map(|target| (target.entity, target.tile)),
        );
        self.target = None;
        self.set_event("arrived; observing resources");
    }

    pub(super) fn escape_hazard(&mut self, tick: &mut NativeTick<'_>) {
        let collision = tick.frame.compiled.collision;
        self.retreat_from_hazard(tick, collision);
    }

    pub(super) fn retreat_from_hazard(
        &mut self,
        tick: &mut NativeTick<'_>,
        collision: Option<nav_planner::contract::CollisionView<'_>>,
    ) {
        let now = tick.cx.evidence().tick;
        if self
            .last_event
            .as_ref()
            .starts_with("waiting for hazard to clear")
            && self.avoid.iter().any(|entry| u64::from(entry.until) > now)
        {
            return;
        }
        let Some(here) = tick.cx.snapshot().here().map(|row| row.value) else {
            return;
        };
        let Some(hazard) = self.hazard_escape else {
            return;
        };
        if here.level != hazard.level {
            self.hazard_escape = None;
            return;
        }
        let Some(target) = hazard_retreat_stand(here, hazard, collision) else {
            if self.avoid.iter().any(|entry| u64::from(entry.until) > now) {
                self.set_event(&self.block_context(Some(here), "waiting for hazard to clear"));
            } else {
                let context = self.block_context(Some(here), "no reachable stand away from hazard");
                if self.scratch.walk.last_detail.is_some() {
                    self.fail_last_walk("walk-failed", &context);
                } else {
                    self.hazard_escape = None;
                    self.set_event(&context);
                }
            }
            return;
        };
        let request = WalkRequest {
            dialogue_prefer: None,
            target,
            candidate_goals: None,
            loc_id: None,
            radius: 0,
            arrival: ArrivalKind::Reach,
            options: WalkOptions {
                allow_teleports: WalkBit::Forbid,
                ..WalkOptions::default()
            },
            required_after: tick.cx.evidence(),
            evidence: None,
            cross: Vec::new().into_boxed_slice(),
            avoid: Box::new([]),
            protect: false,
            food_guard: true,
            cure_guard: false,
            allow: crate::native::WalkAllow {
                food: true,
                ..Default::default()
            },
        };
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "gather-approach hazard-escape tick={now} hazard={hazard:?} stand={target:?}",
        );
        self.submit_walk(request, GatherWalkKind::Hazard, tick);
    }
}
