//! The abort of a combat step: the threat it runs from, the escape walk's goals, and the walks
//! that start a retreat.
use super::super::super::compile::{StepContext, StepOutcome};
use super::super::reach;
use super::abort_hold::AbortHoldArgs;
use super::escape::{EscapeGeometry, EscapeGoals};
use super::*;
use crate::combat::{ActorRef, Target};
use crate::native::{WalkAllow, WalkAttempt, WalkRecoveryFrame};
use std::task::Poll;

#[derive(Clone, Copy)]
pub(super) struct AbortThreat {
    actor: ActorRef,
    npc_type: i32,
    tile: api::WorldTile,
    weight: i32,
}

/// The observed engaged actor a retreat runs from; `None` when it is no longer observed.
fn engaged_threat(
    engaged: ActorRef,
    npc_type: i32,
    snapshot: &api::snapshot::SnapshotView<'_>,
) -> Option<AbortThreat> {
    match engaged.kind {
        api::snapshot::ActorKind::Npc => {
            let index = usize::from(engaged.index);
            let kind = usize::try_from(npc_type).ok()?;
            snapshot
                .npcs()?
                .value
                .iter()
                .find(|npc| npc.index == index && npc.r#type == Some(kind))
                .map(|npc| AbortThreat {
                    actor: engaged,
                    npc_type,
                    tile: npc.network,
                    weight: 0,
                })
        }
        api::snapshot::ActorKind::Player => snapshot
            .players()?
            .value
            .iter()
            .find(|player| player.index == usize::from(engaged.index))
            .map(|player| AbortThreat {
                actor: engaged,
                npc_type: -1,
                tile: player.network,
                weight: 0,
            }),
    }
}

/// Whether the prayer stat (index 5) reaches the level that protection prayers need.
fn prayer_affords_protection(stats: &[api::snapshot::StatView]) -> bool {
    stats
        .iter()
        .find(|stat| stat.index == 5)
        .is_some_and(|prayer| prayer.base >= crate::combat::guard::MIN_PROTECT_PRAYER_LEVEL)
}

impl CombatRun {
    pub(super) fn abort_reference(
        &self,
        report: CombatReport,
        snapshot: &api::snapshot::SnapshotView<'_>,
    ) -> Option<AbortThreat> {
        let engaged = report
            .engaged
            .and_then(|engaged| engaged_threat(engaged, report.engaged_npc_type, snapshot));
        // An engaged actor that is no longer observed cannot steer the
        // retreat; run from whichever live attacker remains instead.
        engaged.or_else(|| self.heaviest_live_attacker(snapshot))
    }

    pub(super) fn heaviest_live_attacker(
        &self,
        snapshot: &api::snapshot::SnapshotView<'_>,
    ) -> Option<AbortThreat> {
        let observed_hitmarks = snapshot.hitmarks();
        let hitmarks = observed_hitmarks.as_ref().map(|row| &row.value);
        let local_index = snapshot.local_player()?.value.player.index;
        let mut heaviest: Option<AbortThreat> = None;
        if let Some(npcs) = snapshot.npcs() {
            for npc in npcs.value.iter() {
                if !crate::combat::threats::npc_local_attack_evidence(
                    npc,
                    local_index,
                    hitmarks,
                    &self.tables,
                )
                .is_live()
                {
                    continue;
                }
                let Some(npc_type) = npc.r#type.and_then(|kind| i32::try_from(kind).ok()) else {
                    continue;
                };
                let Ok(index) = u16::try_from(npc.index) else {
                    continue;
                };
                let weight = self
                    .tables
                    .selected()
                    .npc_name(npc_type)
                    .and_then(crate::combat::facts::npc_max_hit)
                    .map_or(0, |max_hit| i32::from(max_hit) * 10);
                let candidate = AbortThreat {
                    actor: ActorRef {
                        kind: api::snapshot::ActorKind::Npc,
                        index,
                    },
                    npc_type,
                    tile: npc.network,
                    weight,
                };
                if heaviest.is_none_or(|current| weight > current.weight) {
                    heaviest = Some(candidate);
                }
            }
        }
        if let Some(players) = snapshot.players() {
            for player in players.value.iter() {
                if !crate::combat::threats::actor_local_attack_evidence(
                    &player.actor,
                    local_index,
                    hitmarks,
                    &self.tables,
                )
                .is_live()
                {
                    continue;
                }
                let Ok(index) = u16::try_from(player.index) else {
                    continue;
                };
                let candidate = AbortThreat {
                    actor: ActorRef {
                        kind: api::snapshot::ActorKind::Player,
                        index,
                    },
                    npc_type: -1,
                    tile: player.network,
                    weight: player.combat_level.max(0),
                };
                if heaviest.is_none_or(|current| candidate.weight > current.weight) {
                    heaviest = Some(candidate);
                }
            }
        }
        heaviest
    }

    /// The next escape request from the observed position. It sends one exact
    /// tier, and the host router decides reachability. `None` when every tier
    /// of the pass is spent or empty.
    pub(super) fn abort_walk_goals(
        &mut self,
        report: CombatReport,
        cx: &StepContext<'_, '_>,
    ) -> Option<EscapeGoals> {
        let snapshot = cx.tick.cx.snapshot();
        snapshot.here()?;
        // Retreat geometry compares packet-time network tiles. Rendered poses
        // interpolate and can point the retreat toward the attacker.
        let here = snapshot.local_player()?.value.player.network;
        let reference = self.abort_reference(report, &snapshot);
        // The chase envelope from the NPC's current tile is up to
        // `2 * maxrange + attackrange` (Npc.ts:652-667; the tiers in
        // `combat_escape.rs` give the derivation).
        let chase_range = match reference {
            Some(reference) if reference.actor.kind == api::snapshot::ActorKind::Npc => self
                .tables
                .selected()
                .npc_name(reference.npc_type)
                .map(|npc| {
                    npc.maxrange
                        .saturating_mul(2)
                        .saturating_add(npc.attackrange)
                        .max(0)
                })
                .unwrap_or(10),
            _ => 0,
        };
        let geometry = EscapeGeometry {
            here,
            threat: reference.map(|reference| reference.tile),
            stand: self.request.stand,
            chase_range,
        };
        let reach =
            crate::reach_rules::flood::live(snapshot.reach().map(|reach| reach.value), Some(here));
        self.abort_escape
            .next_goals(&geometry, cx.tick.frame.compiled.collision, reach)
    }

    /// The escape walk for `goals`: exact Area goals from one tier. The router
    /// chooses among these goals.
    pub(super) fn escape_walk_request(
        &self,
        goals: EscapeGoals,
        cx: &StepContext<'_, '_>,
    ) -> crate::native::WalkRequest {
        let mut request = reach::walk_request(goals.target, 0, None, cx.required_after);
        request.arrival = nav_planner::contract::ArrivalKind::Area;
        request.candidate_goals = Some(goals.goals);
        request.cross = self.cross.iter().cloned().collect();
        request
    }

    pub(super) fn abort_protection_allowed(
        &self,
        snapshot: &api::snapshot::SnapshotView<'_>,
    ) -> bool {
        self.protect
            && snapshot
                .stats()
                .is_some_and(|stats| prayer_affords_protection(stats.value))
    }

    pub(super) fn begin_abort_walk(
        &mut self,
        report: CombatReport,
        attempt: WalkAttempt,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<(), ActionError> {
        // A retry the tick cannot admit waits before it takes a tier: the tiers and the allowance
        // are spent only by requests that were sent.
        if attempt != WalkAttempt::Initial && !cx.tick.cx.may_begin_this_tick() {
            return Err(ActionError::BudgetExhausted);
        }
        let goals = self
            .abort_walk_goals(report, cx)
            .ok_or_else(|| ActionError::Blocked(Arc::clone(&ABORT_WALK_FAILED)))?;
        let budget_ticks = goals.budget_ticks;
        let mut request = self.escape_walk_request(goals, cx);
        let snapshot = cx.tick.cx.snapshot();
        let allow_prayer = self.abort_protection_allowed(&snapshot);
        request.protect = allow_prayer;
        request.food_guard = true;
        request.allow = WalkAllow {
            prayer: allow_prayer,
            food: true,
        };
        let handle = cx.tick.actions.begin::<Walk>(request, &mut cx.tick.cx)?;
        self.abort_escape
            .start_walk(cx.tick.cx.evidence().tick, budget_ticks);
        self.abort_recovery
            .submitted(attempt, WalkRecoveryFrame::new(&cx.tick.cx), None);
        self.phase = Phase::WalkingOutAfterAbort;
        self.action = Some(Action::Walk(handle));
        Ok(())
    }

    pub(super) fn begin_abort_hold(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let handle = match cx.tick.actions.begin::<AbortHold>(
            AbortHoldArgs {
                tables: Arc::clone(&self.tables),
                allow_prayer: self.abort_protection_allowed(&cx.tick.cx.snapshot()),
            },
            &mut cx.tick.cx,
        ) {
            Ok(handle) => handle,
            Err(
                error @ (ActionError::UserInput
                | ActionError::Cancelled
                | ActionError::NeedsEvidence(_)),
            ) => {
                return Poll::Ready(Err(error));
            }
            Err(_) => return self.begin_abort_escape_walk(cx),
        };
        self.phase = Phase::HoldingAfterAbort;
        self.action = Some(Action::AbortHold(handle));
        Poll::Pending
    }

    /// The Unattackable abort of an Attacker target hands back to the caller
    /// once the bot is safe: the caller's own walk-out runs from the retained
    /// combat receipt. Every other abort ends the step as a failure.
    pub(super) fn abort_hands_back_to_caller(&self) -> bool {
        matches!(&self.request.target, Target::Attacker { .. })
            && self.last_report.is_some_and(|report| {
                matches!(report.end, CombatEnd::Aborted(AbortReason::Unattackable))
            })
    }

    /// The error of an abort whose escape attempts are all spent: the last
    /// walk failure when a walk failed, otherwise `fallback`.
    pub(super) fn abort_failure(&self, fallback: &Arc<str>) -> ActionError {
        self.abort_escape
            .last_failure()
            .cloned()
            .unwrap_or_else(|| ActionError::Blocked(Arc::clone(fallback)))
    }

    pub(super) fn begin_abort_escape_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(report) = self.last_report else {
            return Poll::Ready(Err(self.abort_failure(&ABORT_WALK_FAILED)));
        };
        let Some(goals) = self.abort_walk_goals(report, cx) else {
            return Poll::Ready(Err(self.abort_failure(&ABORT_WALK_FAILED)));
        };
        let budget_ticks = goals.budget_ticks;
        let mut request = self.escape_walk_request(goals, cx);
        request.protect = false;
        request.food_guard = false;
        request.cure_guard = true;
        request.allow = WalkAllow {
            prayer: false,
            food: false,
        };
        let handle = match cx.tick.actions.begin::<Walk>(request, &mut cx.tick.cx) {
            Ok(handle) => handle,
            Err(error) => return Poll::Ready(Err(error)),
        };
        self.abort_escape
            .start_walk(cx.tick.cx.evidence().tick, budget_ticks);
        self.phase = Phase::EscapingAfterAbortHold;
        self.action = Some(Action::Walk(handle));
        Poll::Pending
    }

    pub(super) fn begin_abort_safety_walk(
        &mut self,
        report: CombatReport,
        attempt: WalkAttempt,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match self.begin_abort_walk(report, attempt, cx) {
            Ok(()) => Poll::Pending,
            // A retry the tick could not admit tries again on the next one.
            Err(ActionError::BudgetExhausted) if attempt != WalkAttempt::Initial => Poll::Pending,
            Err(error @ (ActionError::UserInput | ActionError::Cancelled)) => {
                Poll::Ready(Err(error))
            }
            Err(error @ ActionError::NeedsEvidence(_))
                if has_live_attacker(&cx.tick.cx.snapshot(), &self.tables) != Some(true) =>
            {
                Poll::Ready(Err(error))
            }
            Err(_) if has_live_attacker(&cx.tick.cx.snapshot(), &self.tables) == Some(true) => {
                self.begin_abort_hold(cx)
            }
            Err(_) => Poll::Ready(Err(self.abort_failure(&ABORT_WALK_FAILED))),
        }
    }
}
