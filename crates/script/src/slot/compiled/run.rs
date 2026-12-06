//! Frame context, the per-run tick and the settings reoffer of a compiled run.

use super::*;

/// One frame's native authority/evidence for compiled runs and API reads.
pub(crate) fn frame_context<'a>(
    ctx: &'a ScriptCtx<'_>,
    run: RunKey,
    revision: ClientRevision,
    retained: &'a mut RetainedMemory,
    runtime: &'a mut crate::native::ledger::Runtime,
) -> ActionContext<'a> {
    let evidence = EvidenceStamp {
        run,
        tick: ctx.tick,
        sequence: ctx.tick,
    };
    let now = Instant::now();
    runtime.budget.observe_frame(ctx.tick, ctx.snapshot);
    runtime.eligible_ticks.observe(ctx.tick);
    ActionContext {
        walk_prereq: Default::default(),
        protected_items: None,
        evidence,
        revision,
        snapshot: api::snapshot::SnapshotView::new(ctx.snapshot, evidence)
            .with_reach(ctx.compiled.reach)
            .with_bank_memory(ctx.compiled.bank_memory)
            .with_world_members(ctx.compiled.world_members),
        bank_preferences: ctx.compiled.bank_preferences,
        stage_cross: None,
        stage_progress: None,
        quester_npc_scope: Default::default(),
        condition: ctx
            .compiled
            .condition
            .filter(|fact| is_live_condition(fact, ctx.snapshot)),
        poison_unknown_pulse: ctx.compiled.poison_unknown_pulse.unwrap_or(u8::MAX),
        cure_poison: ctx.compiled.cure_poison,
        shop_keepers: ctx.compiled.shop_keepers,
        retained,
        action_id: 0,
        active_now: runtime.clock.now(now).as_duration(),
        eligible_ticks: runtime.eligible_ticks.count(),
        wall_now: now,
        ledger: &mut runtime.ledger,
        run_policy: &mut runtime.run_policy,
        pending_note_progress: Some(&mut runtime.pending_note_progress),
        budget: &mut runtime.budget,
        eligible: !ctx.compiled.hold,
        wilderness: ctx.compiled.wilderness,
        observed_walk_outcome_seq: runtime.observed_walk_outcome.seq(),
        observed_walk_cancel_reason: if runtime.observed_walk_outcome.seq()
            == runtime.takeover_consumed_seq
        {
            crate::native::WalkCancelReason::None
        } else {
            runtime.observed_walk_outcome.cancel_reason()
        },
    }
}

/// True when a bot condition belongs to the live session and the frame's tick.
fn is_live_condition(
    fact: &api::condition::BotCondition,
    snapshot: Option<&api::snapshot::GameSnapshot>,
) -> bool {
    fact.session == api::condition::SessionMark::Live
        && snapshot.is_some_and(|snapshot| snapshot.tick() == fact.tick)
}

impl CompiledRun {
    pub(super) fn latest_config(&self) -> &PreparedConfig {
        self.pending
            .as_ref()
            .map_or(&self.config, |pending| &pending.config)
    }

    pub(super) fn sync_settings_status(&mut self) {
        let Some(status) = self.output.status.as_mut() else {
            return;
        };
        let pending = self.pending.as_ref().map(PendingConfig::revision);
        if status.active_settings != self.config.revision() || status.pending_settings != pending {
            let status = Arc::make_mut(status);
            status.active_settings = self.config.revision();
            status.pending_settings = pending;
        }
    }

    /// A session boundary keeps the run and advances only its session, so
    /// stale-evidence fences see the reconnect. Controls re-read the key.
    pub(in crate::slot) fn rekey_session(&mut self, session: u64) {
        self.run.session = session;
        if let Some(status) = self.output.status.as_mut() {
            if status.run != self.run {
                Arc::make_mut(status).run = self.run;
            }
        }
    }

    pub(in crate::slot) fn tick<'tick>(
        &'tick mut self,
        ctx: &'tick mut ScriptCtx<'_>,
        retained: &'tick mut RetainedMemory,
        runtime: &'tick mut crate::native::ledger::Runtime,
        pairs: Option<&'tick dyn crate::quester::pair::QuestPairPort>,
        state: Option<&'tick crate::local_state::SlotState>,
        seat_ports: SeatTickPorts<'tick>,
    ) -> (
        Result<ScriptFlow, ScriptFailure>,
        Option<Vec<crate::interact::InteractReq>>,
    ) {
        if let Some(port) = pairs {
            let dead = crate::native::death::hitpoints_zero(
                ctx.snapshot.map(api::snapshot::GameSnapshot::stats),
            );
            if dead {
                port.invalidate(self.run);
            }
            let ready = ctx
                .snapshot
                .is_some_and(api::snapshot::GameSnapshot::ingame)
                && !dead
                && !ctx.compiled.hold;
            let evidence = EvidenceStamp {
                run: self.run,
                tick: ctx.tick,
                sequence: ctx.tick,
            };
            let binding = self.script.pair_binding();
            let inventory = binding
                .and_then(|_| api::snapshot::SnapshotView::new(ctx.snapshot, evidence).inventory());
            port.observe(
                crate::quester::pair::PairRegistration {
                    run: self.run,
                    settings: self.script.pair_settings(),
                    ready,
                    evidence,
                },
                crate::quester::pair::PairFrame { binding, inventory },
            );
        }
        let interacts = ctx.compiled.interacts.take();
        let result = {
            let mut tick = NativeTick {
                actions: &mut self.actions,
                cx: frame_context(ctx, self.run, self.revision, retained, runtime),
                output: &mut self.output,
                pairs,
                state,
                service_authority: seat_ports.authority,
                prompt_port: seat_ports.prompt,
                walk_danger: ctx.compiled.walk_danger,
                pvp_globals: ctx.compiled.pvp_globals,
                frame: HostFrame {
                    here: ctx.here,
                    snapshot: ctx.snapshot,
                    obj_names: ctx.obj_names,
                    compiled: crate::CompiledTick {
                        selected: Some(&self.selected),
                        reach: ctx.compiled.reach,
                        reach_flood: ctx.compiled.reach_flood,
                        bank_memory: ctx.compiled.bank_memory,
                        bank_preferences: ctx.compiled.bank_preferences,
                        condition: ctx.compiled.condition,
                        poison_unknown_pulse: ctx.compiled.poison_unknown_pulse,
                        cure_poison: ctx.compiled.cure_poison,
                        world_members: ctx.compiled.world_members,
                        collision: ctx.compiled.collision,
                        nav: ctx.compiled.nav,
                        walk_danger: ctx.compiled.walk_danger,
                        shop_keepers: ctx.compiled.shop_keepers,
                        wilderness: ctx.compiled.wilderness,
                        pvp_globals: ctx.compiled.pvp_globals,
                        hold: ctx.compiled.hold,
                        service_gate: ctx.compiled.service_gate,
                        interacts,
                    },
                },
            };
            // Take the queue back even after a card panic, then let SlotScript
            // revoke/discard it before the host can drain any partial effects.
            let result = catch_unwind(AssertUnwindSafe(|| self.script.tick(&mut tick)));
            let interacts = tick.frame.compiled.interacts.take();
            (result, interacts)
        };
        let (result, interacts) = result;
        let flow = match result {
            Ok(flow) => flow,
            Err(payload) => Err(ScriptFailure {
                code: "panic".into(),
                message: format!("script panic: {}", panic_message(&payload)).into(),
            }),
        };
        (flow, interacts)
    }
    /// Complete the card tick after its seat borrow has ended. This includes
    /// panic results: the card may have accepted a boundary revision before
    /// it threw, and the status must still reflect that acceptance.
    pub(in crate::slot) fn finish_tick(&mut self) {
        if let Some(revision) = self.output.applied.take() {
            if self
                .pending
                .as_ref()
                .is_some_and(|next| next.boundary && next.revision() == revision.get())
            {
                self.config = self
                    .pending
                    .take()
                    .expect("matching pending revision")
                    .config;
            }
        }
        self.sync_settings_status();
    }
}

/// Watchdog recreation starts from the effective revision. An accepted
/// boundary revision is then offered to the new instance through its
/// configure receiver, exactly as a live edit would be; its answer decides.
/// A restart-required revision stays pending for an operator restart. A
/// re-offer the new instance refuses is dropped visibly, never activated.
pub(super) fn reoffer_pending(
    script: &mut ScriptOwner,
    output: &mut Output,
    effective: Arc<PreparedConfig>,
    pending: Option<PendingConfig>,
) -> Result<(Arc<PreparedConfig>, Option<PendingConfig>), StartError> {
    let pending = match pending {
        Some(pending) if pending.boundary => pending,
        other => return Ok((effective, other)),
    };
    match catch_unwind(AssertUnwindSafe(|| {
        script.configure(Arc::clone(&pending.config))
    })) {
        Ok(Ok(SettingsApply::Applied)) => Ok((pending.config, None)),
        Ok(Ok(SettingsApply::PendingBoundary)) => Ok((effective, Some(pending))),
        Ok(Ok(SettingsApply::RestartRequired)) => Ok((
            effective,
            Some(PendingConfig {
                boundary: false,
                ..pending
            }),
        )),
        Ok(Err(error)) => {
            output.log(
                api::hostlog::Level::Warn,
                &format!(
                    "settings revision {} dropped on watchdog restart: {} ({})",
                    pending.revision(),
                    error.message,
                    error.code
                ),
            );
            Ok((effective, None))
        }
        Err(payload) => Err(StartError::Unavailable(
            format!("configure panic: {}", panic_message(&payload)).into(),
        )),
    }
}
