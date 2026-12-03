//! `QueuedQuester`: queue-owning wrapper that activates one compiled path at a time.

use super::*;

/// Queue ownership stays outside the active executor: folder snapshots share
/// validated bytes, and only the active compiled Path is retained per run.
pub struct QueuedQuester {
    run: RunKey,
    selected: Arc<SelectedGameData>,
    quests: Arc<QuestCatalog>,
    banks: Arc<api::named_banks::NamedBankFacts>,
    choices: super::super::choices::QuestChoices,
    queue: super::super::queue::Queue,
    active: Option<Box<Quester>>,
    active_index: Option<usize>,
    preparing: Option<PreparedTask<Result<Arc<CompiledPath>, Arc<str>>>>,
    gang_reader: super::super::gang::GangRead,
    pair_selection: Option<(usize, super::super::pair::Gang)>,
    completed: u16,
    deaths: u16,
    max_deaths: u8,
    anchor: Option<api::WorldTile>,
    fields: Arc<[StatusField]>,
    gate_fields: Arc<[StatusField]>,
    quest_status_since: Option<Duration>,
    /// An open bank that this run's provisioning left, owed a close before
    /// anything else acts. Ended sessions hand their lease here.
    owed_bank: Option<BankLease>,
    owed_closer: BankCloser,
    dirty: bool,
}

impl QueuedQuester {
    pub fn new(
        run: RunKey,
        selected: Arc<SelectedGameData>,
        quests: Arc<QuestCatalog>,
        banks: Arc<api::named_banks::NamedBankFacts>,
        queue: super::super::queue::Queue,
    ) -> Self {
        Self::new_with_max_deaths(run, selected, quests, banks, queue, default_max_deaths())
    }

    pub(in crate::quester) fn new_with_max_deaths(
        run: RunKey,
        selected: Arc<SelectedGameData>,
        quests: Arc<QuestCatalog>,
        banks: Arc<api::named_banks::NamedBankFacts>,
        queue: super::super::queue::Queue,
        max_deaths: u8,
    ) -> Self {
        let mut this = Self {
            run,
            selected,
            quests,
            banks,
            choices: super::super::choices::QuestChoices::default(),
            queue,
            active: None,
            active_index: None,
            preparing: None,
            gang_reader: super::super::gang::GangRead::default(),
            pair_selection: None,
            completed: 0,
            deaths: 0,
            max_deaths,
            anchor: None,
            fields: Arc::from([]),
            gate_fields: Arc::from([]),
            quest_status_since: None,
            owed_bank: None,
            owed_closer: BankCloser::default(),
            dirty: true,
        };
        this.refresh_fields();
        this
    }
    /// Apply account input before activation. Cached Paths remain shared.
    pub fn set_choices(&mut self, choices: super::super::choices::QuestChoices) {
        self.choices = choices;
        if let Some(active) = &mut self.active {
            active.choices = choices;
        }
    }

    pub(in crate::quester) fn restore(&mut self, retained: &super::super::QuesterRetained) {
        self.anchor = retained.anchor;
        self.deaths = retained.deaths;
        self.completed = retained.completed;
        self.owed_bank = retained.bank_lease;
        self.refresh_fields();
    }

    fn sync_retained(&self, tick: &mut NativeTick<'_>) {
        let retained = tick.cx.retained().quester();
        retained.anchor = self.anchor;
        retained.deaths = self.deaths;
        retained.completed = self.completed;
    }

    /// Takes the lease of an ended provisioning session from the active
    /// Quester. It then owes the close. Called after anything that can end a
    /// session without a close: an error, a cancel, a resume, a random event.
    /// Never called on Stop: a Stop sends no close.
    fn reclaim_bank(&mut self) {
        if let Some(lease) = self
            .active
            .as_mut()
            .and_then(|active| active.take_unowned_bank_lease())
        {
            self.owed_bank = Some(lease);
        }
    }

    /// Close the bank provisioning left open, after the held-tick check and
    /// before any journal read, Path compile or step. Sends nothing at zero
    /// hitpoints or when the leased bank is no longer open; a close the kernel
    /// gives up on is logged and dropped.
    fn settle_owed_bank(&mut self, tick: &mut NativeTick<'_>) -> bool {
        self.reclaim_bank();
        if self.owed_bank.is_none() && !self.owed_closer.active() {
            return false;
        }
        if crate::native::death::hitpoints_zero(tick.cx.snapshot().stats().map(|stats| stats.value))
        {
            return false;
        }
        match self.owed_closer.drive(tick, &mut self.owed_bank) {
            Closed::Done => false,
            Closed::Pending => true,
            Closed::Failed(error) => {
                tick.output.log(
                    api::hostlog::Level::Warn,
                    &format!("quester queue: the open bank was not closed: {error}"),
                );
                false
            }
        }
    }

    /// Keeps the lease in the slot's retained cell, so an automatic restart
    /// can close the bank. Operator Stop discards that cell.
    fn sync_bank_lease(&self, tick: &mut NativeTick<'_>) {
        tick.cx.retained().quester().bank_lease = self
            .owed_bank
            .or_else(|| self.active.as_ref().and_then(|active| active.bank_lease()));
    }

    fn refresh_fields(&mut self) {
        let mut fields = vec![
            StatusField {
                key: "queue",
                label: "Queue",
                value: StatusValue::Text(self.queue.status_text().into()),
            },
            StatusField {
                key: "completed",
                label: "Completed this session",
                value: StatusValue::Integer(i64::from(self.completed)),
            },
            StatusField {
                key: "session_deaths",
                label: "Session deaths",
                value: StatusValue::Integer(i64::from(self.deaths)),
            },
        ];
        if let Some(report) = self.queue.path_report() {
            fields.push(StatusField {
                key: "path_validation",
                label: "Path validation",
                value: StatusValue::Text(Arc::clone(report)),
            });
            if let Some(index) = self.active_index {
                static SOURCES: std::sync::LazyLock<[Arc<str>; 3]> =
                    std::sync::LazyLock::new(|| {
                        [
                            Arc::from(PathSource::Bundled.label()),
                            Arc::from(PathSource::Folder.label()),
                            Arc::from(PathSource::Draft.label()),
                        ]
                    });
                let source = self.queue.path_source(index);
                fields.push(StatusField {
                    key: "path_source",
                    label: "Path source",
                    value: StatusValue::Text(Arc::clone(&SOURCES[source as usize])),
                });
            }
        }
        if self.active.is_some()
            && self
                .active_index
                .is_some_and(|index| self.queue.path_is_draft(index))
        {
            static DRAFT_STATUS: std::sync::LazyLock<Arc<str>> =
                std::sync::LazyLock::new(|| Arc::from("Untested draft Path"));
            fields.push(StatusField {
                key: "draft_status",
                label: "Path status",
                value: StatusValue::Text(Arc::clone(&DRAFT_STATUS)),
            });
        }

        if let Some(reason) = self
            .active_index
            .and_then(|index| self.queue.reason(index))
            .or_else(|| {
                self.queue
                    .rows()
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.picked && !row.skipped)
                    .find_map(|(index, _)| self.queue.reason(index))
            })
        {
            fields.push(StatusField {
                key: "block_reason",
                label: "Queue block reason",
                value: StatusValue::Text(Arc::from(reason)),
            });
        }
        if self.active.is_none() {
            fields.extend_from_slice(&self.gate_fields);
        }
        self.fields = fields.into();
        if let Some(active) = self.active.as_mut() {
            active.queue_fields = Arc::clone(&self.fields);
            active.dirty = true;
        }
        self.dirty = true;
    }

    fn publish(&mut self, output: &mut dyn NativeOutput, phase: NativePhase) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let mut fields = self.fields.to_vec();
        fields.push(StatusField {
            key: "deaths",
            label: "Deaths",
            value: StatusValue::Integer(i64::from(self.deaths)),
        });
        let failure = (phase == NativePhase::Blocked).then(|| self.blocked());
        if let Some(failure) = &failure {
            if !fields.iter().any(|field| field.key == "block_reason") {
                fields.push(StatusField {
                    key: "block_reason",
                    label: "Queue block reason",
                    value: StatusValue::Text(Arc::clone(&failure.message)),
                });
            }
            // The active executor is gone by now. The row keeps where it
            // stopped, so a Blocked status names the quest, stage and step
            // instead of only the queue reason.
            if let Some(parked) = self
                .blocked_row()
                .and_then(|index| self.queue.parked(index))
            {
                static UNKNOWN_STAGE: std::sync::LazyLock<Arc<str>> =
                    std::sync::LazyLock::new(|| Arc::from("unknown"));
                static BLOCKED_ACTION: std::sync::LazyLock<Arc<str>> =
                    std::sync::LazyLock::new(|| Arc::from("blocked"));
                fields.extend([
                    StatusField {
                        key: "stage",
                        label: "Stage",
                        value: StatusValue::Text(match &parked.stage {
                            Some(stage) => Arc::clone(stage),
                            None => Arc::clone(&UNKNOWN_STAGE),
                        }),
                    },
                    StatusField {
                        key: "quest_id",
                        label: "Quest ID",
                        value: StatusValue::Text(Arc::clone(&parked.quest)),
                    },
                    StatusField {
                        key: "step_id",
                        label: "Step",
                        value: StatusValue::Text(Arc::clone(&parked.step)),
                    },
                    StatusField {
                        key: "last_failure",
                        label: "Last failure",
                        value: StatusValue::Text(Arc::clone(&parked.failure)),
                    },
                    StatusField {
                        key: "action_state",
                        label: "Action",
                        value: StatusValue::Text(Arc::clone(&BLOCKED_ACTION)),
                    },
                ]);
            }
        }
        if phase == NativePhase::Waiting {
            fields.push(StatusField {
                key: "waiting_for",
                label: "Waiting for",
                value: StatusValue::Text(Arc::from(if self.quest_status_since.is_some() {
                    "quest list from login; no gameplay until observed"
                } else {
                    "host safety hold to clear"
                })),
            });
        }
        output.status(ScriptStatus {
            run: self.run,
            card: CompiledId("Quester"),
            phase,
            active_settings: 1,
            pending_settings: None,
            fields: fields.into(),
            survival: self
                .active
                .as_ref()
                .map_or_else(crate::survival::SurvivalReport::default, |active| {
                    active.survival_report()
                }),
            failure,
        });
    }

    /// The row `blocked()` reports: the first picked, unskipped row with a
    /// reason. The Blocked status reads its parked detail, so the published
    /// fields and the failure message describe the same row.
    fn blocked_row(&self) -> Option<usize> {
        self.queue
            .rows()
            .iter()
            .enumerate()
            .filter(|(_, row)| row.picked && !row.skipped)
            .find(|(index, _)| self.queue.reason(*index).is_some())
            .map(|(index, _)| index)
    }

    fn blocked(&self) -> ScriptFailure {
        if self.quest_status_since.is_some() {
            return ScriptFailure {
                code: Arc::from("quest-status-unobserved"),
                message: Arc::from(
                    "quest list was not observed within 30 seconds: log out and log in normally outside the tutorial (finish it if needed), then start the Quester again",
                ),
            };
        }
        if !self
            .queue
            .rows()
            .iter()
            .any(|row| row.picked && !row.skipped)
        {
            return ScriptFailure {
                code: Arc::from("empty-queue"),
                message: Arc::from(
                    "no quests selected: review Quests and Skip in Script prefs; empty Quests selects all released quests, then start the Quester again",
                ),
            };
        }
        let reported = self.blocked_row();
        let reason = reported
            .and_then(|index| self.queue.reason(index))
            .unwrap_or("no eligible selected quest");
        let status = reported
            .and_then(|index| self.queue.status(index))
            .unwrap_or(QueueStatus::Blocked);
        // A requirement block can be changed in Script prefs; a parked run
        // (a refused walk, a failed action) can't, so don't send the user there.
        let recovery = if status == QueueStatus::Blocked {
            "review Quests/Skip and requirements in Script prefs, resolve the condition, then start the Quester again"
        } else {
            "resolve the condition, then start the Quester again"
        };
        ScriptFailure {
            code: Arc::from("queue-blocked"),
            message: format!("{reason}; {recovery}").into(),
        }
    }

    fn activate(&mut self, tick: &mut NativeTick<'_>, path: Arc<CompiledPath>) {
        let index = self.active_index.expect("preparing queue row");
        let result = super::super::eligibility::evaluate(&path, &tick.cx.snapshot(), &self.quests);
        self.gate_fields = skill_status_fields(&result.skill_gates);
        match result.state {
            super::super::eligibility::Eligibility::Done => self.queue.mark_done(index),
            super::super::eligibility::Eligibility::Blocked(reasons) => {
                self.queue.mark_blocked(
                    index,
                    reasons
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; ")
                        .into(),
                );
            }
            super::super::eligibility::Eligibility::Ready => {
                self.queue.mark_running(index);
                let mut active = Quester::new(
                    self.run,
                    path,
                    Arc::clone(&self.selected),
                    Arc::clone(&self.quests),
                    Arc::clone(&self.banks),
                );
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!(
                        "Quester Start: Path {} source={} digest={} step_comment={:?}",
                        active.path.id.0,
                        self.queue.path_source(index).label(),
                        super::super::registry::digest_text(&active.path.digest),
                        active
                            .current_step()
                            .and_then(|step| step.comment.as_deref())
                            .unwrap_or(""),
                    ),
                );
                active.choices = self.choices;
                active.prior_deaths = self.deaths;
                active.max_deaths = self.max_deaths;
                active.anchor = self.anchor;
                active.death = DeathLatch::from_watermark(tick.cx.retained().quester().death_seq);
                // A new Path is a new NPC-pin scope: the previous Path's pin
                // stays in the slot's retained cell until this clears it.
                active.new_npc_scope(tick);
                active.required_vs_live = skill_status_fields(&result.skill_gates);
                active.tested_stats_warning = match active.path.tested_stats.as_deref() {
                    None => Arc::from("No qualified stats recorded"),
                    Some(tested) => {
                        let stats = tick.cx.snapshot().stats();
                        tested
                            .iter()
                            .filter_map(|minimum| {
                                let live = stats.as_ref().and_then(|stats| {
                                    stats.value.iter().find(|stat| {
                                        stat.used && stat.index == i32::from(minimum.skill)
                                    })
                                });
                                match live {
                                    Some(stat) if stat.base >= i32::from(minimum.level) => None,
                                    Some(stat) => Some(format!(
                                        "{}: live {} below tested {}",
                                        stat.name, stat.base, minimum.level
                                    )),
                                    None => Some(format!(
                                        "skill {}: live unobserved, tested {}",
                                        minimum.skill, minimum.level
                                    )),
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                            .into()
                    }
                };
                self.active = Some(Box::new(active));
            }
        }
        self.refresh_fields();
    }
    fn prepare_pair_role(
        &mut self,
        index: usize,
        tick: &mut NativeTick<'_>,
    ) -> Poll<Result<super::super::pair::Gang, ActionError>> {
        if let Some((selected, gang)) = self.pair_selection {
            if selected == index {
                return Poll::Ready(Ok(gang));
            }
        }
        match self.gang_reader.poll(tick, &self.quests) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(observed)) => {
                let gang = match observed {
                    Knowledge::Known(Some(gang)) => {
                        if self.queue.gang.is_some_and(|declared| declared != gang) {
                            return Poll::Ready(Err(
                                super::super::pair::PairError::WrongGang.action()
                            ));
                        }
                        gang
                    }
                    Knowledge::Known(None) => {
                        let Some(gang) = self.queue.gang else {
                            return Poll::Ready(Err(ActionError::Blocked(Arc::from(
                                "choose an irreversible gang explicitly for this unjoined account",
                            ))));
                        };
                        gang
                    }
                    _ => {
                        return Poll::Ready(
                            Err(super::super::pair::PairError::UnknownGang.action()),
                        )
                    }
                };
                self.pair_selection = Some((index, gang));
                Poll::Ready(Ok(gang))
            }
        }
    }
}

impl Script for QueuedQuester {
    fn pair_settings(&self) -> Option<super::super::pair::PairSettings> {
        Some(super::super::pair::PairSettings {
            partner: self.queue.partner_account.clone(),
            gang: self.queue.gang,
        })
    }
    fn pair_binding(&self) -> Option<super::super::pair::PairBinding<'_>> {
        self.active
            .as_ref()
            .and_then(|active| active.pair_binding())
    }
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.run != tick.cx.run() {
            self.run = tick.cx.run();
            self.gang_reader.cancel();
            self.pair_selection = None;
            self.queue.refresh_blocked();
            self.quest_status_since = None;
            self.refresh_fields();
        }
        if !tick.cx.eligible {
            if let Some(active) = self.active.as_mut() {
                active.watchdog = Watchdog::default();
            }
            self.publish(tick.output, NativePhase::Waiting);
            return Ok(ScriptFlow::Continue);
        }
        // Baseline old chat once at Start, before the off-pump Path compile.
        // A recreated card instead keeps the prior watermark, including deaths
        // received while its old instance was absent.
        if tick.cx.retained().quester().death_seq.is_none() {
            let mut baseline = DeathLatch::default();
            baseline.observe(tick.cx.snapshot());
            tick.cx.retained().quester().death_seq = baseline.watermark();
        }
        let closing = self.settle_owed_bank(tick);
        self.sync_bank_lease(tick);
        if closing {
            self.publish(tick.output, NativePhase::Waiting);
            return Ok(ScriptFlow::Continue);
        }
        if let Some(active) = self.active.as_mut() {
            let flow = active.tick(tick)?;
            self.anchor = active.anchor;
            tick.cx.retained().quester().anchor = self.anchor;
            self.reclaim_bank();
            self.sync_bank_lease(tick);
            match &flow {
                ScriptFlow::Continue => return Ok(ScriptFlow::Continue),
                ScriptFlow::Blocked(failure)
                    if matches!(failure.code.as_ref(), "manual-movement" | "max-deaths") =>
                {
                    return Ok(flow);
                }
                ScriptFlow::Complete | ScriptFlow::Blocked(_) => {
                    let active = self.active.take().expect("active quest");
                    let index = self.active_index.expect("active queue row");
                    self.deaths = self.deaths.saturating_add(active.deaths);
                    match flow {
                        ScriptFlow::Complete => {
                            self.queue.mark_done(index);
                            self.completed = self.completed.saturating_add(1);
                            self.anchor = None;
                            self.queue.refresh_blocked();
                        }
                        ScriptFlow::Blocked(failure) => {
                            // The executor is dropped here; keep where it
                            // stopped so the queue-level Blocked status still
                            // names the stage and step that parked it.
                            self.queue.mark_parked(
                                index,
                                super::super::queue::ParkedRun {
                                    quest: Arc::clone(&active.path.id.0),
                                    stage: active.stage.as_ref().map(|stage| Arc::clone(&stage.0)),
                                    step: active
                                        .parked_step
                                        .as_ref()
                                        .map(|parked| Arc::clone(&parked.id))
                                        .or_else(|| {
                                            active.current_step().map(|step| Arc::clone(&step.id.0))
                                        })
                                        .unwrap_or_else(|| {
                                            static EMPTY_STEP: std::sync::LazyLock<Arc<str>> =
                                                std::sync::LazyLock::new(|| Arc::from(""));
                                            Arc::clone(&EMPTY_STEP)
                                        }),
                                    failure: Arc::clone(&failure.message),
                                },
                            );
                        }
                        ScriptFlow::Continue => unreachable!(),
                    }
                    self.refresh_fields();
                    self.sync_retained(tick);
                }
            }
        }
        if !self
            .queue
            .rows()
            .iter()
            .any(|row| row.picked && !row.skipped)
        {
            self.publish(tick.output, NativePhase::Blocked);
            return Ok(ScriptFlow::Blocked(self.blocked()));
        }
        // Login publishes the quest-list family separately from the scene.
        // Unknown evidence is not an ineligible quest: retain admission until
        // it arrives, without compiling paths or emitting gameplay effects.
        if self.queue.next_candidate().is_some() && tick.cx.snapshot().quest_statuses().is_none() {
            let now = tick.cx.active_now();
            if self.quest_status_since.is_none() {
                self.quest_status_since = Some(now);
                self.dirty = true;
            }
            let since = self.quest_status_since.expect("quest observation wait");
            if now.saturating_sub(since) >= QUEUE_QUEST_STATUS_WAIT {
                self.dirty = true;
                self.publish(tick.output, NativePhase::Blocked);
                return Ok(ScriptFlow::Blocked(self.blocked()));
            }
            self.publish(tick.output, NativePhase::Waiting);
            return Ok(ScriptFlow::Continue);
        }
        if self.quest_status_since.take().is_some() {
            self.refresh_fields();
        }
        if self
            .preparing
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
        {
            let result = self.preparing.take().expect("finished preparation").join();
            match result {
                Ok(Ok(path)) => self.activate(tick, path),
                failure => {
                    let reason = match failure {
                        Ok(Err(reason)) => reason,
                        Err(error) => Arc::from(format!("Path compiler worker: {error}")),
                        Ok(Ok(_)) => unreachable!(),
                    };
                    self.queue
                        .mark_blocked(self.active_index.expect("preparing row"), reason);
                    self.refresh_fields();
                }
            }
            self.publish(tick.output, NativePhase::Working);
            return Ok(ScriptFlow::Continue);
        }
        if self.preparing.is_some() {
            self.publish(tick.output, NativePhase::Preparing);
            return Ok(ScriptFlow::Continue);
        }
        if let Some(index) = self.queue.next_candidate() {
            let paired = super::super::pair::PairQuest::from_path(
                self.queue.id(index).expect("selected queue row"),
            )
            .is_some();
            let gang = if paired {
                match self.prepare_pair_role(index, tick) {
                    Poll::Pending => {
                        self.publish(tick.output, NativePhase::Waiting);
                        return Ok(ScriptFlow::Continue);
                    }
                    Poll::Ready(Ok(gang)) => Some(gang),
                    Poll::Ready(Err(error)) => {
                        self.queue.mark_blocked(
                            index,
                            Arc::from(format!("partner admission: {error:?}")),
                        );
                        self.refresh_fields();
                        return Ok(ScriptFlow::Continue);
                    }
                }
            } else {
                None
            };
            let id: Arc<str> = Arc::from(self.queue.id(index).expect("selected queue row"));
            // The operator's rows are leased here, on the slot thread, from
            // the bound state capability; the compile runs off the pump
            // with that immutable snapshot. A cold domain waits a tick; a
            // refused loadouts file does not repair itself on a tick, so the
            // Path is blocked with the reason instead.
            let operator = match tick.operator_loadouts() {
                Ok(operator) => operator,
                Err(code @ api::local_state::ErrorCode::NotReady { .. }) => {
                    tick.output.log(
                        api::hostlog::Level::Info,
                        &format!("quester queue: Path {id} waits for operator loadouts: {code}"),
                    );
                    self.publish(tick.output, NativePhase::Waiting);
                    return Ok(ScriptFlow::Continue);
                }
                Err(code) => {
                    self.queue
                        .mark_blocked(index, Arc::from(format!("operator loadouts: {code}")));
                    self.refresh_fields();
                    return Ok(ScriptFlow::Continue);
                }
            };
            let bytes = self.queue.path_bytes(index);
            let selected = Arc::clone(&self.selected);
            let quests = Arc::clone(&self.quests);
            let nav = tick.frame().compiled().nav.cloned();
            self.active_index = Some(index);
            let input = PreparationInput::new(
                self.run.run,
                bytes.as_ref().map_or(0, |source| source.as_ref().len()),
                2 * 1024 * 1024,
                2 * 1024 * 1024,
            );
            let slot = SlotKey::from_incarnation(self.run.slot);
            let worker = match (input, slot) {
                (Ok(input), Some(slot)) => preparation::submit(
                    PreparationKind::Profile,
                    Scope::Slot(slot),
                    input.with_quester_progress_compile(),
                    move |cap| {
                        let bytes = bytes
                            .ok_or_else(|| Arc::<str>::from(format!("Path {id} is unavailable")))?;
                        let compiled = super::super::compile::compile_path_for_gang(
                            bytes.as_ref(),
                            &selected,
                            &quests,
                            cap,
                            gang,
                            &operator,
                            nav.as_ref()
                                .and_then(nav_planner::contract::NavLease::zones),
                        );
                        compiled.map_err(|error| {
                            let detail =
                                error.detail.as_deref().unwrap_or("Path compilation failed");
                            Arc::from(match &error.step {
                                Some(step) => format!("{} [{}]: {detail}", error.code, step.0),
                                None => format!("{}: {detail}", error.code),
                            })
                        })
                    },
                ),
                (Err(error), _) => Err(error.into()),
                (_, None) => {
                    self.queue
                        .mark_blocked(index, "Path preparation: slot not bound".into());
                    self.refresh_fields();
                    self.dirty = true;
                    self.publish(tick.output, NativePhase::Preparing);
                    return Ok(ScriptFlow::Continue);
                }
            };
            match worker {
                Ok(worker) => {
                    tick.output.log(
                        api::hostlog::Level::Info,
                        &format!(
                            "quester queue: preparing next Path {}",
                            self.queue.id(index).expect("selected queue row")
                        ),
                    );
                    self.preparing = Some(worker);
                }
                Err(preparation::PreparationError::Refused(api::work::SubmissionRefusal::Full)) => {
                    // No Path failed. The bounded queue retains this candidate
                    // and the next game tick retries admission without blocking.
                    self.active_index = None;
                }
                Err(error) => {
                    self.queue
                        .mark_blocked(index, Arc::from(format!("Path preparation: {error}")));
                    self.refresh_fields();
                }
            }
            self.dirty = true;
            self.publish(tick.output, NativePhase::Preparing);
            return Ok(ScriptFlow::Continue);
        }
        self.dirty = true;
        if self.queue.all_done() {
            self.publish(tick.output, NativePhase::Complete);
            // Completion ends the allowance just like Stop. A later operator
            // Start can reuse the slot, but must not inherit this finished run.
            *tick.cx.retained().quester() = super::super::QuesterRetained::default();
            Ok(ScriptFlow::Complete)
        } else {
            self.publish(tick.output, NativePhase::Blocked);
            Ok(ScriptFlow::Blocked(self.blocked()))
        }
    }

    fn interrupt(&mut self, event: Interrupt) {
        self.gang_reader.cancel();
        self.pair_selection = None;
        if !matches!(event, Interrupt::Hold(_)) {
            self.owed_closer.cancel();
        }
        if let Some(active) = self.active.as_mut() {
            active.interrupt(event);
        }
        self.reclaim_bank();
    }

    fn on_stop(&mut self, reason: StopReason) {
        self.gang_reader.cancel();
        self.pair_selection = None;
        if let Some(preparing) = &mut self.preparing {
            preparing.cancel(Cancellation::Operator);
        }
        if let Some(active) = self.active.as_mut() {
            active.on_stop(reason);
        }
    }
    fn on_stop_with_output(&mut self, reason: StopReason, output: &mut dyn NativeOutput) {
        if let Some(active) = self.active.as_mut() {
            active.on_stop_with_output(reason, output);
        }
    }

    fn on_random(&mut self, event: &DetectedRandom) -> RandomClaim {
        self.gang_reader.cancel();
        self.pair_selection = None;
        let claim = self
            .active
            .as_mut()
            .map_or(RandomClaim::Host, |active| active.on_random(event));
        self.reclaim_bank();
        claim
    }

    fn recovery_anchor(&self) -> Option<api::WorldTile> {
        self.active
            .as_ref()
            .and_then(|active| active.recovery_anchor())
            .or(self.anchor)
    }
    fn waits_for_evidence(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.waits_for_evidence())
    }
    fn prayer_cleanup(&self) -> RaisedPrayers {
        self.active
            .as_ref()
            .map_or_else(RaisedPrayers::empty, |active| active.prayer_cleanup())
    }

    fn read_journal(&mut self) -> Result<(), ScriptFailure> {
        if let Some(active) = self.active.as_mut() {
            active.read_journal()
        } else {
            Err(ScriptFailure {
                code: Arc::from("no-active-quest"),
                message: Arc::from("No active quest to read"),
            })
        }
    }
}
