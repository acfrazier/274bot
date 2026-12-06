//! Native settings preparations: the bounded queue of accepted saves
//! waiting on the shared worker, and the drain that commits each prepared
//! bag into the vault and submits its durable write.

use super::*;
use crate::operations::{ActionKind, Outcome};
use crate::scripts::SettingsResult;
use vault::VaultChange;

impl<Io> OperatorSession<Io> {
    pub(in crate::session) fn queue_native_settings(
        &mut self,
        profile: Profile,
        mirror: ArmMirror,
        label: &'static str,
        id: script::CompiledId,
        bag: Arc<SettingsBag>,
        renamed_from: Option<&str>,
    ) -> Result<OperationId, String> {
        let source = renamed_from.unwrap_or(&profile.username);
        if self.vault_profile_missing(source) {
            return Err(format!("{label}: profile unavailable: {source}"));
        }
        let card = script::compiled_identity_key(id);
        let assign = matches!(
            &mirror.0,
            ArmMirrorKind::NativeSettings { assign: true, .. }
        );
        let assignment_intent = self.copy_assignment_intent(assign, source, &card, &profile);
        if self.preparations.len() >= MAX_PENDING_NATIVE_SETTINGS {
            return Err(format!("{label}: too many pending native settings saves"));
        }
        let Some(play) = self.play.as_ref() else {
            return Err(format!("{label}: no play"));
        };
        let op = self.operations.open(ActionKind::SaveProfile);
        let revision =
            op.0.max(play.script_native_settings_revision(source).unwrap_or(1))
                .checked_add(1)
                .ok_or("settings revision exhausted")?;
        let (worker, waiting) = match play.script_prepare_config(id, revision, Arc::clone(&bag)) {
            Ok(worker) => (Some(worker), None),
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => (None, Some((id, revision, bag))),
            Err(error) => {
                let error = error.to_string();
                self.refuse_preparation(op, &profile.username, &error);
                return Err(error);
            }
        };
        if assign && assignment_intent.is_some() {
            self.clear_assignment_intents(source);
        }
        self.operations.set(op, &profile.username, Outcome::PENDING);
        let copy_start_hold = self.adopt_copy_hold(source, &profile.username, card, op);
        self.preparations.insert(
            op,
            PendingPreparation {
                profile,
                assignment_intent,
                renamed_from: renamed_from.map(str::to_owned),
                mirror,
                label,
                worker,
                waiting,
                failure: None,
                #[cfg(test)]
                publication_gate: None,
                copy_start_hold,
            },
        );
        Ok(op)
    }

    /// Record a preparation the shared worker refused outright.
    fn refuse_preparation(&mut self, op: OperationId, name: &str, error: &str) {
        self.operations
            .set(op, name, Outcome::failed(error.to_owned()));
    }

    pub(in crate::session) fn take_preparations(&mut self, wait: bool) {
        if self.preparations.is_empty() {
            return;
        }
        loop {
            if self.preparations.is_empty() {
                return;
            }
            self.admit_waiting_preparations();
            let now = Instant::now();
            let mut ready = self.ready_preparations(now, wait);
            ready.sort_unstable();
            let nothing_ready = ready.is_empty();
            for op in ready {
                self.settle_preparation(op, now);
            }
            if !wait {
                return;
            }
            // Synchronous flushes wait on the receipt, never fail on temporary
            // WorkAdmission fullness. Frame polling above never parks the UI.
            if nothing_ready {
                std::thread::park_timeout(Duration::from_millis(5));
            }
        }
    }

    /// Whether the vault holds no row for `source`.
    fn vault_profile_missing(&self, source: &str) -> bool {
        self.vault
            .as_ref()
            .and_then(|vault| vault.get(source))
            .is_none()
    }

    /// The assignment this copy carries: the staged baseline an assigning
    /// copy diffs, else the same-card copy's inherited intent.
    fn copy_assignment_intent(
        &self,
        assign: bool,
        source: &str,
        card: &str,
        profile: &Profile,
    ) -> Option<AssignmentIntent> {
        if assign {
            return self.staged_assignment_intent(source, profile);
        }
        // Settings-only edits carry the same-card copy's original baseline,
        // never the assignment inherited from another card's projection.
        self.native_edits
            .get(&(source.to_owned(), card.to_owned()))
            .and_then(|prior_op| self.preparations.get(prior_op))
            .and_then(|pending| pending.assignment_intent.clone())
    }

    /// The baseline this copy would move, when it moves the assignment.
    fn staged_assignment_intent(
        &self,
        source: &str,
        profile: &Profile,
    ) -> Option<AssignmentIntent> {
        self.vault
            .as_ref()
            .and_then(|vault| vault.get(source))
            .filter(|base| base.settings.script_assignment != profile.settings.script_assignment)
            .map(|base| AssignmentIntent {
                previous: base.settings.script_assignment.clone(),
                next: profile.settings.script_assignment.clone(),
            })
    }

    /// Last accepted copy wins even when it finishes before an older
    /// card's preparation. Older settings may still be saved.
    fn clear_assignment_intents(&mut self, source: &str) {
        for pending in self.preparations.values_mut() {
            if pending
                .renamed_from
                .as_deref()
                .unwrap_or(&pending.profile.username)
                == source
            {
                pending.assignment_intent = None;
            }
        }
    }

    /// Supersession must not admit a queued Start on the pre-copy bag.
    /// Move the accepted copy's token, deadline and cancellation together;
    /// replacing its draft does not restart the bounded wait.
    fn adopt_copy_hold(
        &mut self,
        source: &str,
        name: &str,
        card: String,
        op: OperationId,
    ) -> Option<NativeCopyHold> {
        let hold = self
            .native_edits
            .insert((source.to_owned(), card.clone()), op)
            .and_then(|prior_op| self.preparations.get_mut(&prior_op))
            .and_then(|prior| prior.copy_start_hold.take());
        self.native_edits.insert((name.to_owned(), card), op);
        hold
    }

    /// Retry every admission a full WorkAdmission refused.
    fn admit_waiting_preparations(&mut self) {
        for pending in self.preparations.values_mut() {
            let Some((id, revision, bag)) = pending.waiting.as_ref() else {
                continue;
            };
            let Some(play) = self.play.as_ref() else {
                pending.failure = Some("no play".into());
                pending.waiting = None;
                continue;
            };
            match play.script_prepare_config(*id, *revision, Arc::clone(bag)) {
                Ok(worker) => {
                    pending.worker = Some(worker);
                    pending.waiting = None;
                }
                Err(script::preparation::PreparationError::Refused(
                    api::work::SubmissionRefusal::Full,
                )) => {}
                Err(error) => {
                    pending.failure = Some(error.to_string());
                    pending.waiting = None;
                }
            }
        }
    }

    /// The operations ready to settle: finished, admitted, or holding a copy
    /// whose bounded wait ended.
    fn ready_preparations(&self, now: Instant, wait: bool) -> Vec<OperationId> {
        self.preparations
            .iter()
            .filter(|(_, pending)| self.preparation_is_ready(pending, now, wait))
            .map(|(op, _)| *op)
            .collect()
    }

    /// Whether one preparation may settle now.
    fn preparation_is_ready(&self, pending: &PendingPreparation, now: Instant, wait: bool) -> bool {
        #[cfg(test)]
        let gated = pending
            .publication_gate
            .as_ref()
            .is_some_and(|gate| !gate.load(Ordering::Acquire));
        #[cfg(not(test))]
        let gated = false;
        if !gated && (pending.is_finished() || (wait && pending.worker.is_some())) {
            return true;
        }
        self.copy_hold_ended(pending, now)
    }

    /// Whether the copy's wait ended, was cancelled, or lost its bot or vault.
    fn copy_hold_ended(&self, pending: &PendingPreparation, now: Instant) -> bool {
        let Some(hold) = pending.copy_start_hold.as_ref() else {
            return false;
        };
        now >= hold.deadline
            || hold.cancellation.is_cancelled()
            || !hold.target_available(self.play.is_some(), self.vault.as_ref(), self.members())
    }

    /// Settle one ready preparation: its outcome, its vault row and its write.
    fn settle_preparation(&mut self, op: OperationId, now: Instant) {
        let mut pending = self.preparations.remove(&op).expect("ready preparation");
        let name = pending.profile.username.clone();
        let worker = pending.worker.take();
        let identity = worker.as_ref().map(PreparedTask::identity);
        let source = pending.renamed_from.as_deref().unwrap_or(&name).to_owned();
        let result = self.preparation_result(&mut pending, worker, now);
        let card = pending
            .mirror
            .native_identity()
            .expect("native draft identity");
        if !self.preparation_is_current(&name, &source, &card, op, &pending) && result.is_ok() {
            // Invalid drafts remain failed even if an unrelated durable write
            // overtook them. They were never eligible for persistence.
            self.operations.set(op, &name, Outcome::CANCELLED);
            if pending.mirror.is_native_settings() {
                self.settings_writes.push(SettingsWrite {
                    op,
                    profile: name.clone(),
                    result: SettingsResult::SUPERSEDED,
                });
            }
            return;
        }
        let Some(config) = self.committed_preparation(result, identity, op, &name, &pending) else {
            return;
        };
        self.submit_prepared_write(op, pending, config, &source, &card);
    }

    /// The copy hold's verdict on a ready preparation: why it may not
    /// persist, or its joined bag.
    fn preparation_result(
        &self,
        pending: &mut PendingPreparation,
        worker: Option<NativePreparation>,
        now: Instant,
    ) -> Result<host_play::PreparedScriptConfig, String> {
        if pending
            .copy_start_hold
            .as_ref()
            .is_some_and(|hold| now >= hold.deadline)
            && !worker.as_ref().is_some_and(PreparedTask::is_finished)
        {
            // Abandon the exact job; its worker and charge remain in
            // custody until the shared WorkAdmission worker returns.
            // Its late result cannot be persisted after this failed copy.
            return Err("settings copy timed out during native preparation".to_string());
        }
        if pending
            .copy_start_hold
            .as_ref()
            .is_some_and(|hold| hold.cancellation.is_cancelled())
        {
            return Err("settings copy cancelled".to_string());
        }
        if self.copy_hold_unavailable(pending) {
            return Err("settings copy cancelled: bot or vault unavailable".to_string());
        }
        if let Some(error) = pending.failure.take() {
            return Err(error);
        }
        preparation_failure(
            worker
                .expect("ready native preparation has a worker")
                .join(),
        )
    }

    /// Whether the copy's bot or vault is gone.
    fn copy_hold_unavailable(&self, pending: &PendingPreparation) -> bool {
        pending.copy_start_hold.as_ref().is_some_and(|hold| {
            !hold.target_available(self.play.is_some(), self.vault.as_ref(), self.members())
        })
    }

    /// Whether this draft is still the card's current edit and the staged
    /// vault still holds its source row.
    fn preparation_is_current(
        &self,
        name: &str,
        source: &str,
        card: &str,
        op: OperationId,
        pending: &PendingPreparation,
    ) -> bool {
        self.native_edit_current(name, card, op)
            && self.native_edit_current(source, card, op)
            && self.vault.as_ref().is_some_and(|vault| {
                vault.get(source).is_some()
                    && (pending.renamed_from.is_none() || vault.get(name).is_none())
            })
    }

    /// Commit the joined bag, or record the failure and say `None`.
    fn committed_preparation(
        &mut self,
        result: Result<host_play::PreparedScriptConfig, String>,
        identity: Option<api::identity::WorkIdentity>,
        op: OperationId,
        name: &str,
        pending: &PendingPreparation,
    ) -> Option<Arc<PreparedConfig>> {
        match result.and_then(|config| {
            commit_prepared(
                config,
                identity.expect("successful native preparation had an identity"),
            )
        }) {
            Ok(config) => Some(config),
            Err(error) => {
                self.operations
                    .set(op, name, Outcome::failed(error.clone()));
                self.write_failures
                    .push(crate::profile_saves::WriteFailure::new(
                        op,
                        name.to_owned(),
                        pending.label,
                        error.clone(),
                    ));
                if pending.mirror.is_native_settings() {
                    self.settings_writes.push(SettingsWrite {
                        op,
                        profile: name.to_owned(),
                        result: SettingsResult::failed(error),
                    });
                }
                None
            }
        }
    }

    /// Stage and submit the prepared copy's durable write.
    fn submit_prepared_write(
        &mut self,
        op: OperationId,
        mut pending: PendingPreparation,
        config: Arc<PreparedConfig>,
        source: &str,
        card: &str,
    ) {
        let assignment_action = if pending.assignment_intent.is_some() {
            "native sync assignment"
        } else {
            "native parameters"
        };
        // Preparation owns this card's entry, not a snapshot of the whole
        // profile. Preserve unrelated writes that landed while it ran.
        if let Some(mut latest) = self
            .vault
            .as_ref()
            .and_then(|vault| vault.get(source))
            .cloned()
        {
            rebase_prepared_profile(&mut pending, &mut latest, card);
            latest.username.clone_from(&pending.profile.username);
            pending.profile = latest;
        }
        self.ensure_writer();
        self.hold_durable(&pending.profile.username);
        api::hostlog::register_secret(&pending.profile.password);
        let mut changes = vec![VaultChange::Upsert(pending.profile.clone())];
        if let Some(old) = pending.renamed_from {
            self.hold_durable(&old);
            self.cancel_profile_start(&old);
            if let Some(vault) = self.vault_for_write() {
                vault.stage_remove(&old);
            }
            changes.push(VaultChange::Remove(old));
        }
        if let Some(vault) = self.vault_for_write() {
            vault.stage_upsert(pending.profile);
        }
        self.submit_write_at(
            op,
            changes,
            pending.mirror.prepared(config),
            pending.label,
            assignment_action,
        );
        if let Some(write) = self.writes.get_mut(&op) {
            write.copy_start_hold = pending.copy_start_hold;
        }
    }
}

/// Carry this draft's card entry and assignment onto the durable row.
fn rebase_prepared_profile(pending: &mut PendingPreparation, latest: &mut Profile, card: &str) {
    if let Some(entry) = pending.profile.settings.script_settings.remove(card) {
        latest
            .settings
            .script_settings
            .insert(card.to_owned(), entry);
    } else {
        latest.settings.script_settings.remove(card);
    }
    if let Some(assignment) = pending.assignment_intent.take() {
        if latest.settings.script_assignment == assignment.previous {
            latest.settings.script_assignment = assignment.next;
        }
    }
}
