//! Talk-to dispatch and the open-wait lifecycle.

use super::*;

impl Dialogue {
    pub(super) fn observe_talk_arrival(&mut self, cx: &ActionContext<'_>, tick: u64) {
        if self.talk_arrival_tick.is_some() {
            return;
        }
        let Some(target) = self.npc_id().and_then(|id| nearest_talk(cx, id)) else {
            return;
        };
        if Target::npc(target.npc).operable(cx.snapshot()) {
            self.talk_arrival_tick = Some(tick);
        }
    }

    /// Each server game message after the click proves the handler is still running
    /// pre-dialogue `mes(); p_delay(...)` steps (e.g. `railings.rs2:65-70`) and
    /// re-anchors the first-page wait, bounded by `gap_rearms_left`.
    pub(super) fn observe_talk_message(&mut self, cx: &ActionContext<'_>, tick: u64) {
        let Some(since) = self.talk_chat_mark else {
            return;
        };
        if !reach::saw_game_message(cx, since, "") {
            return;
        }
        self.talk_chat_mark = Some(reach::last_chat_seq(cx));
        if self.talk_message_tick.is_some() {
            if self.gap_rearms_left == 0 {
                return;
            }
            self.gap_rearms_left -= 1;
        }
        self.talk_message_tick = Some(tick);
        if self.talk_request_id.is_none() {
            self.content_deadline_tick = self
                .content_deadline_tick
                .max(tick.saturating_add(DIALOGUE_OPEN_TICKS));
        }
    }

    /// What the host did with the Talk-to, and the first-page deadline once accepted. Before
    /// acceptance the dispatch lifecycle settles the click; after it the deadline counts from the
    /// engine's trigger, which is the click's read cycle or the arrival cycle.
    pub(super) fn update_talk_open_deadline(&mut self, cx: &ActionContext<'_>) -> TalkDispatch {
        let Some(request_id) = self.talk_request_id else {
            return TalkDispatch::NotRequested;
        };
        let receipt = match cx.interaction_dispatch(request_id) {
            InteractionDispatch::Queued => return TalkDispatch::Queued,
            InteractionDispatch::Unsent => return TalkDispatch::Unsent,
            InteractionDispatch::Settled(receipt) if !receipt.accepted => {
                return TalkDispatch::Refused(receipt.evidence.tick);
            }
            InteractionDispatch::Settled(receipt) => receipt,
        };
        let click_tick = receipt.evidence.tick;
        let mut deadline = click_tick.saturating_add(u64::from(self.talk_approach_budget_ticks));
        if let Some(arrival_tick) = self.talk_arrival_tick {
            deadline = click_tick
                .saturating_add(1)
                .max(arrival_tick)
                .saturating_add(DIALOGUE_OPEN_TICKS);
        }
        if let Some(message_tick) = self.talk_message_tick {
            deadline = message_tick.saturating_add(DIALOGUE_OPEN_TICKS);
        }
        let content_deadline = self
            .args
            .options
            .first_page_allowance_ticks
            .map(|ticks| click_tick.saturating_add(u64::from(ticks)));
        let deadline_inclusive = content_deadline.is_some_and(|content| content >= deadline);
        self.content_deadline_tick =
            content_deadline.map_or(deadline, |content| deadline.max(content));
        TalkDispatch::Accepted { deadline_inclusive }
    }

    /// The host refused the Talk-to and no page is open; the error names the request, NPC, refusal
    /// tick and last game message since the click.
    pub(super) fn talk_refused_error(&self, cx: &ActionContext<'_>, tick: u64) -> ActionError {
        let name = match &self.args.target {
            DialogueTarget::Npc { name, .. } => name.as_ref(),
            DialogueTarget::Continuation => "",
        };
        let last = self
            .talk_chat_mark
            .and_then(|since| last_game_message(cx, since))
            .map_or_else(String::new, |text| format!("; last game message: {text}"));
        ActionError::Failed(Arc::from(format!(
            "expected dialogue did not open: {} {name}: the host refused it on observed tick {tick}{last}",
            self.npc_action
        )))
    }

    pub(super) fn open(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        let chat = observe(cx);
        let main = observe_main(cx, self.main_ui);
        let main_open = main.as_ref().is_some_and(MainObs::open);
        if chat.as_ref().is_some_and(|obs| obs.ready) {
            self.attack_baseline = local_attack_marks(cx);
            self.adopt_ready_chat(main_open);
            return Ok(());
        }
        if main_open {
            self.adopt_or_wait_main(cx, main.as_ref());
            return Ok(());
        }
        let Some(talk_approach_budget_ticks) = self.prepare_npc_approach(cx)? else {
            return Ok(());
        };
        let DialogueTarget::Npc { name, .. } = &self.args.target else {
            self.surface = Surface::Unselected;
            self.phase = Phase::Open;
            self.talk_chat_mark = Some(reach::last_chat_seq(cx));
            self.talk_message_tick = None;
            self.content_deadline_tick = cx
                .evidence()
                .tick
                .saturating_add(DIALOGUE_OPEN_TICKS.max(self.gap_ticks()));
            return Ok(());
        };
        let name = name.to_string();
        let talk_baseline = chat.as_ref().map(|obs| {
            PageAcknowledgement::capture(obs.modal, obs.r#continue, obs.page_fingerprint())
        });
        self.start_talk(cx, name, talk_baseline, talk_approach_budget_ticks)
    }

    /// Waits through a tabs-hidden cutscene/travel main modal or adopts/fails on a regular one.
    fn adopt_or_wait_main(&mut self, cx: &ActionContext<'_>, main: Option<&MainObs>) {
        if main.is_some_and(|obs| obs.kind == MainKind::Unsupported)
            && cx.snapshot().inventory().is_none()
            && !matches!(&self.args.target, DialogueTarget::Continuation)
        {
            self.surface = Surface::Unselected;
            self.phase = Phase::Open;
            self.content_deadline_tick =
                cx.evidence().tick.saturating_add(self.gap_ticks().max(16));
            return;
        }
        self.adopt_open_main();
    }

    /// Approaches a visible NPC target if out of range, returning the talk approach budget once
    /// ready to click (or `None` when a route was started).
    fn prepare_npc_approach(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Result<Option<u32>, ActionError> {
        let Some(target) = self.npc_id().and_then(|id| nearest_talk(cx, id)) else {
            return Ok(Some(DIALOGUE_APPROACH_SLACK_TICKS));
        };
        let goal = approach_goal(cx, &target, self.args.options.local_approach);
        if !goal.close {
            self.start_route(cx, goal)?;
            return Ok(None);
        }
        self.npc_index = target.index;
        self.npc_action = Arc::from(target.action);
        Ok(Some(
            goal.route_steps
                .unwrap_or(0)
                .saturating_add(DIALOGUE_APPROACH_SLACK_TICKS),
        ))
    }

    /// Adopts an open chat page that no Talk-to of this dialogue opened.
    fn adopt_ready_chat(&mut self, main_open: bool) {
        if self.npc_id().is_some() {
            self.args.options.strict = true;
        }
        if main_open {
            self.phase = Phase::Failed;
        } else {
            self.surface = Surface::Chat;
            self.phase = Phase::Drive;
        }
    }

    /// Adopts an open main-interface modal: a continuation drives it, any other target fails.
    fn adopt_open_main(&mut self) {
        if matches!(&self.args.target, DialogueTarget::Continuation) {
            self.surface = Surface::Main;
            self.phase = Phase::Drive;
        } else {
            self.phase = Phase::Failed;
        }
    }

    /// Emits the Talk-to for the named NPC and records the wait that follows it.
    fn start_talk(
        &mut self,
        cx: &mut ActionContext<'_>,
        name: String,
        talk_baseline: Option<PageAcknowledgement>,
        talk_approach_budget_ticks: u32,
    ) -> Result<(), ActionError> {
        let talk_request_id = cx.emit(InteractReq::Npc {
            name,
            action: self.npc_action.to_string(),
            index: (self.npc_index >= 0).then_some(self.npc_index),
        })?;
        self.modal_wait = None;
        self.talk_baseline = talk_baseline;
        self.talk_request_id = Some(talk_request_id);
        self.talk_chat_mark = Some(reach::last_chat_seq(cx));
        self.talk_approach_budget_ticks = talk_approach_budget_ticks;
        self.talk_arrival_tick = None;
        self.talk_message_tick = None;
        self.last_send = Some(DialogueSend {
            request_id: talk_request_id,
            evidence: cx.evidence(),
            page: talk_baseline.unwrap_or_default(),
            kind: DialogueSendKind::Talk,
        });
        self.surface = Surface::Chat;
        self.phase = Phase::Open;
        Ok(())
    }

    /// The first page opened by this dialogue's accepted Talk request, borrowed from the current
    /// snapshot.
    pub fn owned_chat_page<'a>(&self, cx: &ActionContext<'a>) -> Option<OwnedChatPage<'a>> {
        if self.chat_advanced || !matches!(&self.args.target, DialogueTarget::Npc { .. }) {
            return None;
        }
        let request_id = self.talk_request_id?;
        let baseline = self.talk_baseline?;
        let receipt = cx.interaction_receipt(request_id)?;
        let evidence = cx.evidence();
        if !receipt.accepted
            || receipt.evidence.run != evidence.run
            || evidence.tick <= receipt.evidence.tick
        {
            return None;
        }
        let obs = observe(cx)?;
        if !obs.open
            || !obs.ready
            || !baseline.acknowledged(obs.modal, obs.r#continue, obs.page_fingerprint())
        {
            return None;
        }
        Some(OwnedChatPage {
            root: obs.modal,
            continue_component_id: obs.continue_component_id,
            texts: obs.texts,
            options: obs.options,
            fingerprint: obs.page_fingerprint(),
            tick: obs.tick,
        })
    }

    pub(super) fn poll_main(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let signal = super::drive::CombatSignal {
            in_combat: obs.in_combat,
            attacker_evidence: obs.attacker_evidence,
        };
        if self.combat_closed(cx, obs.open(), signal) {
            return Poll::Ready(Err(ActionError::CombatInterrupted));
        }
        match self.phase {
            Phase::Open => self.poll_open_main(cx, obs, now),
            Phase::Drive => self.drive_main(cx, obs, now),
            Phase::WaitMainForwardAck => self.poll_main_forward_ack(obs, now),
            Phase::WaitMainForwardTick => self.poll_main_forward_tick(cx, obs, now),
            Phase::WaitMainCloseAck => self.poll_main_close_ack(obs, now),
            Phase::WaitMainCloseTick => self.poll_main_close_tick(obs),
            Phase::Approach
            | Phase::Plan
            | Phase::WaitContinueAck
            | Phase::WaitContinueTick
            | Phase::WaitChoiceAck
            | Phase::WaitChoiceTicks
            | Phase::WaitGap
            | Phase::WaitCutscene
            | Phase::Failed => Poll::Ready(Ok(DialogueOutcome::Failed)),
        }
    }

    fn poll_open_main(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if obs.open() {
            self.drive_main(cx, obs, now)
        } else if now >= self.deadline_ms {
            Poll::Ready(Ok(DialogueOutcome::Failed))
        } else {
            Poll::Pending
        }
    }

    fn poll_main_forward_ack(
        &mut self,
        obs: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if obs.root != self.ack_page.modal || obs.kind != MainKind::Book {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        let Some(forward_visible) = obs.book_forward_visible() else {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        };
        if self
            .ack_page
            .acknowledged(obs.root, forward_visible, obs.page_fingerprint())
        {
            self.phase = Phase::WaitMainForwardTick;
            self.due_tick = obs.tick.saturating_add(PAGE_SETTLE_TICKS);
            Poll::Pending
        } else if now >= self.deadline_ms {
            Poll::Ready(Ok(DialogueOutcome::Failed))
        } else {
            Poll::Pending
        }
    }

    fn poll_main_forward_tick(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if obs.root != self.ack_page.modal || obs.kind != MainKind::Book {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        if obs.tick >= self.due_tick {
            self.drive_main(cx, obs, now)
        } else {
            Poll::Pending
        }
    }

    fn poll_main_close_ack(
        &mut self,
        obs: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if obs.root == -1
            && self
                .ack_page
                .acknowledged(obs.root, false, obs.page_fingerprint())
        {
            self.phase = Phase::WaitMainCloseTick;
            self.due_tick = obs.tick.saturating_add(PAGE_SETTLE_TICKS);
            Poll::Pending
        } else if obs.root != self.ack_page.modal || now >= self.deadline_ms {
            Poll::Ready(Ok(DialogueOutcome::Failed))
        } else {
            Poll::Pending
        }
    }

    fn poll_main_close_tick(
        &mut self,
        obs: &MainObs<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if obs.root != -1 {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        if obs.tick >= self.due_tick {
            Poll::Ready(Ok(DialogueOutcome::Completed))
        } else {
            Poll::Pending
        }
    }

    pub(super) fn drive_main(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if !obs.open() || self.steps >= DRIVE_STEPS {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        match obs.kind {
            MainKind::Scroll => {
                let ack_page =
                    PageAcknowledgement::capture(obs.root, false, obs.page_fingerprint());
                std::task::ready!(crate::native::defer_budget(
                    cx.emit(InteractReq::CloseModal)
                ))?;
                self.steps += 1;
                self.ack_page = ack_page;
                self.phase = Phase::WaitMainCloseAck;
                self.deadline_ms = now.saturating_add(PAGE_ACK_MS);
                Poll::Pending
            }
            MainKind::Book => {
                let Some(forward_visible) = obs.book_forward_visible() else {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                };
                let Some(ids) = obs.ids else {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                };
                let (component_id, phase) = if forward_visible {
                    let Some(widget) = obs.server_button(ids.book_forward) else {
                        return Poll::Ready(Ok(DialogueOutcome::Failed));
                    };
                    (widget.component_id, Phase::WaitMainForwardAck)
                } else {
                    let Some(widget) = obs.server_button(ids.book_close) else {
                        return Poll::Ready(Ok(DialogueOutcome::Failed));
                    };
                    (widget.component_id, Phase::WaitMainCloseAck)
                };
                let ack_page =
                    PageAcknowledgement::capture(obs.root, forward_visible, obs.page_fingerprint());
                std::task::ready!(crate::native::defer_budget(
                    cx.emit(InteractReq::IfButton { component_id })
                ))?;
                self.steps += 1;
                self.ack_page = ack_page;
                self.phase = phase;
                self.deadline_ms = now.saturating_add(PAGE_ACK_MS);
                Poll::Pending
            }
            MainKind::Closed | MainKind::Unsupported => Poll::Ready(Ok(DialogueOutcome::Failed)),
        }
    }

    pub(super) fn drive(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if self.steps >= DRIVE_STEPS {
            return Poll::Ready(Ok(if obs.open {
                DialogueOutcome::Failed
            } else {
                DialogueOutcome::Completed
            }));
        }
        if !obs.ready {
            self.wait_for_gap(cx, obs);
            return Poll::Pending;
        }
        if obs.r#continue {
            return self.advance_continue(cx, obs);
        }
        if !obs.options.is_empty() {
            return self.answer_options(cx, obs);
        }
        self.steps += 1;
        self.phase = Phase::WaitContinueTick;
        self.due_tick = obs.tick.saturating_add(PAGE_SETTLE_TICKS);
        Poll::Pending
    }

    /// Records the observed gap that follows a page which is not ready.
    fn wait_for_gap(&mut self, cx: &mut ActionContext<'_>, obs: &ChatObs<'_>) {
        self.phase = Phase::WaitGap;
        self.gap_inventory = inventory_fingerprint(cx);
        self.gap_position = cx.snapshot().here().map(|here| here.value);
        self.gap_chat_mark = reach::last_chat_seq(cx);
        self.due_tick = obs.tick.saturating_add(self.gap_ticks());
    }

    /// Presses Continue on a chat page and awaits the acknowledgement of that press.
    fn advance_continue(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let ack_page =
            PageAcknowledgement::capture(obs.modal, obs.r#continue, obs.page_fingerprint());
        let request_id = std::task::ready!(crate::native::defer_budget(
            cx.emit(InteractReq::ContinueDialog { component_id: None })
        ))?;
        self.steps += 1;
        self.content_deadline_tick = obs.tick.saturating_add(PAGE_ACK_TICKS);
        self.ack_page = ack_page;
        self.phase = Phase::WaitContinueAck;
        self.chat_advanced = true;
        self.chat_advance_request_id = Some(request_id);
        self.last_send = Some(DialogueSend {
            request_id,
            evidence: cx.evidence(),
            page: ack_page,
            kind: DialogueSendKind::Advance,
        });
        Poll::Pending
    }

    /// Answers a menu page with the option the answer rules select.
    fn answer_options(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let Some(selection) = self.args.options.select(obs, self.answers_used) else {
            return Poll::Ready(self.unanswered_menu());
        };
        let ack_page =
            PageAcknowledgement::capture(obs.modal, obs.r#continue, obs.page_fingerprint());
        let request_id =
            std::task::ready!(crate::native::defer_budget(cx.emit(InteractReq::Answer {
                option: selection.option
            })))?;
        self.pending_prefer = selection.prefer.map(|index| (index, request_id));
        self.steps += 1;
        self.ack_page = ack_page;
        self.phase = Phase::WaitChoiceAck;
        self.deadline_ms = cx.active_now().as_millis() as u64 + PAGE_ACK_MS;
        self.content_deadline_tick = obs.tick.saturating_add(PAGE_ACK_TICKS);
        self.chat_advanced = true;
        self.chat_advance_request_id = Some(request_id);
        self.last_send = Some(DialogueSend {
            request_id,
            evidence: cx.evidence(),
            page: ack_page,
            kind: DialogueSendKind::Advance,
        });
        Poll::Pending
    }

    /// The outcome of a menu that no answer rule selects: a strict dialogue with no rule at all
    /// is a setup error, and any other menu fails the dialogue.
    fn unanswered_menu(&self) -> Result<DialogueOutcome, ActionError> {
        if self.args.options.strict
            && self.args.options.prefer.is_empty()
            && self.args.options.choose.is_none()
            && self.args.options.line_rules.is_empty()
        {
            static REASON: std::sync::LazyLock<Arc<str>> = std::sync::LazyLock::new(|| {
                Arc::from("dialogue menu requires an explicit answer rule")
            });
            return Err(ActionError::Failed(Arc::clone(&REASON)));
        }
        Ok(DialogueOutcome::Failed)
    }

    /// Press the same page again because the previous press's receipt matured while the page did
    /// not change. The repeat keeps the first press's bound and is not another `DRIVE_STEPS` page;
    /// nothing changes until the host admits it.
    pub(super) fn press_repeat(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let ack_page =
            PageAcknowledgement::capture(obs.modal, obs.r#continue, obs.page_fingerprint());
        let request_id = std::task::ready!(crate::native::defer_budget(
            cx.emit(InteractReq::ContinueDialog { component_id: None })
        ))?;
        self.ack_page = ack_page;
        self.chat_advanced = true;
        self.chat_advance_request_id = Some(request_id);
        Poll::Pending
    }
}

/// What the host's dispatch lifecycle did with the open wait's Talk-to
/// ([`InteractionDispatch`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::families) enum TalkDispatch {
    /// This dialogue sent no Talk-to (a continuation).
    NotRequested,
    /// The host still holds the click for a pass that may dispatch it.
    Queued,
    /// The host dropped the click without sending it.
    Unsent,
    /// The host took the click and refused it, on this observed tick.
    Refused(u64),
    /// The row allowance permits its last tick; the generic deadline keeps
    /// its existing expiry boundary when no row extends it.
    Accepted { deadline_inclusive: bool },
}

/// The text of the newest server game message newer than chat `since`.
pub(in crate::quester::families) fn last_game_message(
    cx: &ActionContext<'_>,
    since: i32,
) -> Option<String> {
    let snapshot = cx.snapshot();
    let lines = snapshot.chat_lines(since)?;
    lines
        .value
        .iter()
        .filter(|line| line.username.is_none() && line.type_ == 0)
        .max_by_key(|line| line.sequence)
        .map(|line| line.text.to_string())
}

pub(in crate::quester::families) fn inventory_fingerprint(cx: &ActionContext<'_>) -> Option<u64> {
    cx.snapshot().inventory().map(|inventory| {
        let mut hash = DefaultHasher::new();
        for item in inventory.value {
            item.def.id.hash(&mut hash);
            item.slot.hash(&mut hash);
            item.count.hash(&mut hash);
        }
        hash.finish()
    })
}
