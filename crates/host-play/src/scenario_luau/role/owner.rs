use super::extension::registry;
use super::*;

impl Role {
    /// One owner poll of a bound role: admission, relog, seeds, actions, checks and proof.
    pub(super) fn owner_poll(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        slot: Option<&mut SlotScript>,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        if !self.fenced() && state.binding.is_none() {
            return self.begin_unbound(run, state, client, snapshot, slot, inputs);
        }
        if let Some(fault) = self.dock.fault() {
            run.fail(format!("{} scenario extension fault: {fault:?}", self.name));
        }
        if self.fenced() {
            return self.retire(run, state, client, snapshot, slot, inputs);
        }
        let Some(slot) = slot else {
            return Err("role slot disappeared".into());
        };
        self.validate_subject(state, slot)?;
        if state.relog.is_some() {
            return self.poll_relog(state, client, snapshot, inputs);
        }
        self.check_bound(run, state, client, snapshot)?;
        let selected = inputs.selected.ok_or("selected game data is unavailable")?;
        self.observe_bound(state, client, snapshot, inputs)?;
        if self.dispatch_queued(run, state, client, snapshot, inputs)? {
            return Ok(());
        }
        self.poll_seed(state, client, snapshot)?;
        self.arm_packets(run, state, client, inputs)?;
        self.poll_action(run, state, client, snapshot)?;
        Self::close_subject_roots(run, state, snapshot)?;
        self.evaluate_checks(run, state, snapshot, selected)?;
        self.prepare_shot(client, snapshot)?;
        let shot_complete = self.observe_shot(state, snapshot)?;
        for sequence in std::mem::take(&mut state.omitted_shots) {
            self.complete(state, sequence, ExtensionPayload::Unit)?;
        }
        Self::check_tick_budget(run, state, snapshot)?;
        let ready = self.settled_ready(run, state, snapshot, selected, shot_complete)?;
        self.ready.store(ready, Ordering::Release);
        Ok(())
    }

    /// Admit the account preamble and start the bound scenario once it is ready.
    pub(super) fn begin_unbound(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        slot: Option<&mut SlotScript>,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        if !snapshot.ingame()
            || snapshot.scene_state() != 2
            || client.stream.is_none()
            || inputs.held
        {
            return Ok(());
        }
        if !self.prepare_account(state, client, snapshot, inputs.arm)? {
            return Ok(());
        }
        let slot = slot.ok_or("missing role slot")?;
        self.start(run, state, snapshot, slot, inputs)?;
        Ok(())
    }

    /// Wait for the owned relog of the account to be confirmed by the new session.
    pub(super) fn poll_relog(
        &self,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        let Some(relog) = &state.relog else {
            return Ok(());
        };
        if snapshot.gens().session != relog.snapshot_session
            && snapshot.ingame()
            && snapshot.scene_state() == 2
            && client.stream.is_some()
            && !inputs.held
        {
            // The snapshot can see the new session before the slot
            // lifecycle records the clean owned logout and next session
            // (the tutorial preamble waits the same way). Wait for that
            // record within the logout cap; never accept a foreign session.
            if !inputs.arm.confirms_file_relog(relog.intent, relog.before) {
                if relog.sent_at.elapsed() >= LOGOUT_CAP {
                    return Err("new session does not match the owned relog".into());
                }
                return Ok(());
            }
            let seq = relog.sequence;
            state.session = Some(snapshot.gens().session);
            state.relog = None;
            state.last_call_tick = Some(u64::from(snapshot.tick()));
            state.active_step = None;
            state.record(json!({"sequence":seq,"relog":{"new_session":snapshot.gens().session,"tick":snapshot.tick()}}))?;
            self.complete(state, seq, ExtensionPayload::Unit)?;
        } else if inputs.arm.session_key() == Some(relog.before)
            && relog.sent_at.elapsed() >= LOGOUT_CAP
        {
            return Err("relog did not detach the original session within the logout cap".into());
        }
        Ok(())
    }

    /// Fail the poll when the bound session disconnected, changed, or died.
    pub(super) fn check_bound(
        &self,
        run: &Run,
        state: &State,
        client: &Client,
        snapshot: &GameSnapshot,
    ) -> Result<(), String> {
        if !snapshot.ingame() || client.stream.is_none() {
            return Err("bound File session disconnected outside owned terminal logout".into());
        }
        if state.session != Some(snapshot.gens().session) {
            return Err("bound File session changed".into());
        }
        if !run.plan.scenario.death_allowed
            && snapshot
                .local_player()
                .is_some_and(|p| p.player.actor.health == 0 && p.player.actor.in_combat)
        {
            return Err("role died".into());
        }
        Ok(())
    }

    /// Feed the journal, packet provider and walk observation from this poll.
    pub(super) fn observe_bound(
        &self,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        // Value-mode journal: sampled endpoint differences since the last poll.
        state.journal.observe(snapshot, snapshot.gens().session)?;
        if let Some(packets) = state.packets.as_mut() {
            packets.drain(client, &mut state.journal)?;
        }
        if let Some(walk) = inputs.nav {
            Self::observe_walk(state, snapshot, walk)?;
        }
        Ok(())
    }

    /// Dispatch the queued fixture or relog when no root is open. Returns true
    /// when the poll must stop because a relog started.
    pub(super) fn dispatch_queued(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        inputs: &OwnerInputs<'_>,
    ) -> Result<bool, String> {
        // A fixture or relog waits behind any open root: a later seed must
        // never change the closure precondition of an earlier action.
        let queued = if inputs.held || state.root.is_some() || state.action.is_some() {
            None
        } else {
            state.queued.take()
        };
        let Some(call) = queued else {
            return Ok(false);
        };
        // A seed, server_var or relog owns the client observer next:
        // release the provider and mark the packet history gap.
        if let Some(packets) = state.packets.take() {
            packets.release(client, &mut state.journal)?;
        }
        state.packets_attempted = false;
        if call.name == "relog" {
            self.start_relog(state, snapshot, inputs, call)?;
            return Ok(true);
        }
        if call.name == "expect.server_var" {
            self.handle_server_var(run, state, client, snapshot, inputs, call)?;
        } else if call.name == "seed.ext" {
            self.handle_pack_seed(run, state, client, snapshot, inputs, call)?;
        } else {
            self.handle_seed(run, state, client, snapshot, inputs, call)?;
        }
        Ok(false)
    }

    /// Admit a relog call: record the intent and wait for the owned session change.
    pub(super) fn start_relog(
        &self,
        state: &mut State,
        snapshot: &GameSnapshot,
        inputs: &OwnerInputs<'_>,
        call: ExtensionCall,
    ) -> Result<(), String> {
        let mut args = named(call.arguments)?;
        let why = grammar::take_string(&mut args, "why")?;
        grammar::empty(&args)?;
        let before = inputs
            .arm
            .session_key()
            .ok_or("relog has no current host session")?;
        let intent = inputs
            .arm
            .post_intent(Intent::RelogNow)
            .ok_or("relog intent refused")?
            .generation();
        state.relog = Some(RelogCall {
            sequence: call.sequence,
            intent,
            before,
            snapshot_session: snapshot.gens().session,
            sent_at: Instant::now(),
        });
        state.record(json!({"sequence":call.sequence,"relog":{"why":why,"intent":intent.get(),"before":snapshot.gens().session}}))?;
        Ok(())
    }

    /// Poll the open seed, pack or server_var fixture until its receipt is complete.
    pub(super) fn poll_seed(
        &self,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
    ) -> Result<(), String> {
        if let Some(seed) = &mut state.seed {
            let drain = seed.observer.drain(client, &mut seed.events);
            if drain.remaining != 0 || drain.fault.is_some() {
                return Err(format!("seed observation incomplete: {drain:?}"));
            }
            let at = seed
                .observer
                .watermark(client)
                .map_err(|err| format!("seed watermark: {err:?}"))?;
            let (kind, receipt) = match &mut seed.pending {
                FixtureCall::Seed(pending) => (
                    "seed",
                    pending.poll(client, snapshot, at, &seed.events[..drain.written])?,
                ),
                FixtureCall::Pack(pending) => (
                    "seed",
                    pending.poll(client, snapshot, at, &seed.events[..drain.written])?,
                ),
                FixtureCall::ServerVar {
                    query,
                    label,
                    deadline,
                } => {
                    let tick = u64::from(snapshot.tick());
                    if tick > *deadline {
                        return Err(format!("server_var check {label:?} exceeded its deadline"));
                    }
                    let answer = query.poll(snapshot, at)?;
                    if answer.is_none() && tick == *deadline {
                        return Err(format!(
                            "server_var check {label:?} did not match at its deadline"
                        ));
                    }
                    ("server_var", answer)
                }
            };
            if let Some(receipt) = receipt {
                let seq = seed.sequence;
                client.cancel_decoded_domain_observer();
                state.record(json!({"sequence":seq,(kind):receipt}))?;
                state.seed = None;
                self.complete(state, seq, ExtensionPayload::Unit)?;
            }
        }
        Ok(())
    }

    /// Arm the optional packet provider once no fixture owns the client observer.
    pub(super) fn arm_packets(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        if state.packets.is_none()
            && !state.packets_attempted
            && state.seed.is_none()
            && state.relog.is_none()
            && state.queued.is_none()
        {
            // Optional provider: when it cannot arm, packet checks are
            // refused at admission instead of passing on partial history.
            state.packets_attempted = true;
            let key = inputs
                .arm
                .session_key()
                .ok_or("packet provider has no session")?;
            let varps = run
                .fixtures
                .get()
                .ok_or("missing bound fixture definitions")?
                .transmitted_varp_ids();
            if let Ok(packets) = super::super::packets::PacketProvider::arm(client, key, varps) {
                state.packets = Some(packets);
                state
                    .journal
                    .set_packet_provider(super::super::packets::KINDS);
            }
        }
        Ok(())
    }

    /// Fail the poll when the step or the idle budget is exhausted.
    pub(super) fn check_tick_budget(
        run: &Run,
        state: &State,
        snapshot: &GameSnapshot,
    ) -> Result<(), String> {
        let tick = u64::from(snapshot.tick());
        if state.sealed {
            return Ok(());
        }
        if let Some((label, deadline)) = &state.active_step {
            if tick >= *deadline {
                return Err(format!("step {label:?} exhausted its observed tick budget"));
            }
        } else if state
            .last_call_tick
            .is_some_and(|start| tick >= start + u64::from(run.plan.scenario.idle_ticks))
        {
            return Err("scenario idle tick budget exhausted".into());
        }
        Ok(())
    }

    /// Whether the role has settled and its proof holds at this tick.
    pub(super) fn settled_ready(
        &self,
        run: &Run,
        state: &State,
        snapshot: &GameSnapshot,
        selected: &api::game_data::SelectedGameData,
        shot_complete: bool,
    ) -> Result<bool, String> {
        let settled = state.sealed
            && state.seed.is_none()
            && state.queued.is_none()
            && state.checks.iter().all(|check| check.outcome.is_some())
            && state.root.is_none()
            && state.action.is_none();
        if settled {
            if let Some(owed) = state.paired.first() {
                return Err(format!(
                    "silent root {} has no same-item paired level control at level {}",
                    owed.silent_root, owed.level
                ));
            }
        }
        Ok(settled
            && shot_complete
            && run.plan.scenario.proof.check(
                snapshot,
                selected,
                &state.journal,
                snapshot.gens().session,
            )?)
    }

    pub(super) fn handle_seed(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        inputs: &OwnerInputs<'_>,
        call: ExtensionCall,
    ) -> Result<(), String> {
        let selected = inputs.selected.ok_or("selected game data is unavailable")?;
        use super::super::fixtures::{BuiltinSeed, SeedPolicy, SeedRequest};
        let operation = BuiltinSeed::parse(call.name).ok_or("unknown File seed operation")?;
        let mut args = named(call.arguments)?;
        let why = grammar::take_string(&mut args, "why")?;
        let definitions = run
            .fixtures
            .get()
            .ok_or("missing bound fixture definitions")?;
        let selection = definitions.selection(operation, &args)?;
        let key = inputs
            .arm
            .session_key()
            .ok_or("seed requires a current host session")?;
        let observer = api::scenario_observe::ScenarioObserveAdapter::arm(
            client,
            key,
            selection,
            DECODED_LIMIT,
        )
        .map_err(|err| format!("seed observation unavailable: {err:?}"))?;
        let policy = if run.plan.scenario.confirmed_only {
            SeedPolicy::ConfirmedOnly
        } else {
            SeedPolicy::AllowUnconfirmed
        };
        let at = observer
            .watermark(client)
            .map_err(|err| format!("seed watermark: {err:?}"))?;
        state.record(json!({
            "sequence": call.sequence, "intervention": operation.name(),
            "why": why, "requested": args, "tick": snapshot.tick(),
            "session": snapshot.gens().session, "client_session": at.client_session,
            "source_before_send": at.source_serial, "application_before_send": at.application_serial,
        }))?;
        let pending = match definitions.start(
            client,
            snapshot,
            selected,
            SeedRequest {
                operation,
                args: &args,
                why: &why,
                policy,
            },
            at,
        ) {
            Ok(pending) => pending,
            Err(error) => {
                state.record(json!({"sequence":call.sequence,"fixture_start_failed":error}))?;
                return Err(error);
            }
        };
        let (command, readback) = pending.sent_commands();
        state.record(json!({
            "sequence": call.sequence, "dispatch": "sent",
            "command": command, "readback_command": readback,
        }))?;
        let captures_events = matches!(
            operation,
            BuiltinSeed::Give
                | BuiltinSeed::ClearInventory
                | BuiltinSeed::SetStat
                | BuiltinSeed::ResetAndAdvanceStat
                | BuiltinSeed::SetVar
                | BuiltinSeed::EnergyFullRunOn
        );
        let events: Box<[_]> = if captures_events {
            std::iter::repeat_with(|| None)
                .take(DECODED_LIMIT)
                .collect()
        } else {
            Box::default()
        };
        state.seed = Some(SeedCall {
            sequence: call.sequence,
            pending: FixtureCall::Seed(pending),
            observer,
            events,
        });
        Ok(())
    }

    /// LD2 §8.4: one typed operation from the path scenario's reviewed pack.
    /// The script supplies typed arguments only, never the command line.
    pub(super) fn handle_pack_seed(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        inputs: &OwnerInputs<'_>,
        call: ExtensionCall,
    ) -> Result<(), String> {
        use super::super::plan::seed_pack::{PackSeedRequest, SelectedPackNames};
        let pack = run
            .plan
            .seed_pack
            .as_ref()
            .ok_or("seed.ext requires a seed pack for this path scenario")?;
        let selected = inputs.selected.ok_or("selected game data is unavailable")?;
        let definitions = run
            .fixtures
            .get()
            .ok_or("missing bound fixture definitions")?;
        let mut args = named(call.arguments)?;
        let why = grammar::take_string(&mut args, "why")?;
        let operation = grammar::take_string(&mut args, "op")?;
        let names = SelectedPackNames::new(definitions, selected);
        let selection = pack.selection(&operation, &args, &names)?;
        let key = inputs
            .arm
            .session_key()
            .ok_or("seed requires a current host session")?;
        let observer = api::scenario_observe::ScenarioObserveAdapter::arm(
            client,
            key,
            selection,
            DECODED_LIMIT,
        )
        .map_err(|err| format!("seed observation unavailable: {err:?}"))?;
        let at = observer
            .watermark(client)
            .map_err(|err| format!("seed watermark: {err:?}"))?;
        state.record(json!({
            "sequence": call.sequence, "intervention": "seed.ext", "operation": operation,
            "why": why, "requested": args, "tick": snapshot.tick(),
            "session": snapshot.gens().session, "seed_pack_sha256": pack.sha256(),
            "grant": run.plan.seed_pack_grant, "source_before_send": at.source_serial,
        }))?;
        let policy = if run.plan.scenario.confirmed_only {
            super::super::fixtures::SeedPolicy::ConfirmedOnly
        } else {
            super::super::fixtures::SeedPolicy::AllowUnconfirmed
        };
        let pending = pack.start(
            client,
            snapshot,
            &names,
            PackSeedRequest {
                operation_name: &operation,
                args: &args,
                why: &why,
                policy,
                watermark: at,
                grant_identity: run.plan.seed_pack_grant.as_deref(),
            },
        )?;
        state.seed = Some(SeedCall {
            sequence: call.sequence,
            pending: FixtureCall::Pack(pending),
            observer,
            events: std::iter::repeat_with(|| None)
                .take(DECODED_LIMIT)
                .collect(),
        });
        Ok(())
    }

    pub(super) fn handle_server_var(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        inputs: &OwnerInputs<'_>,
        call: ExtensionCall,
    ) -> Result<(), String> {
        let mut args = named(call.arguments)?;
        let label = optional_text(&mut args, "label")?.unwrap_or_else(|| call.name.to_owned());
        let budget = take_optional_u64(&mut args, "within", 1, 20)?.unwrap_or(20);
        let deadline = state
            .last_call_tick
            .ok_or("server_var was not admitted")?
            .checked_add(budget)
            .ok_or("server_var deadline overflow")?;
        if u64::from(snapshot.tick()) >= deadline {
            return Err("server_var expired before dispatch".into());
        }
        let definitions = run
            .fixtures
            .get()
            .ok_or("missing bound fixture definitions")?;
        let selection = definitions.server_var_selection(&args)?;
        let key = inputs
            .arm
            .session_key()
            .ok_or("server_var requires a current host session")?;
        let observer = api::scenario_observe::ScenarioObserveAdapter::arm(
            client,
            key,
            selection,
            DECODED_LIMIT,
        )
        .map_err(|err| format!("server_var observation unavailable: {err:?}"))?;
        let watermark = observer
            .watermark(client)
            .map_err(|err| format!("server_var watermark: {err:?}"))?;
        let query = definitions.start_server_var(client, snapshot, &args, &label, watermark)?;
        state.seed = Some(SeedCall {
            sequence: call.sequence,
            pending: FixtureCall::ServerVar {
                query,
                label,
                deadline,
            },
            observer,
            events: Box::new([]),
        });
        Ok(())
    }
    /// Start the admitted scenario: build its binding, admit the surface and load it.
    pub(super) fn start(
        &self,
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
        slot: &mut SlotScript,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        if slot.state() != RunState::Idle {
            return Err("scenario start requires the role's Idle slot".into());
        }
        let selected = inputs.selected.ok_or("selected game data is unavailable")?;
        let identity = slot
            .next_surface_start_identity()
            .map_err(|err| format!("{err:?}"))?;
        let binding = self.start_binding(run, identity)?;
        let start = self.surface_start(run, selected, inputs, binding);
        let admission = inputs
            .start_hold
            .lock()
            .map_err(|_| "script start admission lock poisoned")?;
        if self.fenced() || admission.strong_count() != 0 {
            return Ok(());
        }
        let token = slot
            .admit_surface_loading(start, identity)
            .map_err(|err| format!("{err:?}"))?;
        self.enter_loading(state, snapshot, slot, binding);
        drop(admission);
        state.record(json!({"transition":"Loading","run_key":binding.run_key,"dock_id":binding.dock_id,"slot_incarnation":binding.slot_incarnation,"start_serial":identity.start_serial}))?;
        slot.load_admitted_surface(token)
            .map_err(|err| format!("{err:?}"))?;
        if self.fenced() {
            return Ok(());
        }
        if !matches!(slot.state(), RunState::Running | RunState::Paused) {
            return Err("Luau Load returned without a Ready slot".into());
        }
        self.validate_subject(state, slot)?;
        state.record(
            json!({"transition":"Ready","run_key":binding.run_key,"dock_id":binding.dock_id}),
        )?;
        Ok(())
    }

    /// The run binding of this role's start: the slot identity and the dock id.
    fn start_binding(
        &self,
        run: &Run,
        identity: script::slot::SurfaceStartIdentity,
    ) -> Result<RunBinding, String> {
        Ok(RunBinding {
            slot_incarnation: identity.slot_incarnation,
            run_key: identity.run_key,
            dock_id: run
                .id
                .checked_mul(16)
                .and_then(|id| id.checked_add(self.id))
                .ok_or("dock identity exhausted")?,
        })
    }

    /// Make the admitted surface this role's live binding, session and tick frontier.
    fn enter_loading(
        &self,
        state: &mut State,
        snapshot: &GameSnapshot,
        slot: &SlotScript,
        binding: RunBinding,
    ) {
        self.started.store(true, Ordering::Release);
        state.binding = Some(binding);
        state.journal.set_identity(self.id, binding.dock_id);
        state.subject = slot.surface_execution_observation().execution;
        state.session = Some(snapshot.gens().session);
        state.last_call_tick = Some(u64::from(snapshot.tick()));
    }

    /// The surface start card for this role's scenario extension.
    pub(super) fn surface_start(
        &self,
        run: &Run,
        selected: &Arc<api::game_data::SelectedGameData>,
        inputs: &OwnerInputs<'_>,
        binding: RunBinding,
    ) -> SurfaceStart {
        let extension = LuauScenarioExtension::new(
            Arc::clone(&self.dock),
            binding,
            Arc::clone(registry()),
            run.plan.scenario.case.as_str(),
            self.name.as_str(),
        );
        let card = LuauStartCard::new_scenario(
            run.plan.scenario.name.as_str(),
            run.plan.source.clone(),
            extension,
        );
        SurfaceStart {
            card: Arc::new(card),
            settings_bag: None,
            game_data: Some(Arc::clone(selected)),
            named_banks: Arc::clone(inputs.named_banks),
            wilderness_rules: script::surface::no_wilderness(),
            loadouts: Arc::from([]),
        }
    }

    pub(super) fn validate_subject(&self, state: &State, slot: &SlotScript) -> Result<(), String> {
        if state.subject.as_ref() != slot.surface_execution_observation().execution.as_ref()
            || self.dock.end().is_some()
        {
            return Err("unexpected scenario slot execution transition".into());
        }
        Ok(())
    }
}
