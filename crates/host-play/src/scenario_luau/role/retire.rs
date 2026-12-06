use super::*;

impl Role {
    /// Retire a role whose Start never admitted an execution: nothing to stop.
    pub(super) fn retire_unstarted(&self, run: &Run, state: &State) -> Result<(), String> {
        if run.failure.get().is_none() {
            return Err("fenced role has no execution identity".into());
        }
        // A fenced role refuses Start under the admission lock (`start`),
        // so a role with no admitted execution owns nothing to join.
        self.stopped.store(true, Ordering::Release);
        self.finish_receipt(state, true, "cancelled_before_start");
        Ok(())
    }

    /// Record a failed Start or Stop that left no admitted execution behind.
    pub(super) fn retire_failed_unexecuted(
        &self,
        state: &mut State,
        subject: script::slot::SlotExecutionRef,
        current: &script::slot::SlotExecutionObservation,
    ) -> Result<(), String> {
        let kind = match (&current.extension_end, self.dock.end()) {
            (None, None) if current.runtime_generation < subject.runtime_generation => {
                "failed_before_execution"
            }
            (Some(end), Some(dock_end))
                if *end == dock_end && Some(end.binding) == state.binding && end.vm_dropped =>
            {
                "joined_failed_execution"
            }
            _ => {
                self.finish_receipt(state, false, "unresolved_subject");
                return Err("failed Start or Stop has no matching terminal evidence".into());
            }
        };
        state.record(json!({
            "retirement":kind,
            "slot_incarnation":current.slot_incarnation,
            "start_serial":current.start_serial,
            "runtime_generation":current.runtime_generation
        }))?;
        self.stopped.store(true, Ordering::Release);
        self.finish_receipt(state, true, "not_requested");
        Ok(())
    }

    /// Release the observers, seal the final proof witness, then request the Stop.
    pub(super) fn prepare_stop(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        if let Some(packets) = state.packets.take() {
            packets.release(client, &mut state.journal)?;
        }
        client.cancel_decoded_domain_observer();
        if run.failure.get().is_none() {
            let selected = inputs.selected.ok_or("selected game data is unavailable")?;
            let valid = state.sealed
                && state.root.is_none()
                && state.action.is_none()
                && state.paired.is_empty()
                && state.seed.is_none()
                && state.checks.iter().all(|check| check.outcome.is_some())
                && snapshot.ingame()
                && snapshot.scene_state() == 2
                && state.session == Some(snapshot.gens().session)
                && run.plan.scenario.proof.check(
                    snapshot,
                    selected,
                    &state.journal,
                    snapshot.gens().session,
                )?;
            if !valid {
                run.fail(format!(
                    "{}: final fenced proof or action closure unavailable",
                    self.name
                ));
            } else {
                state.witness = Some(
                    json!({"session":snapshot.gens().session,"tick":snapshot.tick(),"player_info":snapshot.gens().player_info,"tile":snapshot.tile()}),
                );
            }
        }
        Ok(())
    }

    /// Request the owned Stop of the expected execution and record its ticket.
    pub(super) fn begin_stop(
        &self,
        run: &Run,
        state: &mut State,
        owner: &mut SlotScript,
        subject: script::slot::SlotExecutionRef,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        let result = owner.stop_expected_execution(
            &subject,
            script::slot::StopAuthorization {
                plan_id: run.id,
                step_ordinal: 1,
                stop_ordinal: 1,
            },
        );
        match result {
            Ok(ticket) => {
                state.retirement = Some(ticket);
                crate::play_scripts::retire_script_run_status(inputs.statuses, &self.account);
                Ok(())
            }
            Err(err) => {
                self.finish_receipt(state, false, "unresolved_subject");
                Err(format!("owned expected-subject Stop: {err:?}"))
            }
        }
    }

    /// Drive the terminal shot of a clean retirement. True once it is complete.
    pub(super) fn terminal_shot_done(
        &self,
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
    ) -> Result<bool, String> {
        let Some(label) = &run.plan.scenario.terminal_shot else {
            return Ok(true);
        };
        if !state.terminal_shot_written && !run.plan.scenario.write_images {
            state.record(json!({"terminal_shot":label,"omitted":"functional visual profile, headless caller"}))?;
            state.terminal_shot_written = true;
        }
        if state.terminal_shot_written {
            return Ok(true);
        }
        if self.shot.lock().is_none() {
            self.request_shot(run, snapshot, None, label.clone(), ShotOptions::default())?;
        }
        self.observe_shot(state, snapshot)
    }

    /// Request the terminal logout, or observe the owned disconnect of one already sent.
    pub(super) fn finish_logout(
        &self,
        state: &mut State,
        client: &Client,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        if !state.logout {
            self.finish_receipt(state, true, "not_requested");
            return Ok(());
        }
        if let Some((started, intent, session)) = state.logout_started {
            if !client.ingame && client.stream.is_none() {
                if !inputs.arm.confirms_file_logout(intent, session) {
                    self.finish_receipt(state, false, "unattributed_disconnect");
                    return Err("terminal disconnect does not match the owned logout send and server response".into());
                }
                state.record(json!({"logout_intent":intent.get(),"logout_session":format!("{session:?}"),"server_logout":true}))?;
                self.finish_receipt(state, true, "detached");
            } else if started.elapsed() >= LOGOUT_CAP {
                self.finish_receipt(state, false, "logout_expired");
                return Err("terminal logout exceeded its observation cap".into());
            }
            return Ok(());
        }
        let session = inputs
            .arm
            .session_key()
            .ok_or("terminal logout has no current host session")?;
        let intent = inputs
            .arm
            .post_intent(api::lifecycle::Intent::Logout)
            .ok_or("terminal logout intent refused")?;
        state.logout_started = Some((Instant::now(), intent.generation(), session));
        Ok(())
    }

    /// Retire the bound execution: join or stop it, then verify its terminal evidence.
    pub(super) fn retire(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        slot: Option<&mut SlotScript>,
        inputs: &OwnerInputs<'_>,
    ) -> Result<(), String> {
        let Some(subject) = state.subject else {
            return self.retire_unstarted(run, state);
        };
        let owner = slot.ok_or("retirement slot unavailable")?;
        let current = owner.surface_execution_observation();
        if run.failure.get().is_some()
            && state.retirement.is_none()
            && current.state == RunState::Idle
            && current.execution.is_none()
            && current.slot_incarnation == subject.slot_incarnation
            && current.start_serial == subject.start_serial
        {
            return self.retire_failed_unexecuted(state, subject, &current);
        }
        if state.retirement.is_none() {
            self.prepare_stop(run, state, client, snapshot, inputs)?;
            self.begin_stop(run, state, owner, subject, inputs)?;
        }
        let ticket = state
            .retirement
            .as_ref()
            .expect("retirement assigned above");
        let current = owner.surface_execution_observation();
        if current.state == RunState::Stopping
            && current.execution.as_ref() == Some(&ticket.execution)
            && current.retirement_ticket.as_ref() == Some(ticket)
        {
            return Ok(());
        }
        self.verify_retirement(run, state, &current)?;
        if run.failure.get().is_none() && !self.terminal_shot_done(run, state, snapshot)? {
            return Ok(());
        }
        self.finish_logout(state, client, inputs)
    }

    /// Check the retired execution against its ticket, its closed end and the expected cause.
    fn verify_retirement(
        &self,
        run: &Run,
        state: &State,
        current: &script::slot::SlotExecutionObservation,
    ) -> Result<(), String> {
        let ticket = state
            .retirement
            .as_ref()
            .expect("retirement assigned above");
        let expected_cause = if self.dock.is_finished() {
            ExtensionEndCause::Completed
        } else {
            ExtensionEndCause::Stopped
        };
        let end = current.extension_end.as_ref().filter(|end| {
            Some(end.binding) == state.binding
                && end.vm_dropped
                && self.dock.end().as_ref() == Some(*end)
        });
        if !ticket.matches_idle(current) || end.is_none() {
            self.finish_receipt(state, false, "wrong_stop_frontier_or_fault");
            return Err(
                "retired execution does not match its expected closed end and idle frontier".into(),
            );
        }
        if run.failure.get().is_none()
            && !end.is_some_and(|end| end.is_clean_end(end.binding, expected_cause))
        {
            run.fail(format!(
                "{}: retired execution has an unexpected cause or fault",
                self.name
            ));
        }
        self.stopped.store(true, Ordering::Release);
        Ok(())
    }
}
