//! Settlement of durable profile writes: each write's mirror onto the
//! running slot and the delivery of a saved script bag to its run.

use super::*;

impl<Io> OperatorSession<Io> {
    pub(super) fn take_writes(&mut self) {
        let mut settled = false;
        while let Some(written) = self.writer.as_mut().and_then(ProfileWriter::try_take) {
            self.settle_write(written);
            settled = true;
        }
        if settled {
            self.reconcile_after_writes();
        }
        self.release_abandoned_copy_writes();
    }

    pub(super) fn settle_write(&mut self, written: Written) {
        let script_settings_log = self.script_settings_logs.remove(&written.op);
        let Some(mut pending) = self.writes.remove(&written.op) else {
            return;
        };
        let audit_before = written.audit_before;
        let profile_name = pending.member.as_str();
        let committed_profile = written
            .durable
            .iter()
            .find(|(name, _)| name == profile_name)
            .and_then(|(_, profile)| profile.as_ref());
        let own_setting = written.superseded
            && self.keeps_own_setting(profile_name, &pending.mirror, &written.later);
        let settles_successfully = written.result.is_ok()
            && !pending.copy_abandoned
            && (!written.superseded || own_setting);
        // Audit lines use the writer's pre-commit value and the committed row.
        let setting_log = if settles_successfully {
            script_settings_log.and_then(|audit| {
                committed_profile
                    .map(|after| audit.details(audit_before.as_deref(), &after.settings))
            })
        } else {
            None
        };
        let survival_transition = if settles_successfully {
            match (
                &pending.mirror.0,
                audit_before.as_deref(),
                committed_profile,
            ) {
                (
                    ArmMirrorKind::Survival { .. },
                    Some(ProfileAuditBefore::SurvivalCurePoison(old)),
                    Some(after),
                ) => {
                    let old = crate::CurePoison::from_vault(*old);
                    let new = crate::CurePoison::from_vault(after.settings.survival.cure_poison);
                    (old != new).then_some((old, new))
                }
                _ => None,
            }
        } else {
            None
        };

        // Profiles whose newest queued write this is: only those may be put
        // back on failure, so an older failure cannot undo a newer edit.
        let mut newest = Vec::new();
        let mut committed = None;
        for (name, durable) in written.durable {
            if name == pending.member {
                committed.clone_from(&durable);
            }
            if self.latest_write.get(&name) == Some(&written.op) {
                self.latest_write.remove(&name);
                self.durable.remove(&name);
                newest.push((name, durable));
            } else if let Some(held) = self.durable.get_mut(&name) {
                // A newer write is still queued: track what is durable now.
                held.clone_from(&durable);
            }
        }
        if pending.copy_abandoned {
            // The copy wait already failed. Still reconcile a late writer's
            // durable result, but do not deliver or announce a second result.
            if written.result.is_err() {
                if let Some(vault) = self.vault_for_write() {
                    for (name, durable) in newest {
                        vault.restore(&name, durable);
                    }
                }
            }
            return;
        }
        let member = pending.member;
        let script_assignment = matches!(&pending.mirror.0, ArmMirrorKind::ScriptAssignment);
        let script_settings = matches!(
            &pending.mirror.0,
            ArmMirrorKind::ScriptSettings { .. } | ArmMirrorKind::NativeSettings { .. }
        );

        // Form saves use this operation's commit result, even when a later
        // write in the same commit also updates the profile.

        let tracked = self.saves.tracks(written.op);
        let durable_row = committed.is_some();
        let commit_error = written.result.as_ref().err().filter(|_| tracked).cloned();
        let result = match written.result {
            Ok(()) if !written.superseded || own_setting => {
                self.operations.set(written.op, &member, Outcome::COMPLETED);
                if script_settings {
                    if let Some(details) = setting_log.as_deref() {
                        crate::log::global().slot_line(
                            &member,
                            Source::Script,
                            Level::Info,
                            &format!(
                                "saved script settings; profile {member}; {details}; op#{}",
                                written.op.0
                            ),
                        );
                    }
                }
                if let Some((old, new)) = survival_transition {
                    crate::log::global().slot_line(
                        &member,
                        Source::Host,
                        Level::Info,
                        &format!(
                            "survival cure_poison {} -> {}; profile {member}; action survival; op#{}",
                            old.key(),
                            new.key(),
                            written.op.0
                        ),
                    );
                }

                if tracked {
                    let saved = if durable_row {
                        SaveResult::SAVED
                    } else {
                        SaveResult::GONE
                    };
                    self.saves.settle(written.op, saved);
                }
                if matches!(
                    &pending.mirror.0,
                    ArmMirrorKind::Remember(Some(live)) if live.run.is_some()
                ) {
                    let ArmMirrorKind::Remember(Some(live)) =
                        std::mem::replace(&mut pending.mirror, ArmMirror::none()).0
                    else {
                        unreachable!("Remember(Some) with a run was matched above");
                    };
                    if let Some(play) = self.play.as_mut() {
                        if let Some(profile) = committed {
                            play.remember_profile(profile);
                        }
                    }
                    self.queue_native_delivery(written.op, member, live);
                    return;
                }
                // Operation IDs order profile saves across commits, not just
                // within a writer batch. A late memory completion must never
                // re-arm a mode the operator has since cancelled.
                let delivery = if matches!(&pending.mirror.0, ArmMirrorKind::Memory(_))
                    && !newest.iter().any(|(name, _)| *name == member)
                {
                    LiveDelivery::NOT_RUNNING
                } else {
                    self.apply_mirror(&member, pending.mirror, committed)
                };
                SettingsResult::saved(delivery)
            }
            Err(error) if !written.superseded => {
                // A failed memory toggle put the arm ahead of the restored
                // durable row: pull it back so the next handshake sends the
                // restored value, never the refused one.
                let reset_lowmem = match &pending.mirror.0 {
                    ArmMirrorKind::Memory(_) => newest
                        .iter()
                        .find(|(name, _)| *name == member)
                        .and_then(|(_, durable)| durable.as_ref())
                        .map(|profile| profile.settings.lowmem),
                    _ => None,
                };
                if let Some(vault) = self.vault_for_write() {
                    for (name, durable) in newest {
                        vault.restore(&name, durable);
                    }
                }
                if let Some(lowmem) = reset_lowmem {
                    if let Some(play) = self.play.as_mut() {
                        if let Some(arm) = play.arm(&member) {
                            arm.set_lowmem_handshake(lowmem);
                        }
                    }
                    if let Some(spawn) = self.deferred.get_mut(&member) {
                        spawn.profile.settings.lowmem = lowmem;
                        if let Some(arm) = spawn.arm.as_ref() {
                            arm.set_lowmem_handshake(lowmem);
                        }
                    }
                }
                let failure =
                    WriteFailure::new(written.op, member.clone(), pending.label, error.clone());
                if tracked {
                    self.saves
                        .settle(written.op, SaveResult::failed(failure.duplicate()));
                }
                self.write_failures.push(failure);
                self.operations
                    .set(written.op, &member, Outcome::failed(error.clone()));
                SettingsResult::failed(error)
            }
            _ => {
                self.operations.set(written.op, &member, Outcome::CANCELLED);
                if tracked {
                    // Reported once, through the write that owns the row.
                    let result = match commit_error {
                        Some(error) => SaveResult::failed(WriteFailure::new(
                            written.op,
                            member.clone(),
                            pending.label,
                            error,
                        )),
                        None if durable_row => SaveResult::SAVED,
                        None => SaveResult::GONE,
                    };
                    self.saves.settle(written.op, result);
                }
                SettingsResult::SUPERSEDED
            }
        };
        if script_assignment {
            self.script_assignment_writes
                .push_back(ScriptAssignmentWrite {
                    op: written.op,
                    result,
                });
        } else if script_settings {
            self.settings_writes
                .push(SettingsWrite::new(written.op, member, result));
        }
    }

    /// Whether a superseded write still settles on its own: it carries a
    /// setting (a live effect or a card's parameters) that no later write
    /// of `member` in its commit (`later`) replaces.
    pub(super) fn keeps_own_setting(
        &self,
        member: &str,
        mirror: &ArmMirror,
        later: &[OperationId],
    ) -> bool {
        !matches!(&mirror.0, ArmMirrorKind::None)
            && !later
                .iter()
                .filter_map(|op| self.writes.get(op))
                .any(|next| next.member == member && next.mirror.replaces(mirror))
    }

    /// Apply a durable write's live effect. Returns what a script-parameter
    /// push did (`NotRunning` for every other mirror).
    pub(super) fn apply_mirror(
        &mut self,
        name: &str,
        mirror: ArmMirror,
        committed: Option<Profile>,
    ) -> LiveDelivery {
        let Some(play) = self.play.as_mut() else {
            return LiveDelivery::NOT_RUNNING;
        };
        match mirror.0 {
            ArmMirrorKind::None => {}
            ArmMirrorKind::ScriptAssignment => {}
            ArmMirrorKind::AutoLogin(on) => {
                if let Some(arm) = play.arm(name) {
                    arm.set_auto_login(on);
                }
                play.wake(name);
            }
            ArmMirrorKind::Guardian {
                random_events,
                lamp_skill,
                lamp_auto,
            } => {
                if let Some(arm) = play.arm(name) {
                    arm.random_events.store(random_events, Ordering::Relaxed);
                    arm.lamp_auto.store(lamp_auto, Ordering::Relaxed);
                    *arm.lamp_skill.lock().expect("lock poisoned") = lamp_skill;
                }
            }
            ArmMirrorKind::RandomEventPolicy { event, policy } => {
                if let Some(arm) = play.arm(name) {
                    arm.random_event_policies
                        .lock()
                        .expect("lock poisoned")
                        .insert(event, policy);
                }
            }
            ArmMirrorKind::Survival { new } => {
                if let Some(arm) = play.arm(name) {
                    arm.set_cure_poison(new.to_vault());
                }
            }
            ArmMirrorKind::Memory(lowmem) => {
                // Re-affirm the toggle the command already armed: the
                // durable row and the handshake channel agree again.
                if let Some(arm) = play.arm(name) {
                    arm.set_lowmem_handshake(lowmem);
                }
            }
            ArmMirrorKind::Remember(live) => {
                // The committed row, not the staged vault (a newer edit may
                // be queued behind this one).
                if let Some(profile) = committed {
                    play.remember_profile(profile);
                }
                return deliver_settings(play, name, live);
            }
            ArmMirrorKind::ScriptSettings { live, .. } => {
                return deliver_settings(play, name, live)
            }
            ArmMirrorKind::NativeSettings { .. } => {
                return LiveDelivery::rejected("native settings were not prepared")
            }
        }
        LiveDelivery::NOT_RUNNING
    }
}

/// Post a durable bag to the run it was edited for. A different identity
/// or generation means the run it targeted is gone: that run is never
/// posted to (a replacement Start already read the saved bag).
pub(super) fn deliver_settings(
    play: &Play,
    name: &str,
    live: Option<LiveSettings>,
) -> LiveDelivery {
    let Some(live) = live else {
        return LiveDelivery::NOT_RUNNING;
    };
    let same_run = play.script_source_identity(name).as_deref() == Some(live.identity.as_str())
        && play.script_runtime_generation(name) == Some(live.generation);
    if !same_run {
        return LiveDelivery::STALE;
    }
    if let Some(target) = live.run {
        let Some(config) = live.prepared else {
            return LiveDelivery::rejected("native settings were not prepared");
        };
        return match play.script_configure_compiled(name, config, target) {
            script::CompiledDelivery::Applied => LiveDelivery::APPLIED,
            script::CompiledDelivery::PendingBoundary => LiveDelivery::PENDING_BOUNDARY,
            script::CompiledDelivery::RestartRequired => LiveDelivery::RESTART_REQUIRED,
            script::CompiledDelivery::Unchanged => LiveDelivery::UNCHANGED,
            script::CompiledDelivery::Stale => LiveDelivery::STALE,
            script::CompiledDelivery::NotRunning => LiveDelivery::NOT_RUNNING,
            script::CompiledDelivery::Rejected(error) => LiveDelivery::rejected(format!(
                "{}: {} ({})",
                error.field, error.message, error.code
            )),
        };
    }
    if play.script_post_settings_fenced(name, &live.bag, &live.identity, live.generation) {
        return LiveDelivery::DELIVERED;
    }
    match play.script_state(name) {
        script::RunState::Idle | script::RunState::Error => LiveDelivery::NOT_RUNNING,
        _ => LiveDelivery::UNCHANGED,
    }
}
