//! The hazard park page: the warnings and bounds of a hazard park, and the
//! reconcile of the page that holds the park.
use super::*;
use crate::gatherer::oneop::OneOpArgs;
use crate::native::ActionError;
use std::task::Poll;

impl Quester {
    pub(in crate::quester::runner) fn warn_undeclared_hazard(&mut self, tick: &mut NativeTick<'_>) {
        if self.selected_hazard.hazard.is_some()
            || self.selected_hazard.slot.is_none()
            || self.selected_hazard.handled
        {
            return;
        }
        let Some(hit) = self.survival.unattributed_hit(&tick.cx) else {
            return;
        };
        let Some(step) = self.current_step() else {
            return;
        };
        tick.output.log(
            api::hostlog::Level::Warn,
            &format!(
                "quester undeclared damage step={} hit={hit} hp={}",
                step.id.0,
                tick.cx.condition().map_or(0, |condition| condition.hp)
            ),
        );
        self.selected_hazard.handled = true;
    }

    pub(in crate::quester::runner) fn log_hazard_park_bound(
        &self,
        cause: &'static str,
        tick: &mut NativeTick<'_>,
    ) {
        let Some(hazard) = self.selected_hazard.hazard else {
            return;
        };
        if !matches!(
            self.survival.parked(),
            Some(crate::survival::math::SurvivalNeed::Food { .. })
        ) || !self.survival.quiet_hazard_recovery(&tick.cx)
        {
            return;
        }
        let Some(condition) = tick.cx.condition().filter(|condition| condition.hp_known) else {
            return;
        };
        let hp = i32::from(condition.hp);
        let Some(release_hp) = hazard.release_hitpoints(hp, i32::from(condition.hp_max), 0) else {
            return;
        };
        let Some(step) = self.current_step() else {
            return;
        };
        // login.rs2:38 installs health_regen at 100 ticks. stat.rs2:59-60
        // heals one point. The final tick lets the poll observe the release.
        let bound_ticks = (release_hp - hp) * 100 + 1;
        tick.output.log(
            api::hostlog::Level::Info,
            &format!(
                "quester hazard park step={} cause={cause} anchor_tick={} hp={hp} release_hp={release_hp} bound_ticks={bound_ticks}",
                step.id.0,
                tick.cx.evidence().tick
            ),
        );
    }

    /// A park on food or a cure the account lacks fetches it through the
    /// provisioner (bank, shop, gather or cook) instead of waiting out the
    /// regeneration. Unthreatened only: a supply trip is never walked into a
    /// fight. A refused cure fetch blocks the Quester with the planner's
    /// reason, since regeneration cannot outlast poison. A food fetch that
    /// cannot be served falls back to waiting on regeneration. A fetch that
    /// ends is not repeated within the same park.
    pub(in crate::quester::runner) fn fetch_parked_supply(
        &mut self,
        need: crate::survival::math::SurvivalNeed,
        tick: &mut NativeTick<'_>,
    ) {
        let kind = std::mem::discriminant(&need);
        if self.supply_settled == Some(kind)
            || (!self.provisioner.survival_supply_wanted() && !self.survival.unthreatened(&tick.cx))
        {
            return;
        }
        self.provisioner.want_survival_supply(Some(need));
        if self.poll_provision(tick) {
            self.provisioner.want_survival_supply(None);
            self.supply_settled = Some(kind);
            self.needs_read = true;
            self.dirty = true;
        }
    }

    pub(in crate::quester::runner) fn reconcile_park_page(&mut self, tick: &mut NativeTick<'_>) {
        if self.survival.parked().is_none() || self.parked {
            return;
        }
        if let Some(condition) = tick.cx.condition().filter(|condition| condition.hp_known) {
            let hp = i32::from(condition.hp);
            if hp < self.park_bound_hp {
                self.park_bound_hp = hp;
                self.log_hazard_park_bound("hit", tick);
            }
        }
        let close = OneOpArgs::close_modal_if_open(tick.cx.snapshot());
        let page_open = close.is_some();
        if !page_open && self.park_page_seen {
            self.log_hazard_park_bound("close", tick);
        }
        if let Some(close) = close {
            self.park_page_ticks = self.park_page_ticks.saturating_add(1);
            if self.park_page_ticks > PARK_PAGE_LIMIT {
                self.parked = true;
                self.record_failure(ActionError::Blocked(Arc::from(
                    "survival park: the page did not close within 24 parked ticks",
                )));
                self.dirty = true;
            } else if self.survival_action.is_none() {
                self.begin_survival_click(close, tick);
            }
        }
        self.park_page_seen = page_open;
    }

    /// Poll the survival op. Returns true while it stays live, or when it
    /// failed and parked the runner, so the caller ends this tick. An op that
    /// settles or is not applied in this poll returns false: the survival
    /// poll after it decides this tick's next click or hold, and ordinary work
    /// takes the tick when survival wants nothing more.
    pub(in crate::quester::runner) fn poll_survival_action(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> bool {
        let Some(handle) = self.survival_action.as_ref() else {
            return false;
        };
        let trace = api::hostlog::enabled(api::hostlog::Category::ScriptTrace)
            .then(|| {
                let ((kind, deadline), snapshot) = handle
                    .inspect(OneOp::trace_state)
                    .zip(tick.frame().snapshot())?;
                Some((kind, deadline, snapshot.gens().player_info))
            })
            .flatten();
        let result = tick.actions.poll(handle, &mut tick.cx);
        if let (Some((kind, deadline, player_info)), Poll::Ready(result)) = (trace, &result) {
            api::host_log!(
                api::hostlog::Category::ScriptTrace,
                api::hostlog::Level::Debug,
                "quester survival op event=end tick={} kind={kind:?} applied={} deadline={deadline} player_info={}",
                tick.cx.evidence().tick,
                matches!(result, Ok(true)),
                player_info
            );
        }
        let applied = match result {
            Poll::Pending => {
                self.publish(tick.output);
                return true;
            }
            Poll::Ready(Ok(settled)) => settled,
            Poll::Ready(Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            )) => false,
            Poll::Ready(Err(error)) => {
                self.survival.record_settled(false, &tick.cx);
                self.survival_action = None;
                self.parked = true;
                self.record_failure(error);
                self.dirty = true;
                self.publish(tick.output);
                return true;
            }
        };
        self.survival.record_settled(applied, &tick.cx);
        self.survival_action = None;
        self.survival_deferred = true;
        self.dirty = true;
        self.publish(tick.output);
        false
    }
}
