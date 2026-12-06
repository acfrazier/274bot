//! Dialogue drive step: sends, approach and gap handling.

use super::*;

/// The combat signals one observation carries into `combat_closed`.
pub(super) struct CombatSignal {
    pub(super) in_combat: bool,
    pub(super) attacker_evidence: bool,
}

impl Dialogue {
    pub(crate) fn last_send(&self) -> Option<DialogueSend> {
        self.last_send
    }

    /// This dialogue's approach walk receipt, read before a poll because a failed machine drops its
    /// walk request.
    pub(crate) fn approach_walk(
        &self,
        cx: &ActionContext<'_>,
    ) -> Option<Option<crate::native::WalkEnd>> {
        if self.phase != Phase::Approach {
            return None;
        }
        Some(
            (self.walk_request_id != 0)
                .then(|| cx.walk_receipt(self.walk_request_id))
                .flatten()
                .map(|receipt| receipt.end.clone()),
        )
    }

    /// Use the same visible-target and live-reach predicate as `open`.
    /// Callers must inspect it before a completed approach can retarget.
    pub(crate) fn target_ready(&self, cx: &ActionContext<'_>) -> bool {
        self.npc_id()
            .and_then(|id| nearest_talk(cx, id))
            .is_some_and(|target| {
                approach_goal(cx, &target, self.args.options.local_approach).close
            })
    }

    /// A visible target is outside the final two-tile server approach.
    /// Missing actors cannot prove movement; this check needs no reach flood.
    pub(crate) fn target_out_of_range(&self, cx: &ActionContext<'_>) -> bool {
        let snapshot = cx.snapshot();
        let Some(here) = snapshot.here() else {
            return false;
        };
        self.npc_id()
            .and_then(|id| nearest_talk(cx, id))
            .and_then(|target| {
                api::query::npc_footprint_distance(here.value, target.npc.network, target.npc.size)
            })
            .is_some_and(|distance| distance > 2)
    }

    /// Quiet ticks this conversation waits after the chat closes, and after
    /// each re-arm signal.
    pub(super) fn gap_ticks(&self) -> u64 {
        self.args
            .options
            .gap_ticks
            .map_or(DIALOG_GAP_TICKS, u64::from)
    }

    pub(super) fn npc_id(&self) -> Option<i32> {
        match &self.args.target {
            DialogueTarget::Npc { id, .. } => Some(*id),
            DialogueTarget::Continuation => None,
        }
    }
    pub(super) fn chat_transition_acknowledgement(
        &self,
        cx: &ActionContext<'_>,
    ) -> ChatTransitionAck {
        let Some(request_id) = self.chat_advance_request_id else {
            return if self.chat_page_owned {
                ChatTransitionAck::Accepted
            } else {
                ChatTransitionAck::Failed
            };
        };
        let Some(receipt) = cx.interaction_receipt(request_id) else {
            return ChatTransitionAck::Pending;
        };
        let evidence = cx.evidence();
        if !receipt.accepted || receipt.evidence.run != evidence.run {
            ChatTransitionAck::Failed
        } else if evidence.tick <= receipt.evidence.tick {
            ChatTransitionAck::Pending
        } else {
            ChatTransitionAck::Accepted
        }
    }

    /// Combat closed the chat: no page open, health-bar window raised, and attacker evidence after
    /// this dialogue began. A projectile counts alone; a hitmark, animation or spot animation needs
    /// an attacking actor or a fight going on. A closed chat with no new mark is content's own close.
    pub(super) fn combat_closed(
        &mut self,
        cx: &ActionContext<'_>,
        page_open: bool,
        signal: CombatSignal,
    ) -> bool {
        let attacker = signal.attacker_evidence && attacker_visible(cx, self.npc_index);
        let landed = api::snapshot::AttackMarks::attack_landed(
            self.attack_baseline,
            local_attack_marks(cx),
            api::snapshot::AttackEvidence {
                fight_going: self.fight_going,
                attacker,
            },
        );
        self.fight_going = api::snapshot::AttackMarks::fight_going(
            self.fight_going,
            api::snapshot::CombatWitness {
                in_combat: signal.in_combat,
                attacker,
            },
        );
        DialogueOutcome::combat_interrupted(crate::dialogue_outcome::CombatSignal {
            chat_open: page_open,
            in_combat: signal.in_combat,
            attacker_evidence: signal.attacker_evidence && landed,
        })
    }

    /// This driver's own Continue was accepted and a later observed tick arrived; an accept on the
    /// send tick is not yet proof that the next page is up.
    pub(super) fn continue_receipt_acknowledged(&self, cx: &ActionContext<'_>) -> bool {
        let Some(request_id) = self.chat_advance_request_id else {
            return false;
        };
        let Some(receipt) = cx.interaction_receipt(request_id) else {
            return false;
        };
        let evidence = cx.evidence();
        receipt.accepted
            && receipt.evidence.run == evidence.run
            && evidence.tick
                >= receipt
                    .evidence
                    .tick
                    .saturating_add(CONTINUE_ENGINE_TICKS + DIALOGUE_OBSERVE_TICKS)
    }

    /// Mark the pending `prefer` entry only after the answer's own receipt is accepted; queueing
    /// the answer is not acceptance.
    pub(super) fn mark_answer_once(&mut self, cx: &ActionContext<'_>) {
        let Some((index, request_id)) = self.pending_prefer.take() else {
            return;
        };
        let accepted = cx
            .interaction_receipt(request_id)
            .is_some_and(|receipt| receipt.accepted);
        if accepted {
            self.answers_used |= 1u32.checked_shl(index as u32).unwrap_or(0);
        }
    }
    pub(super) fn cancel_talk_request(&mut self, cx: &mut ActionContext<'_>) {
        if let Some(request_id) = self.talk_request_id.take() {
            cx.cancel_request(request_id);
        }
        self.talk_baseline = None;
        self.talk_chat_mark = None;
    }

    /// Named terminal failure of an approach whose retries are spent; names the NPC and last seen
    /// tile when it is missing from the snapshot.
    pub(super) fn approach_error(&self, cx: &ActionContext<'_>, why: WalkFailure) -> ActionError {
        let text = match why {
            WalkFailure::NoRoute(detail) => format!("no route to the NPC: {detail}"),
            WalkFailure::Ended(detail) => {
                format!("the walk ended before the NPC was in reach: {detail}")
            }
            WalkFailure::Late => format!(
                "the walk did not reach the NPC by observed tick {}",
                self.content_deadline_tick
            ),
            WalkFailure::NoAnswer => format!(
                "the router did not answer the route assessment by observed tick {}",
                self.content_deadline_tick
            ),
            WalkFailure::NpcKeepsMoving => "the NPC kept moving through every replan".to_owned(),
        };
        let text = match &self.args.target {
            DialogueTarget::Npc { id, name } if nearest_talk(cx, *id).is_none() => {
                let tile = self.last_seen_tile;
                format!(
                    "{text}; {name} is not in view, last seen at ({}, {}, level {})",
                    tile.x, tile.z, tile.level
                )
            }
            _ => text,
        };
        let reason = if self.refusal_recovery_active {
            format!("{DIALOGUE_REFUSAL}; recovery walk failed: {text}")
        } else {
            format!("dialogue approach failed: {text}")
        };
        ActionError::Failed(Arc::from(reason))
    }

    /// Cancel the walk and the route assessment, whichever is in flight.
    pub(super) fn cancel_route(&mut self, cx: &mut ActionContext<'_>) {
        cx.cancel_request(self.walk_request_id);
        self.walk_request_id = 0;
        cx.cancel_request(self.assess_request_id);
        self.assess_request_id = 0;
    }

    /// Record a started walk. Its deadline counts observed ticks from the
    /// tick on which the walk was requested.
    pub(super) fn begin_walk(
        &mut self,
        cx: &ActionContext<'_>,
        request_id: u64,
        budget_ticks: u32,
    ) {
        self.walk_request_id = request_id;
        self.phase = Phase::Approach;
        self.content_deadline_tick = cx.evidence().tick.saturating_add(u64::from(budget_ticks));
    }

    /// Start the goal's walk: the stand beside the NPC, or its tile for the router; the route
    /// length is the walk budget.
    pub(super) fn start_route(
        &mut self,
        cx: &mut ActionContext<'_>,
        goal: ApproachGoal,
    ) -> Result<(), ActionError> {
        let request = reach::walk_request(goal.tile, goal.radius, None, cx.evidence());
        let previous = self.walk_request_id;
        match goal.route_steps {
            Some(steps) => {
                let request_id = cx.walk(request)?;
                self.begin_walk(
                    cx,
                    request_id,
                    steps.saturating_add(DIALOGUE_APPROACH_SLACK_TICKS),
                );
            }
            None => {
                self.assess_request_id = cx.assess_walk(request)?;
                self.walk_request_id = 0;
                self.phase = Phase::Plan;
                self.content_deadline_tick =
                    cx.evidence().tick.saturating_add(DIALOGUE_ASSESS_TICKS);
            }
        }
        if previous != 0 && previous != self.walk_request_id {
            cx.cancel_request(previous);
        }
        self.plan_npc = goal.npc;
        self.plan_tile = goal.tile;
        self.plan_radius = goal.radius;
        self.last_seen_tile = goal.npc;
        self.talk_arrival_tick = None;
        self.talk_message_tick = None;
        Ok(())
    }

    /// Follow the route. A refusal stops at once. A retryable failure gets a
    /// fresh plan from the observed position on a later tick.
    pub(super) fn poll_route(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        goal: ApproachGoal,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if self.phase == Phase::Plan {
            return self.poll_plan(cx, tick, goal);
        }
        let receipt = (self.walk_request_id != 0)
            .then(|| cx.walk_receipt(self.walk_request_id).cloned())
            .flatten();
        if let Some(receipt) = receipt.as_ref() {
            if !crate::native::WalkRetryState::retryable_receipt(receipt)
                && receipt.end != crate::native::WalkEnd::Arrived
            {
                self.cancel_route(cx);
                return Poll::Ready(Err(receipt
                    .clone()
                    .into_arrival()
                    .expect_err("non-arrival walk receipt must return an error")));
            }
        }
        if receipt.is_none() && tick < self.content_deadline_tick {
            return Poll::Pending;
        }
        let why = match receipt.as_ref() {
            Some(receipt) => WalkFailure::Ended(
                receipt
                    .failure_detail()
                    .unwrap_or_else(|| Arc::from(format!("{:?}", receipt.end))),
            ),
            None => WalkFailure::Late,
        };
        if goal.npc != self.plan_npc {
            if self.approach_replans_left == 0 {
                self.cancel_route(cx);
                return Poll::Ready(Err(self.approach_error(cx, WalkFailure::NpcKeepsMoving)));
            }
            std::task::ready!(crate::native::defer_budget(self.start_route(cx, goal)))?;
            self.approach_replans_left -= 1;
            self.walk_recovery.reset();
            return Poll::Pending;
        }
        self.walk_failed(cx, tick, why)
    }

    /// `Phase::Plan`: wait for the router's route length, then walk with it.
    /// Only the router's no-route refusal uses the bounded retry budget.
    pub(super) fn poll_plan(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        goal: ApproachGoal,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if self.assess_request_id == 0 {
            return self.poll_plan_start(cx, tick, goal);
        }
        let Some(receipt) = cx.assess_receipt(self.assess_request_id) else {
            if tick >= self.content_deadline_tick {
                return self.walk_failed(cx, tick, WalkFailure::NoAnswer);
            }
            return Poll::Pending;
        };
        if let Some(refusal) = &receipt.refusal {
            let detail = receipt
                .detail
                .clone()
                .unwrap_or_else(|| Arc::from(refusal.to_string()));
            if matches!(
                refusal,
                crate::native::WalkRefusal::NoRouteWithinBounds { .. }
            ) {
                return self.walk_failed(cx, tick, WalkFailure::NoRoute(detail));
            }
            self.cancel_route(cx);
            return Poll::Ready(Err(ActionError::Blocked(detail)));
        }
        let route_ticks = receipt.route_ticks;
        let request = reach::walk_request(self.plan_tile, self.plan_radius, None, cx.evidence());
        let request_id = std::task::ready!(crate::native::defer_budget(cx.walk(request)))?;
        cx.cancel_request(self.assess_request_id);
        self.assess_request_id = 0;
        self.begin_walk(
            cx,
            request_id,
            route_ticks.saturating_add(DIALOGUE_APPROACH_SLACK_TICKS),
        );
        Poll::Pending
    }

    fn poll_plan_start(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        goal: ApproachGoal,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if tick < self.due_tick {
            return Poll::Pending;
        }
        std::task::ready!(crate::native::defer_budget(self.start_route(cx, goal)))?;
        self.walk_recovery.action_submitted();
        Poll::Pending
    }

    /// A route failed with the NPC still or unseen. Spend a bounded fresh
    /// plan from the observed position, or report the last failure once spent.
    pub(super) fn walk_failed(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        why: WalkFailure,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let walk_request_id = self.walk_request_id;
        let assess_request_id = self.assess_request_id;
        let attempt = self.walk_recovery.retry_attempt_number().saturating_sub(1);
        let retry = self.walk_recovery.observe_retryable(true);
        let result = if retry { "retry" } else { "exhausted" };
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "quester-dialogue-approach-{result} tick={tick} attempt={attempt}/{} remaining={} walk_request={walk_request_id} assess_request={assess_request_id} goal={:?} reason={why:?}",
            crate::native::QUEST_WALK_MAX_ATTEMPTS,
            crate::native::QUEST_WALK_MAX_ATTEMPTS.saturating_sub(attempt),
            self.plan_tile,
        );
        self.cancel_route(cx);
        if !retry {
            return Poll::Ready(Err(self.approach_error(cx, why)));
        }
        self.phase = Phase::Plan;
        self.due_tick = tick.saturating_add(1);
        Poll::Pending
    }
}
