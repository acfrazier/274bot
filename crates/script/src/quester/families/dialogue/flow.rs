//! Dialogue approach, page-driving and phase flow.

use super::*;

impl Dialogue {
    /// Hold one modal-wait lease while a phase waits for a page; a new send takes a new lease, and
    /// completing or dropping the machine releases it.
    pub(super) fn sync_modal_wait(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let epoch = (self.steps, self.gap_rearms_left);
        if !self.phase.awaits_page() {
            self.modal_wait = None;
            return Ok(());
        }
        let bound = match self.phase {
            Phase::Open
                if self.talk_request_id.is_some_and(|request| {
                    matches!(
                        cx.interaction_dispatch(request),
                        InteractionDispatch::Queued | InteractionDispatch::Unsent
                    )
                }) =>
            {
                WaitBound::AwaitingDispatch
            }
            Phase::Open | Phase::WaitContinueAck => WaitBound::Tick(self.content_deadline_tick),
            Phase::WaitGap => WaitBound::Tick(self.due_tick),
            _ => WaitBound::ActiveMs(self.deadline_ms),
        };
        if self.modal_wait.is_none() || self.modal_wait_epoch != epoch {
            self.modal_wait = Some(cx.begin_modal_wait(bound.deadline())?);
            self.modal_wait_epoch = epoch;
            self.modal_wait_bound = bound;
        } else if self.modal_wait_bound != bound {
            if let Some(lease) = &self.modal_wait {
                cx.renew_modal_wait(lease, bound.deadline());
            }
            self.modal_wait_bound = bound;
        }
        Ok(())
    }

    pub(super) fn poll_phase(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let now = cx.active_now().as_millis() as u64;
        if self.phase == Phase::Failed {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        let Some(obs) = observe(cx) else {
            return Poll::Pending;
        };
        let Some(main) = observe_main(cx, self.main_ui) else {
            return Poll::Pending;
        };
        if !self.chat_page_owned && self.owned_chat_page(cx).is_some() {
            self.chat_page_owned = true;
        }
        if let Some(result) = self.poll_surface(cx, &obs, &main, now) {
            return result;
        }
        // The hit window outlives a fight by 300 client cycles and an NPC that only faces the
        // player looks like an attacker; a closed chat counts as combat only with attacker
        // evidence and a hit after the dialogue began. A visible Continue is an active page.
        let signal = super::drive::CombatSignal {
            in_combat: obs.in_combat,
            attacker_evidence: obs.attacker_evidence,
        };
        if self.combat_closed(cx, obs.ready, signal) {
            return Poll::Ready(Err(ActionError::CombatInterrupted));
        }
        self.poll_phase_state(cx, &obs, now)
    }

    fn poll_surface(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
        main: &MainObs<'_>,
        now: u64,
    ) -> Option<Poll<Result<DialogueOutcome, ActionError>>> {
        match self.surface {
            Surface::Main => Some(self.poll_main_surface(cx, obs, main, now)),
            Surface::Chat if main.open() => Some(self.poll_chat_surface(cx, obs, main, now)),
            Surface::Chat => None,
            Surface::Unselected => self.poll_unselected_surface(cx, obs, main, now),
        }
    }

    fn poll_main_surface(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
        main: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if !obs.ready {
            return self.poll_main(cx, main, now);
        }
        // A level-up page can open on chat after our own Main close (Cook's hand-in);
        // once the modal is observed closed, adopt it as a continuation and drain it.
        let own_close = matches!(
            self.phase,
            Phase::WaitMainCloseAck | Phase::WaitMainCloseTick
        );
        if !(own_close && main.root == -1) {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        let phase_before_drive = self.phase;
        let result = self.drive(cx, obs);
        if self.phase != phase_before_drive {
            self.surface = Surface::Chat;
        }
        result
    }

    fn poll_chat_surface(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
        main: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if !obs.ready {
            // A chat-only caller never adopts what the page opened.
            if self.args.options.chat_only {
                return Poll::Ready(Ok(DialogueOutcome::Completed));
            }
            // A selected document continues on Main; once our own accepted advance opened
            // it, the conversation is over and the step's settle judges the modal.
            let document = matches!(main.kind, MainKind::Scroll | MainKind::Book);
            if document || self.chat_advance_request_id.is_some() {
                match self.chat_transition_acknowledgement(cx) {
                    ChatTransitionAck::Accepted if document => {
                        let previous_phase = self.phase;
                        self.phase = Phase::Open;
                        let result = self.poll_main(cx, main, now);
                        if self.phase == Phase::Open && result.is_pending() {
                            self.phase = previous_phase;
                        } else {
                            self.surface = Surface::Main;
                        }
                        return result;
                    }
                    ChatTransitionAck::Accepted => {
                        return Poll::Ready(Ok(DialogueOutcome::Completed));
                    }
                    ChatTransitionAck::Pending if obs.tick < self.content_deadline_tick => {
                        return Poll::Pending;
                    }
                    ChatTransitionAck::Pending | ChatTransitionAck::Failed => {}
                }
            }
        }
        Poll::Ready(Ok(DialogueOutcome::Failed))
    }

    fn poll_unselected_surface(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
        main: &MainObs<'_>,
        now: u64,
    ) -> Option<Poll<Result<DialogueOutcome, ActionError>>> {
        let main_active = main.open();
        if obs.ready && main_active {
            return Some(Poll::Ready(Ok(DialogueOutcome::Failed)));
        }
        if main_active {
            if matches!(&self.args.target, DialogueTarget::Continuation)
                && !self.args.options.chat_only
            {
                self.surface = Surface::Main;
                return Some(self.poll_main(cx, main, now));
            }
            return Some(Poll::Ready(Ok(DialogueOutcome::Failed)));
        }
        if obs.ready {
            self.surface = Surface::Chat;
        }
        None
    }

    fn poll_phase_state(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        match self.phase {
            Phase::Approach | Phase::Plan => self.poll_approach(cx, obs),
            Phase::Open => self.poll_open(cx, obs),
            Phase::WaitContinueAck => self.poll_continue_ack(cx, obs),
            Phase::WaitChoiceAck => self.poll_choice_ack(cx, obs, now),
            Phase::WaitContinueTick | Phase::WaitChoiceTicks => {
                if obs.tick >= self.due_tick {
                    self.drive(cx, obs)
                } else {
                    Poll::Pending
                }
            }
            Phase::WaitGap => self.poll_gap(cx, obs),
            Phase::Drive => self.drive(cx, obs),
            Phase::WaitMainForwardAck
            | Phase::WaitMainForwardTick
            | Phase::WaitMainCloseAck
            | Phase::WaitMainCloseTick
            | Phase::Failed => Poll::Ready(Ok(DialogueOutcome::Failed)),
        }
    }

    fn poll_approach(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let seen = self
            .npc_id()
            .and_then(|id| nearest_talk(cx, id))
            .map(|target| approach_goal(cx, &target, self.args.options.local_approach));
        // An NPC missing from a snapshot during an approach is transient (wandering, scene
        // edge); the route keeps its last seen tile, and a later snapshot reacquires it.
        let goal = match seen {
            Some(goal) => {
                self.last_seen_tile = goal.npc;
                goal
            }
            None => held_goal(cx, self.last_seen_tile),
        };
        let terminal_walk = (self.walk_request_id != 0)
            .then(|| cx.walk_receipt(self.walk_request_id).cloned())
            .flatten()
            .filter(|receipt| {
                !crate::native::WalkRetryState::retryable_receipt(receipt)
                    && receipt.end != crate::native::WalkEnd::Arrived
            });
        if let Some(receipt) = terminal_walk {
            self.cancel_route(cx);
            return Poll::Ready(Err(receipt
                .into_arrival()
                .expect_err("non-arrival walk receipt must return an error")));
        }
        if goal.close {
            self.walk_recovery.reset();
            std::task::ready!(crate::native::defer_budget(self.open(cx)))?;
            self.cancel_route(cx);
            return Poll::Pending;
        }
        self.poll_route(cx, obs.tick, goal)
    }

    fn poll_open(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if obs.ready {
            self.talk_chat_mark = None;
            self.refusal_recovery_active = false;
            return self.drive(cx, obs);
        }
        // NPC content can send a game message before its first chat page; keep waiting
        // unless the engine refuses reach or the host reports a typed approach end.
        let approach_end = self
            .talk_request_id
            .and_then(|id| cx.approach_end(id))
            .map(|receipt| receipt.end);
        if approach_end.is_some()
            || self
                .talk_chat_mark
                .is_some_and(|since| reach::saw_game_message(cx, since, reach::CANT_REACH))
        {
            return self.poll_refusal(cx, approach_end);
        }
        self.poll_open_talk(cx, obs)
    }

    fn poll_open_talk(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        self.observe_talk_arrival(cx, obs.tick);
        self.observe_talk_message(cx, obs.tick);
        let deadline_inclusive = match self.update_talk_open_deadline(cx) {
            // The host still holds the click, so the engine never saw it and the page
            // budget does not run yet.
            TalkDispatch::Queued => return Poll::Pending,
            // A held tick, guardian hold or reset dropped it unsent; send it again.
            TalkDispatch::Unsent => {
                std::task::ready!(crate::native::defer_budget(self.open(cx)))?;
                return Poll::Pending;
            }
            // The host took and did not send it; its receipt is settled, so no later
            // acceptance can follow.
            TalkDispatch::Refused(tick) => {
                return Poll::Ready(Err(self.talk_refused_error(cx, tick)));
            }
            TalkDispatch::Accepted { deadline_inclusive } => deadline_inclusive,
            TalkDispatch::NotRequested => false,
        };
        if obs.tick > self.content_deadline_tick
            || (!deadline_inclusive && obs.tick == self.content_deadline_tick)
        {
            static REASON: std::sync::LazyLock<Arc<str>> =
                std::sync::LazyLock::new(|| Arc::from("expected dialogue did not open"));
            return Poll::Ready(Err(ActionError::Failed(Arc::clone(&REASON))));
        }
        Poll::Pending
    }

    fn poll_refusal(
        &mut self,
        cx: &mut ActionContext<'_>,
        approach_end: Option<crate::native::ApproachEnd>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let refusal = move || match approach_end {
            Some(end) => approach_end_error(end),
            None => dialogue_refusal_error(),
        };
        let Some(npc_id) = self.npc_id() else {
            self.cancel_talk_request(cx);
            return Poll::Ready(Err(refusal()));
        };
        if self.refusal_recovery_active {
            self.cancel_talk_request(cx);
            return Poll::Ready(Err(refusal()));
        }
        let goal = nearest_talk(cx, npc_id)
            .map(|target| approach_goal(cx, &target, self.args.options.local_approach));
        let Some(goal) = goal else {
            self.cancel_talk_request(cx);
            return Poll::Ready(Err(refusal()));
        };
        // The recovery walk gets the same route length as any approach.
        std::task::ready!(crate::native::defer_budget(self.start_route(cx, goal)))?;
        self.cancel_talk_request(cx);
        self.refusal_recovery_active = true;
        self.walk_recovery.reset();
        self.chat_advanced = false;
        self.chat_page_owned = false;
        self.chat_advance_request_id = None;
        Poll::Pending
    }

    fn poll_continue_ack(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        // A Continue is acknowledged by its own accepted receipt on a later tick, or by a
        // changed page; a server-reused chat root makes an identical next page rely on the
        // receipt. A repeat keeps the first press's bound, however many receipts arrive.
        let page_changed =
            self.ack_page
                .acknowledged(obs.modal, obs.r#continue, obs.page_fingerprint());
        if page_changed {
            // The engine resumes the paused script in the ack cycle and writes the next
            // page there; a Continue does not read text, so it is safe to press at once.
            // A closed chat starts the end gap now.
            self.phase = Phase::Drive;
            return self.drive(cx, obs);
        }
        if obs.ready
            && obs.r#continue
            && obs.tick <= self.content_deadline_tick
            && self.continue_receipt_acknowledged(cx)
        {
            return self.press_repeat(cx, obs);
        }
        if obs.tick >= self.content_deadline_tick {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        Poll::Pending
    }

    fn poll_choice_ack(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if self
            .ack_page
            .acknowledged(obs.modal, obs.r#continue, obs.page_fingerprint())
        {
            // Mark the `prefer` entry only when the answer's own receipt was accepted and
            // before `drive` selects the next page.
            self.mark_answer_once(cx);
            // A choice resumes the paused script in the ack cycle. A new chat root or a
            // closed chat means drive now; a same-root text change waits one tick because
            // option rows may still arrive.
            if !obs.ready || obs.modal != self.ack_page.modal {
                self.phase = Phase::Drive;
                return self.drive(cx, obs);
            }
            self.phase = Phase::WaitChoiceTicks;
            self.due_tick = obs.tick.saturating_add(PAGE_SETTLE_TICKS);
            return Poll::Pending;
        }
        if now >= self.deadline_ms {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        Poll::Pending
    }

    fn poll_gap(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if obs.ready {
            return self.drive(cx, obs);
        }
        self.observe_gap(cx, obs);
        self.poll_gap_due(cx, obs)
    }

    fn observe_gap(&mut self, cx: &mut ActionContext<'_>, obs: &ChatObs<'_>) {
        let inventory = inventory_fingerprint(cx);
        let position = cx.snapshot().here().map(|here| here.value);
        let moved = position
            .zip(self.gap_position)
            .is_some_and(|(here, before)| here != before);
        // Scripted `mes` arrives as game chat (`type_ == 0`, no username); a new one
        // re-arms the gap on the same finite budget.
        let chat_mark = reach::last_chat_seq(cx);
        let chat_new = match cx.snapshot().chat_lines(self.gap_chat_mark) {
            Some(lines) => lines
                .value
                .iter()
                .any(|line| line.username.is_none() && line.type_ == 0),
            None => false,
        };
        let evidence_changed = inventory != self.gap_inventory || moved || chat_new;
        if evidence_changed {
            // Process every wake so later changes use the latest
            // baseline, but charge only once per observed tick.
            self.gap_inventory = inventory;
            self.gap_position = position;
            self.gap_chat_mark = chat_mark;
            if self.gap_rearms_left > 0 && self.gap_rearm_tick != Some(tick_stamp(obs.tick)) {
                self.gap_rearms_left -= 1;
                self.gap_rearm_tick = Some(tick_stamp(obs.tick));
                self.due_tick = obs.tick.saturating_add(self.gap_ticks());
            }
        }
    }

    fn poll_gap_due(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if obs.tick < self.due_tick {
            return Poll::Pending;
        }
        let animation_active = cx
            .snapshot()
            .local_player()
            .is_some_and(|player| player.value.player.actor.animation >= 0);
        if animation_active && self.gap_rearms_left > 0 {
            if self.gap_rearm_tick == Some(tick_stamp(obs.tick)) {
                return Poll::Pending;
            }
            // Scripted work can close chat before its final page.
            // Share the evidence-tick limit with changed evidence.
            self.gap_rearms_left -= 1;
            self.gap_rearm_tick = Some(tick_stamp(obs.tick));
            self.due_tick = obs.tick.saturating_add(self.gap_ticks());
            return Poll::Pending;
        }
        Poll::Ready(Ok(DialogueOutcome::Completed))
    }
}
