//! The herd run's state and lifecycle: run-off, the follow walk to a walking NPC, the recovery
//! record, and the end of an attempt.
use super::super::super::compile::{PredicateContext, StepContext, StepOutcome};
use super::geometry::{distance, walk_length};
use super::prod::Push;
use super::progress::{DistanceProgress, DistanceWindow};
use super::timing::{HomeWait, TimerPhase};
use super::walk::{RunMode, StandArgs, StandWalk};
use super::*;
use crate::native::{ActionHandle, RunPolicyLease};
use crate::quester::npc_pin::NpcSighting;
use api::selected::Truth;
use std::task::Poll;

pub(super) struct Run {
    pub(super) plan: Arc<Config>,
    pub(super) goal: Option<StepGoal>,
    pub(super) started: u64,
    pub(super) last_tick: u64,
    pub(super) polled: bool,
    pub(super) pin: Option<NpcSighting>,
    pub(super) prods: u32,
    pub(super) completed_push: bool,
    pub(super) progress: Option<DistanceProgress>,
    pub(super) signal_armed: bool,
    pub(super) pushed: Option<ActionHandle<Push>>,
    pub(super) walk: Option<ActionHandle<StandWalk>>,
    pub(super) chat_since: i32,
    pub(super) policy: Option<RunPolicyLease>,
    pub(super) run_on: Option<bool>,
    pub(super) run_toggle: Option<ActionHandle<RunMode>>,
    pub(super) terminal: Option<Result<(), ActionError>>,
    pub(super) previous_npc: Option<WorldTile>,
    /// The pinned NPC's network tile changed on this observed tick.
    pub(super) npc_stepped: bool,
    /// That step moved the NPC away from the goal.
    pub(super) npc_homeward: bool,
    pub(super) home_wait: Option<HomeWait>,
    /// The local player's tile at the previous poll.
    pub(super) player: Option<WorldTile>,
    /// The local player's tile changed since the previous tick.
    pub(super) player_moved: bool,
    pub(super) last_prod: Option<u64>,
    pub(super) recovery: Option<Recovery>,
    pub(super) timer: TimerPhase,
    pub(super) still_prods: u32,
}

pub(super) struct Recovery {
    pub(super) started: u64,
    pub(super) last_detail: RetryDetail,
}

pub(super) enum RetryDetail {
    Walk(ActionError),
    Still {
        accepted: u32,
        npc: WorldTile,
        push: WorldTile,
        refused: bool,
    },
    Occupied(WorldTile),
    Cadence,
    Regression(DistanceWindow),
}

impl std::fmt::Display for RetryDetail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Walk(error) => write!(f, "{error}"),
            Self::Still { accepted, npc, push, refused } => write!(
                f,
                "herd Prod accepted {accepted} consecutive times at npc={},{} push={},{} without a confirmed one-tile Prod{}",
                npc.x, npc.z, push.x, push.z,
                if *refused { "; the last one got \"I can't reach that!\"" } else { "" },
            ),
            Self::Occupied(push) => write!(
                f, "herd push tile {},{} holds an observed NPC or player", push.x, push.z,
            ),
            Self::Cadence => f.write_str("herd could not re-prod within 9 observed ticks"),
            Self::Regression(window) => write!(
                f,
                "herd regressed more than 3 goal tiles over 29 observed ticks: {window}",
            ),
        }
    }
}
impl Run {
    pub(super) fn finish(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        result: Result<(), ActionError>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.walk = None;
        self.pushed = None;
        if self.terminal.is_none() {
            self.terminal = Some(result);
        }
        self.poll_finish(cx)
    }

    pub(super) fn poll_finish(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        // Finish an in-flight run-off; the step never turns run on.
        if self.run_toggle.is_some() {
            if let Err(error) = std::task::ready!(self.run_off(cx)) {
                self.policy = None;
                return Poll::Ready(Err(error));
            }
        }
        self.policy = None;
        Poll::Ready(
            self.terminal
                .take()
                .expect("finishing result")
                .map(|()| StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: None,
                }),
        )
    }

    /// Herding walks: one tile per tick keeps the one-step stand timing.
    pub(super) fn run_off(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<(), ActionError>> {
        if let Some(toggle) = &self.run_toggle {
            self.run_on = Some(std::task::ready!(cx
                .tick
                .actions
                .poll(toggle, &mut cx.tick.cx))?);
            self.run_toggle = None;
        }
        if self.run_on == Some(false) {
            return Poll::Ready(Ok(()));
        }
        self.run_toggle = Some(std::task::ready!(crate::native::defer_budget(
            cx.tick.actions.begin::<RunMode>(false, &mut cx.tick.cx)
        ))?);
        Poll::Pending
    }

    pub(super) fn observe_motion(&mut self, tile: WorldTile) {
        self.npc_stepped = self.previous_npc.is_some_and(|previous| previous != tile);
        self.npc_homeward = self
            .previous_npc
            .filter(|_| self.npc_stepped)
            .and_then(|previous| distance(&self.plan.boxes, previous))
            .zip(distance(&self.plan.boxes, tile))
            .is_some_and(|(before, current)| current > before);
        self.previous_npc = Some(tile);
    }

    pub(super) fn observe_player(
        &mut self,
        here: Option<WorldTile>,
        now: u64,
        previous_poll: Option<u64>,
    ) {
        self.player_moved =
            here.is_some_and(|here| moved_since_last_tick(self.player, previous_poll, here, now));
        self.player = here;
    }

    pub(super) fn cadence_late(&self, now: u64) -> bool {
        self.last_prod
            .is_some_and(|last| now.saturating_sub(last) > MAX_PROD_GAP_TICKS)
    }

    /// The wait owns an escaped timer return. Its Still Prods and the Prod
    /// cadence clock must not start or end the 25-tick approach recovery
    /// while the NPC walks; R2-1's distance windows, `max_ticks` and
    /// `max_prods` stay the terminal bounds.
    pub(super) fn start_home_wait(&mut self, npc: WorldTile, now: u64) {
        let wait = HomeWait::new(&self.plan, npc, now);
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-home-wait-start tick={now} npc={npc:?} spawn={:?} wanderrange={} bound_ticks={} cleared_recovery={}",
            self.plan.anchor,
            self.plan.wanderrange,
            wait.bound,
            self.recovery.is_some(),
        );
        self.home_wait = Some(wait);
        self.recovery = None;
        self.still_prods = 0;
        self.last_prod = None;
    }

    /// Keep a walking NPC inside the client's NPC view without operating on
    /// it. In gh12 a sheep that walked home from 326 left the view and ended
    /// the pass as a lost pin.
    pub(super) fn follow(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
        npc: WorldTile,
        now: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if let Some(walk) = &self.walk {
            match cx.tick.actions.poll(walk, &mut cx.tick.cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(result) => {
                    if let Err(error) = result {
                        api::host_log!(
                            api::hostlog::Category::NavTrace,
                            api::hostlog::Level::Debug,
                            "herd-follow-walk-end tick={now} error={error}",
                        );
                    }
                    self.walk = None;
                }
            }
        }
        let gap = (npc.x - here.x).abs().max((npc.z - here.z).abs());
        if npc.level != here.level || gap <= FOLLOW_TILES {
            return Poll::Pending;
        }
        let Some(view) = crate::reach_rules::flood::live(
            cx.tick.cx.snapshot().reach().map(|r| r.value),
            Some(here),
        ) else {
            return Poll::Pending;
        };
        // The tile beside the NPC on the player's side; the NPC walks away
        // from it, so the click can arrive exactly.
        let target = WorldTile {
            x: npc.x - (npc.x - here.x).signum(),
            z: npc.z - (npc.z - here.z).signum(),
            ..npc
        };
        let Some(steps) = walk_length(view, here, target) else {
            return Poll::Pending;
        };
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-follow tick={now} npc={npc:?} player={here:?} gap_tiles={gap} target={target:?} steps={steps}",
        );
        self.walk = Some(std::task::ready!(crate::native::defer_budget(
            cx.tick.actions.begin::<StandWalk>(
                StandArgs {
                    from: here,
                    target,
                    steps,
                },
                &mut cx.tick.cx,
            )
        ))?);
        Poll::Pending
    }

    pub(super) fn recover(&mut self, now: u64, detail: RetryDetail) {
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-retry tick={now} spent={} budget_ticks={RECOVERY_TICKS} attempts={} detail={detail}",
            self.recovery.as_ref().map_or(0, |recovery| now.saturating_sub(recovery.started)),
            self.prods,
        );
        if let Some(recovery) = &mut self.recovery {
            recovery.last_detail = detail;
        } else {
            self.recovery = Some(Recovery {
                started: now,
                last_detail: detail,
            });
        }
    }

    pub(super) fn retry_error(&mut self) -> ActionError {
        match self.recovery.take().expect("retry detail").last_detail {
            RetryDetail::Walk(error) => error,
            detail => ActionError::Failed(detail.to_string().into()),
        }
    }

    pub(super) fn end_attempt(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        reason: &'static str,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if self.recovery.is_some() {
            let error = self.retry_error();
            return self.finish(cx, Err(error));
        }
        // A bounded pass is one progress window. NPC motion alone, including
        // a walk home, is not progress and must not reset the runner watchdog.
        if self.completed_push
            && self.pushed.is_none()
            && self
                .progress
                .as_ref()
                .is_some_and(DistanceProgress::improved)
        {
            self.finish(cx, Ok(()))
        } else {
            self.finish(cx, Err(ActionError::Failed(reason.into())))
        }
    }

    /// Whether `npc` is a goal NPC of this run: the pinned NPC, or any NPC of its type inside a goal
    /// box.
    pub(super) fn is_goal_npc(&self, npc: &api::snapshot::NpcView) -> bool {
        npc.r#type == Some(self.plan.id as usize)
            && self.pin.is_none_or(|pin| pin.admits(npc))
            && self
                .plan
                .boxes
                .iter()
                .any(|b| super::super::super::path::box_contains(*b, npc.network))
    }

    pub(super) fn at_goal(&self, cx: &StepContext<'_, '_>) -> bool {
        let snapshot = cx.tick.cx.snapshot();
        let Some(npcs) = snapshot.npcs() else {
            return false;
        };
        npcs.value.iter().any(|npc| self.is_goal_npc(npc))
    }

    pub(super) fn signal(&mut self, cx: &StepContext<'_, '_>) -> bool {
        let Some(goal) = self.goal.as_ref() else {
            return false;
        };
        let settled = goal.settle.evaluate(&PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: self.chat_since,
            outcome: None,
        }) == Truth::True;
        // An unconditional settle (All([])) cannot replace the NPC's area
        // goal. Only a newly observed content signal can end the native run.
        if !settled {
            self.signal_armed = true;
        }
        settled && self.signal_armed
    }
}
