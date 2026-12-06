//! The running `interact` step: its round state, the prerequisite-probe surface and the retarget rule.

use super::approach::ApproachRecovery;
use super::dialogue;
use super::interact::InteractPlan;
use super::observe::inventory_count;
use super::reach;
use crate::native::{ActionError, ActionHandle, NativeActions};
use crate::quester::compile::{PredicatePlan, StepContext, StepOutcome, StepRun};
use crate::quester::prereq::{reach::PrereqReach, walk::PrereqWalk};
use crate::reach_rules::Target;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

pub(crate) struct InteractRun {
    pub(super) kind: reach::ReachKind,
    pub(super) op: Arc<str>,
    pub(super) tile: Option<WorldTile>,
    pub(super) radius: i32,
    pub(super) wait_if_missing: bool,
    pub(super) deadline: Option<Duration>,
    pub(super) dialogue_cap: Option<Duration>,
    pub(super) dialogue_page: Option<(i32, bool, u64)>,
    pub(super) missing_deadline: Option<Duration>,
    pub(super) waiting: Option<&'static str>,
    pub(super) settle_duration: Duration,
    pub(super) walk: Option<PrereqWalk>,
    pub(super) recovery: ApproachRecovery,
    /// The alternate wall-side tile selected for the approach, retained across retries.
    pub(super) wall_fallback_tile: Option<WorldTile>,
    pub(super) reach: Option<PrereqReach>,
    pub(super) default_dialogue: bool,
    pub(super) dialogue_options: Option<dialogue::DialogueOptions>,
    pub(super) dialogue: Option<ActionHandle<dialogue::Dialogue>>,
    pub(super) dialogue_started: Option<Duration>,
    pub(super) dialogue_completed: bool,
    pub(super) accepted_tick: Option<u64>,
    pub(super) scene_activity_observed: bool,
    /// The accepted click's target was within interaction range when the
    /// click was chosen or when its receipt was read.
    pub(super) scene_in_range_at_acceptance: bool,
    pub(super) until: Option<(i32, i32)>,
    pub(super) until_progress: Option<i32>,
    pub(super) wait_until: Option<Arc<dyn PredicatePlan>>,
    /// Authored exact loc tile; `None` makes the target fungible.
    pub(super) target_tile: Option<WorldTile>,
    pub(super) reachable_only: bool,
    /// Whether the operation's approach trigger (`[aploc…]`, `[apnpc…]`) serves the
    /// click from the engine's approach range instead of from a stand.
    pub(super) approach: reach::ApproachMode,
    /// The fungible loc chosen for this round's stand approach.
    pub(super) round_pick: Option<WorldTile>,
    pub(super) retargets_left: u8,
    pub(super) round_before: Option<i32>,
    pub(super) round_deadline: Option<Duration>,
    pub(super) round_accepted: bool,
    pub(super) started: bool,
    /// The retry of a step that failed with its dialogue page open: the first
    /// poll continues that page instead of approaching the target.
    pub(super) open_page: bool,
}

impl InteractRun {
    pub(super) fn new(plan: &InteractPlan, until: Option<(i32, i32)>) -> Self {
        Self {
            kind: plan.kind.clone(),
            op: Arc::clone(&plan.op),
            tile: plan.tile,
            radius: plan.radius,
            wait_if_missing: plan.wait_if_missing,
            deadline: None,
            dialogue_cap: None,
            dialogue_page: None,
            missing_deadline: None,
            waiting: None,
            settle_duration: Duration::from_millis(plan.settle_ms.unwrap_or(20_000)),
            recovery: ApproachRecovery::default(),
            walk: None,
            wall_fallback_tile: None,
            reach: None,
            default_dialogue: plan.default_dialogue,
            dialogue_options: plan.dialogue_options.clone(),
            dialogue: None,
            dialogue_started: None,
            dialogue_completed: false,
            accepted_tick: None,
            scene_activity_observed: false,
            scene_in_range_at_acceptance: false,
            until,
            until_progress: None,
            wait_until: plan.wait_until.clone(),
            target_tile: plan.target_tile,
            reachable_only: plan.reachable_only,
            approach: plan.approach,
            round_pick: None,
            retargets_left: reach::RETARGET_LIMIT,
            round_before: None,
            round_deadline: None,
            round_accepted: false,
            started: false,
            open_page: false,
        }
    }

    /// One exact prerequisite op; the enclosing runner owns landing/refusal and tick waits.
    pub(crate) fn prereq_probe(
        crossing: &api::prereq_steps::CrossingId,
        loc_tile: WorldTile,
        op: Arc<str>,
    ) -> Self {
        Self::new(
            &InteractPlan {
                kind: reach::ReachKind::Loc {
                    id: Some(crossing.loc_id),
                    name: None,
                },
                op,
                modal_root: None,
                tile: Some(crossing.at),
                radius: 1,
                wait_if_missing: false,
                settle_ms: None,
                ambiguous: false,
                default_dialogue: false,
                dialogue_options: None,
                until: None,
                wait_until: None,
                target_tile: Some(loc_tile),
                reachable_only: true,
                approach: reach::ApproachMode::Never,
            },
            None,
        )
    }

    pub(crate) fn poll_prereq_click(
        &mut self,
        actions: &mut crate::native::NativeActions,
        cx: &mut crate::native::ActionContext<'_>,
    ) -> Poll<Result<(), ActionError>> {
        if self.reach.is_none() {
            self.reach = Some(std::task::ready!(crate::native::defer_budget(
                PrereqReach::begin_unresolved(
                    reach::ReachArgs {
                        kind: self.kind.clone(),
                        op: Arc::clone(&self.op),
                        anchor: self.tile,
                        radius: self.radius,
                        wait_if_missing: false,
                        target_tile: self.target_tile,
                        reachable_only: true,
                        approach: reach::ApproachMode::Never,
                    },
                    actions,
                    cx
                ),
            ))?);
        }
        let handle = self.reach.as_mut().expect("probe has a reach owner");
        // Keep that owner alive while its content acknowledgement is awaited.
        if handle.inspect(reach::Reach::request_id).unwrap_or(0) != 0 {
            return Poll::Ready(Ok(()));
        }
        match handle.poll(actions, cx, None) {
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => Poll::Ready(Err(ActionError::Failed(
                "prerequisite op ended before a click".into(),
            ))),
            Poll::Pending => {
                if handle.inspect(reach::Reach::request_id).unwrap_or(0) == 0 {
                    Poll::Pending
                } else {
                    Poll::Ready(Ok(()))
                }
            }
        }
    }

    pub(crate) fn prereq_send(
        &self,
        cx: &mut crate::native::ActionContext<'_>,
    ) -> Option<(u64, Option<crate::native::InteractionReceipt>)> {
        self.reach.as_ref()?.inspect_in(cx, |reach, cx| {
            let id = reach.request_id();
            (id, cx.interaction_receipt(id).copied())
        })
    }

    pub(crate) fn prereq_revoker(&self) -> Option<crate::native::ActionRevoker> {
        self.reach.as_ref()?.current_revoker()
    }

    pub(super) fn clear_round(&mut self) {
        self.dialogue_page = None;
        self.reach = None;
        self.wall_fallback_tile = None;
        self.started = false;
        self.round_pick = None;
        self.retargets_left = reach::RETARGET_LIMIT;
        self.round_before = None;
        self.round_deadline = None;
        self.round_accepted = false;
        self.dialogue_started = None;
        self.dialogue_completed = false;
        self.accepted_tick = None;
        self.scene_activity_observed = false;
        self.scene_in_range_at_acceptance = false;
        self.recovery.reset();
    }

    /// Only a reachable match may be clicked: authored reachability, or
    /// unanchored inventory repetition.
    pub(super) fn strict(&self) -> bool {
        self.reachable_only || (self.tile.is_none() && self.until.is_some())
    }

    /// The loc this round is pinned to: the authored tile, else the chosen one.
    pub(super) fn pinned_tile(&self) -> Option<WorldTile> {
        self.target_tile.or(self.round_pick)
    }

    pub(super) fn loc_selector(&self) -> Option<(Option<i32>, Option<&str>, i32)> {
        match &self.kind {
            reach::ReachKind::Loc { id, name } => Some((*id, name.as_deref(), reach::PROBE_RADIUS)),
            reach::ReachKind::Name { name } => Some((None, Some(name.as_ref()), self.radius)),
            _ => None,
        }
    }

    /// While an approach walk runs, switch to a reachable match the chooser now ranks first, within
    /// `reach::RETARGET_STEPS`; bounded per round.
    pub(super) fn retarget_while_walking(&mut self, cx: &crate::native::ActionContext<'_>) -> bool {
        if self.target_tile.is_some() || self.retargets_left == 0 {
            return false;
        }
        let none = reach::Avoid::default();
        let found = match self.loc_selector() {
            Some(selector) => self.retarget_loc(cx, selector, &none),
            None => self.retarget_actor(cx, &none),
        };
        let Some((steps, pick)) = found else {
            return false;
        };
        if steps > reach::RETARGET_STEPS {
            return false;
        }
        self.round_pick = pick;
        self.retargets_left -= 1;
        true
    }

    /// The loc the chooser ranks first among the reachable ones, unless it is the round's own
    /// pick, with its steps when it is strictly nearer than that pick.
    fn retarget_loc(
        &self,
        cx: &crate::native::ActionContext<'_>,
        selector: (Option<i32>, Option<&str>, i32),
        none: &reach::Avoid,
    ) -> Option<(u32, Option<WorldTile>)> {
        let (id, name, radius) = selector;
        let loc = reach::choose_loc(
            cx,
            reach::LocQuery {
                id,
                name,
                op: Some(&self.op),
                target_tile: None,
            },
            reach::Area::new(self.tile, radius),
            none,
        )
        .reachable()
        .filter(|loc| Some(loc.tile) != self.round_pick)?;
        let steps = Target::loc(loc).steps(cx.snapshot())?;
        let current = self
            .round_pick
            .and_then(|pick| self.loc_steps(cx, selector, pick, none));
        current
            .is_none_or(|current| steps < current)
            .then_some((steps, Some(loc.tile)))
    }

    /// The steps to the loc the chooser picks with `pick` pinned, when that pick is reachable.
    fn loc_steps(
        &self,
        cx: &crate::native::ActionContext<'_>,
        selector: (Option<i32>, Option<&str>, i32),
        pick: WorldTile,
        none: &reach::Avoid,
    ) -> Option<u32> {
        let (id, name, radius) = selector;
        reach::choose_loc(
            cx,
            reach::LocQuery {
                id,
                name,
                op: Some(&self.op),
                target_tile: Some(pick),
            },
            reach::Area::new(self.tile, radius),
            none,
        )
        .reachable()
        .and_then(|loc| Target::loc(loc).steps(cx.snapshot()))
    }

    /// The NPC or ground item the chooser ranks first among the reachable ones, with its steps.
    fn retarget_actor(
        &self,
        cx: &crate::native::ActionContext<'_>,
        none: &reach::Avoid,
    ) -> Option<(u32, Option<WorldTile>)> {
        match &self.kind {
            reach::ReachKind::Npc { id, .. } => reach::choose_npc(
                cx,
                *id,
                Some(&self.op),
                reach::Area::new(self.tile, self.radius),
                none,
            )
            .reachable()
            .and_then(|npc| Target::npc(npc).steps(cx.snapshot()))
            .map(|steps| (steps, None)),
            reach::ReachKind::Ground { id, .. } => reach::choose_ground(
                cx,
                *id,
                None,
                reach::ground_area(self.tile, self.radius),
                none,
            )
            .reachable()
            .and_then(|item| item.steps)
            .map(|steps| (steps, None)),
            _ => None,
        }
    }

    pub(super) fn note_dialogue_progress(&mut self, cx: &crate::native::ActionContext<'_>) {
        if self.default_dialogue || self.dialogue.is_none() {
            return;
        }
        let now = cx.active_now();
        let Some(deadline) = self.deadline.filter(|deadline| now <= *deadline) else {
            return;
        };
        let Some(chat) = cx.snapshot().chat_modal() else {
            return;
        };
        let chat = chat.value;
        if chat.root == -1 && chat.continue_component_id == -1 {
            return;
        }
        let page = (
            chat.root,
            chat.continue_component_id != -1,
            api::snapshot::chat_page_fingerprint(
                chat.texts,
                chat.options
                    .iter()
                    .map(|option| (option.component_id, option.text.as_str())),
            ),
        );
        if self.dialogue_page != Some(page) {
            self.dialogue_page = Some(page);
            self.deadline = Some(
                deadline
                    .max(now.saturating_add(self.settle_duration))
                    .min(self.dialogue_cap.expect("armed interact deadline")),
            );
        }
    }

    pub(super) fn note_until_progress(&mut self, cx: &crate::native::ActionContext<'_>) {
        let Some((id, _)) = self.until else {
            return;
        };
        let Some(count) = inventory_count(cx, id) else {
            return;
        };
        match self.until_progress {
            None => self.until_progress = Some(count),
            Some(best) if count > best => {
                self.until_progress = Some(count);
                let now = cx.active_now();
                if self.deadline.is_some_and(|deadline| now < deadline) {
                    self.deadline = Some(now + self.settle_duration);
                }
            }
            Some(_) => {}
        }
    }
}

impl StepRun for InteractRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        self.poll_round(cx, true)
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        self.walk = None;
        self.reach = None;
        self.dialogue = None;
    }

    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        let name = match &self.kind {
            reach::ReachKind::Ground { obj, .. } | reach::ReachKind::Held { obj, .. } => obj,
            reach::ReachKind::Npc { name, .. } | reach::ReachKind::Name { name } => name,
            reach::ReachKind::Loc { name, .. } => name.as_ref()?,
        };
        Some((self.waiting?, name))
    }
}
