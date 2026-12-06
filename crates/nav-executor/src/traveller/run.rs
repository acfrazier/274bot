//! The follow run: the legs still to work plus the per-hop state.

use super::*;
use nav_planner::executor_adapter::{plan_leg_count, plan_owned_leg};
use nav_planner::transport::{Condition, StateVarId};
use std::collections::VecDeque;

/// Server thieving stuns last 8 or 10 ticks; their visual starts one tick
/// before the lock. One window/recovery per route bounds this inference.
pub(super) const THIEVING_STUN_WINDOW: u32 = 11;

#[derive(Clone, Copy)]
pub(super) enum ConditionState {
    Ready,
    Waiting { var: StateVarId, observed: Observed },
    Unmet { var: StateVarId, observed: Observed },
}

pub(super) fn observe_state_condition(
    edge: &TransportEdge,
    snapshot: &GameSnapshot,
) -> ConditionState {
    let Some(extra) = edge.extra.as_deref() else {
        return ConditionState::Ready;
    };
    let mut unknown = None;
    for condition in &extra.conditions {
        let Condition::State(term) = condition;
        match term.spec.observe(snapshot) {
            Observed::Value(value) if value == term.want => {}
            observed @ Observed::Value(_) => {
                return ConditionState::Unmet {
                    var: term.var,
                    observed,
                };
            }
            observed @ Observed::Unknown(_) => {
                unknown = Some((term.var, observed));
            }
        }
    }
    unknown.map_or(ConditionState::Ready, |(var, observed)| {
        ConditionState::Waiting { var, observed }
    })
}

pub(super) enum RouteLegSource {
    Legacy(VecDeque<Leg>),
    Plan {
        plan: RoutePlanLease,
        next_leg: usize,
        leg_count: usize,
    },
}

impl RouteLegSource {
    pub(super) fn remaining_is_empty(&self) -> bool {
        match self {
            Self::Legacy(legs) => legs.is_empty(),
            Self::Plan {
                next_leg,
                leg_count,
                ..
            } => next_leg >= leg_count,
        }
    }
}

pub(super) enum FollowLeg {
    Legacy(Leg),
    Plan { plan: RoutePlanLease, index: usize },
}

impl FollowLeg {
    pub(super) fn walk_tiles(&self) -> Option<&[WorldTile]> {
        match self {
            Self::Legacy(Leg::Walk { tiles }) => Some(tiles),
            Self::Legacy(Leg::Transport { .. } | Leg::Operate { .. }) => None,
            Self::Plan { plan, index } => match plan_retained_leg(plan, *index)? {
                nav_planner::router::CompactRouteLeg::Transport(_)
                | nav_planner::router::CompactRouteLeg::Operate(_) => None,
                nav_planner::router::CompactRouteLeg::Walk(tiles) => Some(tiles),
            },
        }
    }

    pub(super) fn into_transport(self) -> Leg {
        match self {
            Self::Legacy(leg @ (Leg::Transport { .. } | Leg::Operate { .. })) => leg,
            Self::Legacy(Leg::Walk { .. }) => unreachable!("walk leg routed as transport"),
            Self::Plan { plan, index } => {
                let leg = plan_owned_leg(&plan, index)
                    .expect("retained route plan leg remains addressable");
                if matches!(leg, Leg::Walk { .. }) {
                    unreachable!("compact route walk leg routed as transport");
                }
                leg
            }
        }
    }
}

/// Actual encrypted-sink cost for this follow's walk dispatches. Refusals
/// and other no-write outcomes leave the tick's allowance available.
#[derive(Default)]
pub(super) struct WalkPacketBudget {
    last_commit_tick: Option<u32>,
}

impl WalkPacketBudget {
    pub(super) fn allows(&self, tick: u32, observed: Option<u64>) -> bool {
        observed.is_none() || self.last_commit_tick != Some(tick)
    }

    pub(super) fn record(&mut self, tick: u32, before: Option<u64>, after: Option<u64>) {
        if before
            .zip(after)
            .is_some_and(|(before, after)| after > before)
        {
            self.last_commit_tick = Some(tick);
        }
    }
}

/// The legs still to work and current hop state. Budgets are captured at
/// start; callbacks stay with the caller's options.
pub(super) struct FollowRun {
    pub(super) stun_wait: Option<u32>,
    pub(super) stun_recovery_used: bool,
    pub(super) legs: RouteLegSource,
    pub(super) pending_leg: Option<FollowLeg>,
    /// The index (in the original route) of the leg being worked, reported
    /// in `Blocked`; grows as legs complete.
    pub(super) leg_index: usize,
    /// Walk hops performed so far (the m8aq `hops` counter).
    pub(super) hops: u32,
    pub(super) max_hops: u32,
    pub(super) close_enough: i32,
    pub(super) budget: u32,
    /// Shared by every walk hop and stalled resend in this follow.
    pub(super) walk_packet_budget: WalkPacketBudget,
    /// Observed ticks the current transport leg has waited for its loc to
    /// appear: one per `PLAYER_INFO` packet, as every follower clock counts.
    pub(super) loc_wait: TickCount,
    /// Refused clicks this follow may still sit out while nothing was
    /// clicked yet (frozen `CANDIDATE_SETTLE_TRIES`, one budget per walk).
    pub(super) settle_left: u32,
    /// The tick a sat-out refusal is retried at (frozen `delayTicks(2)`).
    pub(super) settle_until: Option<u32>,
    /// The player's packed tile ([`api::query::pack_fix`]; zero is none) and
    /// the observed tick of the previous poll, kept only while a walk of this
    /// follow is in flight (a walk hop, or a transport hop's approach walk).
    /// Cleared while a transport hop works, so its landing is never read as a
    /// relocation ([`TravelOutcome::Relocated`]).
    pub(super) seen_fix: u32,
    pub(super) seen_tick: u32,
    pub(super) walk: Option<WalkHop>,
    pub(super) transport: Option<TransportHop>,
    /// The active transport leg's content-derived crossing dialogue state.
    pub(super) dialogue: DialogueRun,
}

impl FollowRun {
    pub(super) fn start(route: Route, options: &TravelOptions<'_>) -> FollowRun {
        Self::with_legs(RouteLegSource::Legacy(route.legs.into()), options)
    }

    pub(super) fn start_plan(plan: RoutePlanLease, options: &TravelOptions<'_>) -> FollowRun {
        let leg_count = plan_leg_count(&plan);
        Self::with_legs(
            RouteLegSource::Plan {
                plan,
                next_leg: 0,
                leg_count,
            },
            options,
        )
    }

    fn with_legs(legs: RouteLegSource, options: &TravelOptions<'_>) -> FollowRun {
        FollowRun {
            stun_wait: None,
            stun_recovery_used: false,
            legs,
            pending_leg: None,
            leg_index: 0,
            hops: 0,
            max_hops: options.max_hops,
            close_enough: options.close_enough,
            budget: options.budget_ticks_per_hop,
            walk_packet_budget: WalkPacketBudget::default(),
            loc_wait: TickCount::default(),
            settle_left: SCENE_SETTLE_TRIES,
            settle_until: None,
            seen_fix: 0,
            seen_tick: 0,
            walk: None,
            transport: None,
            dialogue: DialogueRun::default(),
        }
    }

    pub(super) fn next_leg(&mut self) -> Option<FollowLeg> {
        if let Some(leg) = self.pending_leg.take() {
            return Some(leg);
        }
        match &mut self.legs {
            RouteLegSource::Legacy(legs) => legs.pop_front().map(FollowLeg::Legacy),
            RouteLegSource::Plan {
                plan,
                next_leg,
                leg_count,
            } => {
                if *next_leg >= *leg_count {
                    return None;
                }
                let index = *next_leg;
                *next_leg += 1;
                Some(FollowLeg::Plan {
                    plan: plan.clone(),
                    index,
                })
            }
        }
    }

    pub(super) fn requeue_transport(&mut self, leg: Leg) {
        self.pending_leg = Some(FollowLeg::Legacy(leg));
    }
}

/// The outcome of one settle poll inside a follow step.
#[derive(Debug)]
pub(super) enum Poll {
    /// The hop is still being watched: the call ends (`None` to the host).
    Watching,
    /// The hop's leg completed: the run may start the next leg (or finish)
    /// in the same call.
    LegDone,
    /// The run terminated on this poll.
    Terminal(TravelOutcome),
}

pub(super) fn wait_status_for_leg(
    leg: &FollowLeg,
) -> Option<(TravelWaitReason, Option<WorldTile>, Option<LocId>)> {
    match leg {
        FollowLeg::Legacy(leg) => Some(legacy_wait_status(leg)),
        FollowLeg::Plan { plan, index } => {
            let step = plan_retained_leg(plan, *index)?;
            Some(plan_wait_status(&step))
        }
    }
}

fn legacy_wait_status(leg: &Leg) -> (TravelWaitReason, Option<WorldTile>, Option<LocId>) {
    match leg {
        Leg::Walk { tiles } => (TravelWaitReason::Walk, tiles.last().copied(), None),
        Leg::Transport { edge } => (
            TravelWaitReason::Transport(edge.kind),
            Some(edge.at),
            Some(LocId::new(edge.loc_id)),
        ),
        Leg::Operate { action } => (
            TravelWaitReason::Operate,
            Some(action.at),
            Some(LocId::new(action.loc_id)),
        ),
    }
}

fn plan_wait_status(
    step: &nav_planner::router::CompactRouteLeg,
) -> (TravelWaitReason, Option<WorldTile>, Option<LocId>) {
    match step {
        nav_planner::router::CompactRouteLeg::Walk(tiles) => {
            (TravelWaitReason::Walk, tiles.last().copied(), None)
        }
        nav_planner::router::CompactRouteLeg::Transport(step) => (
            TravelWaitReason::Transport(step.kind()),
            Some(step.anchor()),
            Some(LocId::new(step.loc_id())),
        ),
        nav_planner::router::CompactRouteLeg::Operate(step) => (
            TravelWaitReason::Operate,
            Some(step.at()),
            Some(LocId::new(step.action().loc_id)),
        ),
    }
}
