//! Engagement of the combat machine: starting or re-starting a fight, and settling the report
//! that ends one.
use super::super::super::compile::{StepContext, StepOutcome};
use super::super::reach;
use super::*;
use crate::combat::{AbortReason, Target};
use crate::native::WalkAttempt;
use std::task::Poll;

impl CombatRun {
    /// Mirror the live attempt's stand-approach count. The run outlives one
    /// fight attempt: a kill-budget end starts the next attempt from this
    /// count, so the three-failure bound is the step's, not the attempt's.
    pub(super) fn observe_stand_walks(&mut self) {
        let Some(Action::Combat(handle)) = self.action.as_ref() else {
            return;
        };
        if let Some(failures) = handle.inspect(|machine| machine.stand_walk_failures()) {
            self.stand_walk_failures = failures;
        }
    }

    /// Track the tile of the engaged NPC while fighting so `enter_loot` can observe when its
    /// death drop lands.
    pub(super) fn observe_engaged_tile(&mut self, cx: &StepContext<'_, '_>) {
        if !matches!(self.phase, Phase::Combat) {
            return;
        }
        let snapshot = cx.tick.cx.snapshot();
        let Some(target) = snapshot
            .in_combat()
            .and_then(|combat| combat.value.target)
            .filter(|target| target.kind == api::snapshot::ActorKind::Npc)
        else {
            return;
        };
        let Some(npcs) = snapshot.npcs() else {
            return;
        };
        if let Some(npc) = npcs.value.iter().find(|npc| npc.index == target.index) {
            self.last_target_tile = Some(npc.network);
        }
    }

    pub(super) fn capture_prayer_cleanup(&mut self) {
        match self.action.as_ref() {
            Some(Action::Combat(handle)) => {
                self.raised_prayers = handle.prayer_cleanup();
            }
            Some(Action::AbortHold(handle)) => {
                self.raised_prayers.merge(handle.machine_prayer_cleanup());
            }
            _ => {}
        }
    }

    /// For open-field fights (`Tactic::Open`) bounded by an explicit `area`
    /// (`search_bounds`), once the player is already inside that area and
    /// `engage_radius` of `stand` with a matching in-area target visible, omit
    /// `stand` for this fight attempt so post-kill re-engagements attack
    /// directly instead of walking back to the single stand tile between kills.
    /// Steps without `search_bounds` keep `stand` intact so stand-relative
    /// target picking and leashing stay unchanged; `self.request.stand` also
    /// remains intact for loot bounds, `on_target_gone`, and abort recovery.
    fn request_for_attempt(&self, cx: &StepContext<'_, '_>) -> Arc<CombatRequest> {
        let Some(stand) = self.request.stand else {
            return Arc::clone(&self.request);
        };
        let Target::Npc { types, .. } = &self.request.target else {
            return Arc::clone(&self.request);
        };
        if !matches!(self.request.tactic, crate::combat::Tactic::Open)
            || !self.can_engage_in_place(cx, stand, types)
        {
            return Arc::clone(&self.request);
        }
        let mut request = (*self.request).clone();
        request.stand = None;
        Arc::new(request)
    }

    fn can_engage_in_place(
        &self,
        cx: &StepContext<'_, '_>,
        stand: api::WorldTile,
        types: &[i32],
    ) -> bool {
        let Some(bounds) = self.request.search_bounds.as_deref() else {
            return false;
        };
        let snapshot = cx.tick.cx.snapshot();
        let Some(here) = snapshot.local_player().map(|row| row.value.player.network) else {
            return false;
        };
        let radius = i32::from(self.request.engage_radius);
        if !reach::within(here, stand, radius) || !tile_in_bounds(bounds, here) {
            return false;
        }
        let Some(npcs) = snapshot.npcs() else {
            return false;
        };
        npcs.value
            .iter()
            .any(|npc| matching_in_area_npc(npc, types, stand, radius, bounds))
    }

    pub(super) fn begin_combat(&mut self, cx: &mut StepContext<'_, '_>) -> Result<(), ActionError> {
        self.finish_target_index = None;
        self.finish_ticks_elapsed = 0;
        self.finish_last_tick = None;
        self.last_target_tile = None;
        let request = self.request_for_attempt(cx);
        let handle = cx.tick.actions.begin::<Combat>(
            (
                request,
                Arc::clone(&self.tables),
                cx.tick
                    .pvp_globals
                    .unwrap_or_else(crate::native::PvpGlobals::fail_closed),
            ),
            &mut cx.tick.cx,
        )?;
        handle.seed_stand_walk_failures(self.stand_walk_failures);
        self.phase = Phase::Combat;
        self.action = Some(Action::Combat(handle));
        Ok(())
    }

    /// A fight report ends the current attempt: a kill goes to loot or the finish, a non-kill end
    /// re-engages within its budget, and an abort starts the abort walk.
    pub(super) fn on_combat_report(
        &mut self,
        report: CombatReport,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        self.raised_prayers = RaisedPrayers::empty();
        if matches!(report.end, CombatEnd::Killed) {
            self.kills = self.kills.saturating_add(1);
        }
        self.last_report = Some(report);
        self.refresh_outcome();
        self.trace_event = Some(StepTraceEvent::CombatSubOperationEnd {
            target: self.request.target.clone(),
            end: report.end,
        });
        match report.end {
            CombatEnd::Killed if self.finish.is_some() => {
                self.enter_finish_wait(cx.tick.cx.evidence().tick);
                Poll::Pending
            }
            CombatEnd::Killed => self.enter_loot(cx),
            CombatEnd::TargetGone => self.on_target_gone(cx),
            CombatEnd::NoTarget | CombatEnd::Budget => {
                if self.ends_instead_of_reengaging(cx) {
                    self.finish(cx)
                } else {
                    self.rebegin_after_nonkill(cx, false)
                }
            }
            CombatEnd::Died => self.finish(cx),
            CombatEnd::Aborted(AbortReason::Unattackable)
                if matches!(&self.request.target, Target::Attacker { .. })
                    && has_live_attacker(&cx.tick.cx.snapshot(), &self.tables) != Some(true) =>
            {
                self.finish(cx)
            }
            CombatEnd::Aborted(_) => {
                self.abort_escape = AbortEscape::new();
                self.abort_recovery = WalkRecovery::new(ABORT_WALK_ALTERNATIVES);
                self.begin_abort_safety_walk(report, WalkAttempt::Initial, cx)
            }
        }
    }

    /// True when no until, win or until-drop condition remains to re-engage for, or when one of
    /// them is already satisfied: the step ends instead of re-engaging.
    pub(super) fn ends_instead_of_reengaging(&self, cx: &StepContext<'_, '_>) -> bool {
        (self.until.is_none() && self.win.is_none() && self.until_drop.is_none())
            || self.should_stop(cx)
    }

    /// The target left its place: the step returns to its stand and re-engages from there, within
    /// the non-kill budget.
    pub(super) fn on_target_gone(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if self.ends_instead_of_reengaging(cx) {
            return self.finish(cx);
        }
        if !self.reserve_nonkill_reengagement() {
            return self.reengagement_budget_failure();
        }
        let Some(stand) = self.request.stand else {
            return self.rebegin_combat(cx, true);
        };
        self.return_recovery.reset();
        match self.begin_return_to_stand(stand, WalkAttempt::Initial, cx) {
            Ok(()) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    pub(super) fn outcome_for(
        report: CombatReport,
        target_gone_restarts: u8,
        kills: u32,
    ) -> StepOutcome {
        StepOutcome {
            progress: None,
            evidence: report.evidence,
            receipt: Some(Arc::new(CombatReceipt {
                report,
                target_gone_restarts,
                kills,
            })),
        }
    }

    pub(super) fn refresh_outcome(&mut self) {
        let Some(report) = self.last_report else {
            self.last_outcome = None;
            return;
        };
        self.last_outcome = Some(Self::outcome_for(
            report,
            self.target_gone_restarts,
            self.kills,
        ));
    }

    pub(super) fn rebegin_combat(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        target_gone: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match self.begin_combat(cx) {
            Ok(()) => {
                if target_gone {
                    self.target_gone_restarts = self.target_gone_restarts.saturating_add(1);
                    self.refresh_outcome();
                }
                Poll::Pending
            }
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    pub(super) fn reserve_nonkill_reengagement(&mut self) -> bool {
        if self.nonkill_reengagements >= self.reengage_budget {
            return false;
        }
        self.nonkill_reengagements += 1;
        true
    }

    pub(super) fn rebegin_after_nonkill(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        target_gone: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if !self.reserve_nonkill_reengagement() {
            return self.reengagement_budget_failure();
        }
        self.rebegin_combat(cx, target_gone)
    }

    pub(super) fn reengagement_budget_failure(&self) -> Poll<Result<StepOutcome, ActionError>> {
        let detail = self.last_report.as_ref().map_or_else(
            || "combat re-engagement budget exhausted without a report".to_owned(),
            |report| format!("combat re-engagement budget exhausted; last report: {report:?}"),
        );
        Poll::Ready(Err(ActionError::Failed(Arc::from(detail))))
    }
}

fn matching_in_area_npc(
    npc: &api::snapshot::NpcView,
    types: &[i32],
    stand: api::WorldTile,
    radius: i32,
    bounds: &[api::gather_methods::SceneRegionInput],
) -> bool {
    let Some(id) = npc.r#type.and_then(|id| i32::try_from(id).ok()) else {
        return false;
    };
    types.contains(&id)
        && reach::within(npc.network, stand, radius)
        && tile_in_bounds(bounds, npc.network)
}

fn tile_in_bounds(bounds: &[api::gather_methods::SceneRegionInput], tile: api::WorldTile) -> bool {
    bounds.iter().any(|b| {
        b.level == tile.level
            && tile.x >= b.min_x
            && tile.x <= b.max_x
            && tile.z >= b.min_z
            && tile.z <= b.max_z
    })
}
