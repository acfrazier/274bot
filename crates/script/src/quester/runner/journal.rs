//! Journal reads, progress adoption and unowned-continue draining.

use super::*;

impl Quester {
    fn wait_for_read(&mut self, tick: &NativeTick<'_>, reason: &'static str) -> bool {
        let since = self.unreadable_since.get_or_insert(tick.cx.active_now());
        if tick.cx.active_now().saturating_sub(*since) >= Duration::from_secs(8) {
            self.unreadable_reads += 1;
            *since = tick.cx.active_now();
            if self.unreadable_reads >= 2 {
                self.parked = true;
                self.park_reason = reason;
                self.clear_last_error();
                self.dirty = true;
            }
        }
        false
    }

    fn wait_for_journal_read(&mut self, tick: &NativeTick<'_>, reason: &'static str) -> bool {
        let waiting = self.wait_for_read(tick, reason);
        if self.parked {
            if let Some(modal) = tick.cx.snapshot().main_modal().filter(|modal| {
                modal.value.root != ROOT_289
                    && (modal.value.root != -1 || !modal.value.texts.is_empty())
            }) {
                self.set_last_error(
                    QuesterFailureKind::Other,
                    Arc::from(format!(
                        "journal blocked by modal root {}{}",
                        modal.value.root,
                        modal
                            .value
                            .texts
                            .iter()
                            .find(|text| !text.is_empty())
                            .map(|text| format!(" ({text})"))
                            .unwrap_or_default()
                    )),
                );
            } else if let Some(chat) = tick.cx.snapshot().chat_modal() {
                if chat.value.root != -1 || !chat.value.texts.is_empty() {
                    self.set_last_error(
                        QuesterFailureKind::Other,
                        Arc::from(format!(
                            "journal blocked by modal root {}{}",
                            chat.value.root,
                            chat.value
                                .texts
                                .iter()
                                .find(|text| !text.is_empty())
                                .map(|text| format!(" ({text})"))
                                .unwrap_or_default()
                        )),
                    );
                }
            }
        }
        waiting
    }

    /// `limit` is the Blocked message once the per-read cap is spent; it names
    /// the cap and the same transient cause as `reason`.
    fn retry_journal_read(
        &mut self,
        tick: &NativeTick<'_>,
        reason: &'static str,
        limit: &'static str,
    ) -> bool {
        self.journal_retry_pending = true;
        self.journal_quiet_since = None;
        if self.journal_attempts >= JOURNAL_READ_ATTEMPTS {
            self.parked = true;
            self.park_reason = "journal read retry limit reached";
            self.set_last_error(QuesterFailureKind::Other, Arc::from(limit));
            return false;
        }
        self.wait_for_read(tick, reason)
    }

    /// Journal `begin` is Busy on a chat continue page. With a live step or
    /// provisioning run the owner advances it; otherwise drain it with the
    /// shared continuation driver, bounded by `JOURNAL_CONTINUE_DRAINS` per
    /// `JOURNAL_DRAIN_WINDOW`, and retry. `None`: not drainable.
    pub(super) fn drain_unowned_continue(&mut self, tick: &mut NativeTick<'_>) -> Option<bool> {
        if self.step.is_some() || self.provisioner.run_live() {
            return None;
        }
        let main_closed = tick
            .cx
            .snapshot()
            .main_modal()
            .is_some_and(|modal| modal.value.root == -1 && modal.value.texts.is_empty());
        let continue_open = tick
            .cx
            .snapshot()
            .chat_modal()
            .is_some_and(|chat| chat.value.continue_component_id >= 0);
        if !main_closed || !continue_open {
            return None;
        }
        if self.journal_drains >= JOURNAL_CONTINUE_DRAINS {
            self.park_on_reopening_continue(
                tick,
                format_args!("the chat continue reopened after {JOURNAL_CONTINUE_DRAINS} drains"),
            );
            return Some(false);
        }
        let args = DialogueArgs {
            target: DialogueTarget::Continuation,
            options: DialogueOptions::chat_continue_only(),
        };
        match tick.actions.begin::<Dialogue>(args, &mut tick.cx) {
            Ok(handle) => {
                let page = chat_page_label(tick);
                self.trace.record(
                    tick.output,
                    api::hostlog::Level::Info,
                    format_args!(
                        "quester {}: journal read drains an unowned chat continue ({page})",
                        self.path.id.0
                    ),
                );
                self.journal_drain = Some(Box::new(handle));
                self.journal_drains += 1;
                self.journal_drain_since.get_or_insert(tick.cx.active_now());
                self.journal_quiet_since = None;
                self.dirty = true;
                // Never a completed read: the read retries once the page is gone.
                self.poll_journal_drain(tick);
                Some(false)
            }
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => None,
            Err(error) => {
                self.record_failure(error);
                self.parked = true;
                Some(false)
            }
        }
    }

    /// Polls the continue drain. `true` while it runs or after it parked the
    /// read; `false` once it is gone, so the read retries on this tick.
    fn poll_journal_drain(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let Some(handle) = self.journal_drain.as_deref() else {
            return false;
        };
        if self
            .journal_drain_since
            .is_some_and(|since| tick.cx.active_now().saturating_sub(since) >= JOURNAL_DRAIN_WINDOW)
        {
            // Dropping the handle revokes the driver before it clicks again.
            self.journal_drain = None;
            self.park_on_reopening_continue(
                tick,
                format_args!(
                    "the chat continue kept reopening for {} s",
                    JOURNAL_DRAIN_WINDOW.as_secs()
                ),
            );
            return true;
        }
        let result = match tick.actions.poll(handle, &mut tick.cx) {
            Poll::Pending => return true,
            Poll::Ready(result) => result,
        };
        self.journal_drain = None;
        self.dirty = true;
        match result {
            // A failed or interrupted drain spent its budget; the retried
            // read drains again or parks on the cap.
            Ok(_)
            | Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::BudgetExhausted
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::CombatInterrupted,
            ) => false,
            Err(error) => {
                self.parked = true;
                self.park_reason = "journal blocked by an unowned chat page";
                let page = chat_page_label(tick);
                self.set_last_error(
                    QuesterFailureKind::Other,
                    Arc::from(format!(
                        "journal blocked by {page}: {}",
                        trace_error_reason(&error)
                    )),
                );
                true
            }
        }
    }

    fn park_on_reopening_continue(&mut self, tick: &NativeTick<'_>, cause: fmt::Arguments<'_>) {
        self.parked = true;
        self.park_reason = "journal blocked by a reopening chat continue";
        let page = chat_page_label(tick);
        self.set_last_error(
            QuesterFailureKind::Other,
            Arc::from(format!("journal blocked by {page}: {cause}")),
        );
    }

    pub(super) fn read_stage(&mut self, tick: &mut NativeTick<'_>, retarget: bool) -> bool {
        if self.path.progress_reader.is_some() {
            return self.read_custom_stage(tick, retarget);
        }
        if self.journal.is_some()
            && tick.cx.revision() == api::selected::ClientRevision::R377
            && self.selected.revision() == 377
            && quest_colour(&self.path, &self.quests, tick.cx.snapshot())
                == Some(QuestListStatus::Complete)
        {
            // Queued 377 completion can overtake a stage-journal click.
            // Drop revokes that obsolete read and its quiet lease without
            // closing the scroll; the normal colour resolver owns completion.
            self.journal = None;
        }
        if self.poll_journal_drain(tick) {
            return false;
        }
        let progress = if let Some(handle) = self.journal.as_ref() {
            match tick.actions.poll(handle, &mut tick.cx) {
                Poll::Pending => return false,
                Poll::Ready(Err(error)) => {
                    self.journal = None;
                    match error {
                        ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted => {
                            return self.retry_journal_read(
                                tick,
                                "journal remained busy during read",
                                JOURNAL_RETRY_LIMIT_BUSY,
                            );
                        }
                        ActionError::Failed(reason)
                            if reason.as_ref() == "journal ownership lost before close"
                                || reason.as_ref() == "journal ownership lost while closing" =>
                        {
                            return self.retry_journal_read(
                                tick,
                                "journal ownership repeatedly lost",
                                JOURNAL_RETRY_LIMIT_OWNERSHIP_LOST,
                            );
                        }
                        ActionError::Failed(reason)
                            if reason.as_ref() == "journal modal timeout" =>
                        {
                            return self.retry_journal_read(
                                tick,
                                "journal modal repeatedly timed out",
                                JOURNAL_RETRY_LIMIT_MODAL_TIMEOUT,
                            );
                        }
                        error => {
                            self.record_failure(error);
                            self.parked = true;
                        }
                    }
                    return false;
                }
                Poll::Ready(Ok(read)) => {
                    self.journal = None;
                    if super::super::pair::PairQuest::from_path(self.path.id.0.as_ref())
                        == Some(super::super::pair::PairQuest::Arrav)
                    {
                        if let Some(port) = tick.pairs {
                            if let Err(error) = port.observe_gang(&read) {
                                self.record_failure(error.action());
                                self.parked = true;
                                return false;
                            }
                        }
                    }
                    let mut progress = resolve_journal(&self.path, &read, self.progress.as_deref());
                    super::super::progress::record_stage_bound(
                        &self.path,
                        &self.quests,
                        &mut progress,
                    );
                    self.journal_text = Some(Arc::from(
                        read.lines
                            .iter()
                            .map(AsRef::as_ref)
                            .collect::<Vec<&str>>()
                            .join("\n"),
                    ));
                    self.last_read = Some(Arc::new(read));
                    progress
                }
            }
        } else {
            let Some(colour) = quest_colour(&self.path, &self.quests, tick.cx.snapshot()) else {
                return self.wait_for_read(tick, "quest colour unavailable or unknown stage");
            };
            if colour == QuestListStatus::Unknown {
                return self.wait_for_read(tick, "quest colour unavailable or unknown stage");
            }
            if colour == QuestListStatus::InProgress && !self.path.progress.rules.is_empty() {
                // Only roots declared by this compiled Path may be closed before its journal read.
                let modal_close = &self.path.modal_close;
                if tick.cx.snapshot().main_modal().is_some_and(|modal| {
                    let foreign = modal.value.root != ROOT_289
                        && (modal.value.root != -1 || !modal.value.texts.is_empty());
                    foreign && !modal_close.allows(modal.value.root)
                }) {
                    return self
                        .wait_for_journal_read(tick, "journal blocked by an occupied modal");
                }
                if self.journal_retry_pending {
                    let closed = tick.cx.snapshot().main_modal().is_some_and(|modal| {
                        modal.value.root == -1 && modal.value.texts.is_empty()
                    }) && tick.cx.snapshot().chat_modal().is_some_and(|modal| {
                        modal.value.root == -1 && modal.value.texts.is_empty()
                    });
                    if !closed {
                        self.journal_quiet_since = None;
                        if let Some(read) = self.drain_unowned_continue(tick) {
                            return read;
                        }
                        return self
                            .wait_for_journal_read(tick, "journal retry quiet period unavailable");
                    }
                    let current_tick = tick.cx.evidence().tick;
                    // The +1 encoding reserves zero for "not started"; 32-bit
                    // game ticks cover about 81 years at the engine's tick rate,
                    // and a saturated stamp only shortens that quiet wait.
                    let since = self.journal_quiet_since.get_or_insert_with(|| {
                        let stamp =
                            u32::try_from(current_tick.saturating_add(1)).unwrap_or(u32::MAX);
                        NonZeroU32::new(stamp).unwrap_or(NonZeroU32::MIN)
                    });
                    if current_tick.saturating_sub(u64::from(since.get().saturating_sub(1)))
                        < JOURNAL_RETRY_QUIET_TICKS
                    {
                        return self
                            .wait_for_journal_read(tick, "journal retry quiet period unavailable");
                    }
                }
                let args = JournalRequest {
                    quest: self.path.id.clone(),
                    facts: Arc::clone(&self.quests),
                    modal_close: self.path.modal_close.clone(),
                };
                match tick.actions.begin::<JournalMachine>(args, &mut tick.cx) {
                    Ok(handle) => {
                        self.journal = Some(handle);
                        self.journal_attempts += 1;
                        self.journal_retry_pending = false;
                        self.journal_quiet_since = None;
                        self.journal_opened = true;
                        self.dirty = true;
                        // The quest-row click goes out on the begin tick; the
                        // reentry polls the handle.
                        if tick.cx.may_continue_this_tick() {
                            return self.read_stage(tick, retarget);
                        }
                    }
                    Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                        if let Some(read) = self.drain_unowned_continue(tick) {
                            return read;
                        }
                        return self
                            .wait_for_journal_read(tick, "journal blocked by an occupied modal");
                    }
                    Err(error) => {
                        self.record_failure(error);
                        self.parked = true;
                    }
                }
                return false;
            }
            resolve_colour(&self.path, colour, tick.cx.evidence())
        };
        self.adopt_progress(tick, Arc::new(progress), retarget)
    }

    pub(super) fn adopt_progress(
        &mut self,
        tick: &mut NativeTick<'_>,
        progress: Arc<QuestProgress>,
        retarget: bool,
    ) -> bool {
        let stage = match &progress.stage {
            Knowledge::Known(stage) => Some(stage.clone()),
            Knowledge::Unknown(_) | Knowledge::Partial { .. } => None,
        };
        self.journal_attempts = 0;
        self.journal_drains = 0;
        self.journal_drain_since = None;
        self.journal_retry_pending = false;
        self.journal_quiet_since = None;
        let mut resume_interrupted = false;
        if self.progress.is_none() {
            // Progress drops on every restart (Start, Resume, session or run-key
            // change, death), never on a random event, so the first adoption
            // replays an ordered sequence from its first step. A survival
            // interruption is not a restart: the cancelled step resumes.
            resume_interrupted = std::mem::take(&mut self.survival_resume);
            if !resume_interrupted {
                self.cursor = 0;
            }
        }
        self.progress = Some(progress);
        self.dirty = true;
        let sequence = stage
            .as_ref()
            .and_then(|stage| sequence_for_stage(&self.path, &stage.0));
        let Some((stage, sequence)) = stage.zip(sequence) else {
            self.stage = None;
            if self.last_read.is_some() {
                self.parked = true;
                self.park_reason = "no journal rule matched or stage has no sequence";
                self.clear_last_error();
                return false;
            }
            return self.wait_for_read(tick, "quest colour unavailable or unknown stage");
        };
        self.unreadable_since = None;
        self.unreadable_reads = 0;
        self.selection_since = None;
        if self.stage.as_ref() != Some(&stage) {
            // A survival interruption resumes the step only while the stage
            // is the one it interrupted; a changed stage selects from
            // progress, as a restart does.
            if resume_interrupted {
                self.cursor = 0;
            }
            let previous = self
                .stage
                .as_ref()
                .map_or("unknown", |previous| previous.0.as_ref());
            // Each stage keeps its own trace budget, sized from its compiled
            // steps and the recipe steps its acquire steps run, so a long
            // quest logs every later step line too.
            self.trace
                .begin_stage(tick.output, self.path.sequences[sequence].trace_units);
            self.trace.record(
                tick.output,
                api::hostlog::Level::Info,
                format_args!("quester {}: stage {previous} → {}", self.path.id.0, stage.0),
            );
            self.stage = Some(stage);
            self.empty_reads = 0;
        }
        if retarget {
            // A same-stage re-read keeps the cursor; another sequence starts
            // at its top.
            if self.seq_index != sequence {
                self.cursor = 0;
            }
            self.move_scope(tick, sequence, false);
            self.step_index = 0;
        } else {
            // Journal latency does not spend the family's post-read settle
            // window; its stage predicate only sees the newly acquired proof.
            self.settle_deadline = tick.cx.active_now()
                + self
                    .current_step()
                    .map(|step| step.plan.settle_timeout())
                    .unwrap_or_default();
        }
        self.needs_read = false;
        self.read_requested = false;
        true
    }

    pub(super) fn valid_progress(
        &self,
        tick: &NativeTick<'_>,
        progress: &QuestProgress,
        after: api::quest_progress::EvidenceStamp,
    ) -> bool {
        progress.quest == self.path.id
            && progress.binding == self.path.progress.binding
            && progress.role == self.path.role
            && progress.evidence.meets(after)
            && progress.evidence != after
            && tick.cx.evidence().meets(progress.evidence)
            && match &progress.stage {
                Knowledge::Known(stage) => {
                    self.path.progress.stage_keys.contains(stage)
                        && (progress.complete != Truth::True
                            || stage == &self.path.progress.colour_complete)
                }
                Knowledge::Unknown(_) | Knowledge::Partial { .. } => {
                    progress.complete != Truth::True
                }
            }
            && progress.flags.iter().all(|flag| {
                self.path
                    .progress
                    .flags
                    .iter()
                    .any(|rule| rule.flag == flag.flag)
            })
    }

    fn read_custom_stage(&mut self, tick: &mut NativeTick<'_>, retarget: bool) -> bool {
        if self.custom_reader.is_none() {
            let result = {
                let after = tick.cx.evidence();
                let mut cx = StepContext {
                    tick,
                    quests: &self.quests,
                    progress: self.progress_slice(),
                    required_after: after,
                    banks: &self.banks,
                    choices: &self.choices,
                };
                self.path
                    .progress_reader
                    .as_ref()
                    .expect("custom stage dispatch requires a progress reader")
                    .plan
                    .begin(&mut cx)
            };
            match result {
                Ok(reader) => {
                    self.custom_reader = Some(reader);
                    self.custom_read_after = Some(tick.cx.evidence());
                }
                Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                    return false
                }
                Err(error) => {
                    self.record_failure(error);
                    self.parked = true;
                    return false;
                }
            }
        }
        let mut reader = self
            .custom_reader
            .take()
            .expect("custom reader begins before polling");
        let result = {
            let after = self
                .custom_read_after
                .expect("custom reader has a captured evidence watermark");
            let mut cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self.progress_slice(),
                required_after: after,
                banks: &self.banks,
                choices: &self.choices,
            };
            reader.poll(&mut cx)
        };
        match result {
            Poll::Pending => {
                self.custom_reader = Some(reader);
                false
            }
            Poll::Ready(Err(error)) => {
                self.record_failure(error);
                self.parked = true;
                false
            }
            Poll::Ready(Ok(outcome)) => {
                let after = self
                    .custom_read_after
                    .take()
                    .expect("completed custom reader has a captured evidence watermark");
                let Some(progress) = outcome.progress else {
                    self.record_failure(ActionError::Blocked(Arc::from(
                        "progress reader returned no owned progress",
                    )));
                    self.parked = true;
                    return false;
                };
                if outcome.evidence != progress.evidence
                    || !self.valid_progress(tick, &progress, after)
                {
                    self.record_failure(ActionError::Stale);
                    self.parked = true;
                    return false;
                }
                self.adopt_progress(tick, progress, retarget)
            }
        }
    }
}
