//! Settlement of durable profile writes: each write's mirror onto the
//! running slot and the delivery of a saved script bag to its run.

use super::*;
use crate::operations::Outcome;
use crate::profile_saves::SaveResult;
use crate::profiles::{ProfileAuditBefore, Written};
use crate::scripts::{LiveDelivery, LiveSettings, SettingsResult};
use api::hostlog::{Level, Source};
use std::sync::atomic::Ordering;

/// One durable write on its way to settlement: the writer's report plus
/// the session state the report settles against.
struct WriteSettlement<'a> {
    pending: &'a mut PendingWrite,
    member: String,
    op: OperationId,
    result: Result<(), String>,
    superseded: bool,
    later: Vec<OperationId>,
    audit_before: Option<Arc<ProfileAuditBefore>>,
    script_settings_log: Option<ScriptSettingsLog>,
    committed: Option<Profile>,
    newest: Vec<(String, Option<Profile>)>,
}

/// The facts a write's terminal result match reads, computed once.
struct WriteFacts {
    /// Whether a later write replaced this one.
    superseded: bool,
    /// Whether a superseded write still settles with its own settings.
    own_setting: bool,
    /// The audit line of a successfully settled script-settings save.
    setting_log: Option<String>,
    /// The cure-poison flip a survival write audited, when it changed.
    survival_transition: Option<(crate::CurePoison, crate::CurePoison)>,
    /// Whether the save book tracks this operation.
    tracked: bool,
    /// Whether a durable row was committed.
    durable_row: bool,
    /// The commit error, when the save book tracks it.
    commit_error: Option<String>,
}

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
        let Written {
            op,
            result,
            superseded,
            later,
            durable,
            audit_before,
        } = written;
        let member = pending.member.clone();
        let (newest, committed) = self.settle_durable_rows(op, durable, &member);
        if pending.copy_abandoned {
            // The copy wait already failed. Still reconcile a late writer's
            // durable result, but do not deliver or announce a second result.
            if result.is_err() {
                if let Some(vault) = self.vault_for_write() {
                    for (name, durable) in newest {
                        vault.restore(&name, durable);
                    }
                }
            }
            return;
        }
        let report = write_report(&pending);
        let mut settlement = WriteSettlement {
            pending: &mut pending,
            member,
            op,
            result,
            superseded,
            later,
            audit_before,
            script_settings_log,
            committed,
            newest,
        };
        let settings = self.settle_write_result(&mut settlement);
        // The Remember row with a run takes its own delivery path and
        // never reports through the settings queues.
        if let Some(settings) = settings {
            self.record_settled_write(&mut settlement, report, settings);
        }
    }

    /// Track the newest queued write per profile and collect the durable
    /// rows this write owns: the member's committed row plus every profile
    /// whose newest queued write is this one.
    fn settle_durable_rows(
        &mut self,
        op: OperationId,
        durable: Vec<(String, Option<Profile>)>,
        member: &str,
    ) -> (Vec<(String, Option<Profile>)>, Option<Profile>) {
        // Profiles whose newest queued write this is: only those may be put
        // back on failure, so an older failure cannot undo a newer edit.
        let mut newest = Vec::new();
        let mut committed = None;
        for (name, durable) in durable {
            if name == member {
                committed.clone_from(&durable);
            }
            if self.latest_write.get(&name) == Some(&op) {
                self.latest_write.remove(&name);
                self.durable.remove(&name);
                newest.push((name, durable));
            } else if let Some(held) = self.durable.get_mut(&name) {
                // A newer write is still queued: track what is durable now.
                held.clone_from(&durable);
            }
        }
        (newest, committed)
    }

    /// The write's terminal result, or `None` when the Remember row took
    /// its own delivery path.
    fn settle_write_result(
        &mut self,
        settlement: &mut WriteSettlement<'_>,
    ) -> Option<SettingsResult> {
        let facts = self.write_facts(settlement);
        let settings = if settlement.result.is_ok() && (!facts.superseded || facts.own_setting) {
            self.settle_write_success(
                settlement,
                facts.setting_log.as_deref(),
                facts.survival_transition,
            )
        } else if settlement.result.is_err() && !facts.superseded {
            let error = settlement
                .result
                .as_ref()
                .err()
                .cloned()
                .expect("Err result in failure branch");
            Some(self.settle_write_failure(settlement, error))
        } else {
            self.settle_superseded_write(settlement, facts)
        };
        settings
    }

    /// The facts the terminal result computes, computed once: the audit
    /// lines, the save book's view, and the supersession flags.
    fn write_facts(&mut self, settlement: &mut WriteSettlement<'_>) -> WriteFacts {
        let own_setting = settlement.superseded
            && self.keeps_own_setting(
                &settlement.member,
                &settlement.pending.mirror,
                &settlement.later,
            );
        let settles_successfully = settlement.result.is_ok()
            && !settlement.pending.copy_abandoned
            && (!settlement.superseded || own_setting);
        // Audit lines use the writer's pre-commit value and the committed row.
        let setting_log = if settles_successfully {
            setting_log_for(
                settlement.script_settings_log.take(),
                settlement.audit_before.as_deref(),
                settlement.committed.as_ref(),
            )
        } else {
            None
        };
        let survival_transition = if settles_successfully {
            survival_transition_for(
                &settlement.pending.mirror.0,
                settlement.audit_before.as_deref(),
                settlement.committed.as_ref(),
            )
        } else {
            None
        };
        // Form saves use this operation's commit result, even when a later
        // write in the same commit also updates the profile.
        let tracked = self.saves.tracks(settlement.op);
        let durable_row = settlement.committed.is_some();
        let commit_error = settlement
            .result
            .as_ref()
            .err()
            .filter(|_| tracked)
            .cloned();
        WriteFacts {
            superseded: settlement.superseded,
            own_setting,
            setting_log,
            survival_transition,
            tracked,
            durable_row,
            commit_error,
        }
    }

    /// A superseded write's terminal: its operation cancels and the save
    /// book settles through the write that owns the row.
    fn settle_superseded_write(
        &mut self,
        settlement: &mut WriteSettlement<'_>,
        facts: WriteFacts,
    ) -> Option<SettingsResult> {
        self.operations
            .set(settlement.op, &settlement.member, Outcome::CANCELLED);
        if facts.tracked {
            // Reported once, through the write that owns the row.
            let result = match facts.commit_error {
                Some(error) => SaveResult::failed(WriteFailure::new(
                    settlement.op,
                    settlement.member.clone(),
                    settlement.pending.label,
                    error,
                )),
                None if facts.durable_row => SaveResult::SAVED,
                None => SaveResult::GONE,
            };
            self.saves.settle(settlement.op, result);
        }
        Some(SettingsResult::SUPERSEDED)
    }

    /// The successful write: its operation terminal, the audit lines, the
    /// save settlement, and the mirror's live effect. `None` when the
    /// Remember row took its own delivery path.
    fn settle_write_success(
        &mut self,
        settlement: &mut WriteSettlement<'_>,
        setting_log: Option<&str>,
        survival_transition: Option<(crate::CurePoison, crate::CurePoison)>,
    ) -> Option<SettingsResult> {
        let tracked = self.saves.tracks(settlement.op);
        let durable_row = settlement.committed.is_some();
        self.operations
            .set(settlement.op, &settlement.member, Outcome::COMPLETED);
        if script_settings_mirror(settlement.pending) {
            if let Some(details) = setting_log {
                crate::log::global().slot_line(
                    &settlement.member,
                    Source::Script,
                    Level::Info,
                    &format!(
                        "saved script settings; profile {}; {details}; op#{}",
                        settlement.member, settlement.op.0
                    ),
                );
            }
        }
        if let Some((old, new)) = survival_transition {
            crate::log::global().slot_line(
                &settlement.member,
                Source::Host,
                Level::Info,
                &format!(
                    "survival cure_poison {} -> {}; profile {}; action survival; op#{}",
                    old.key(),
                    new.key(),
                    settlement.member,
                    settlement.op.0
                ),
            );
        }
        if tracked {
            let saved = if durable_row {
                SaveResult::SAVED
            } else {
                SaveResult::GONE
            };
            self.saves.settle(settlement.op, saved);
        }
        if self.remember_row(settlement) {
            return None;
        }
        // Operation IDs order profile saves across commits, not just
        // within a writer batch. A late memory completion must never
        // re-arm a mode the operator has since cancelled.
        let delivery = if matches!(&settlement.pending.mirror.0, ArmMirrorKind::Memory(_))
            && !settlement
                .newest
                .iter()
                .any(|(name, _)| name == &settlement.member)
        {
            LiveDelivery::NOT_RUNNING
        } else {
            let mirror = std::mem::replace(&mut settlement.pending.mirror, ArmMirror::none());
            self.apply_mirror(&settlement.member, mirror, settlement.committed.take())
        };
        Some(SettingsResult::saved(delivery))
    }

    /// The Remember row's own delivery: remember the committed row and
    /// queue the native delivery. `true` when this row took the path (the
    /// caller then skips the settings queues).
    fn remember_row(&mut self, settlement: &mut WriteSettlement<'_>) -> bool {
        if !matches!(
            &settlement.pending.mirror.0,
            ArmMirrorKind::Remember(Some(live)) if live.run.is_some()
        ) {
            return false;
        }
        let ArmMirrorKind::Remember(Some(live)) =
            std::mem::replace(&mut settlement.pending.mirror, ArmMirror::none()).0
        else {
            unreachable!("Remember(Some) with a run was matched above");
        };
        if let Some(play) = self.play.as_mut() {
            if let Some(profile) = settlement.committed.take() {
                play.remember_profile(profile);
            }
        }
        self.queue_native_delivery(settlement.op, settlement.member.clone(), live);
        true
    }

    /// The failed write's restoration and failure bookkeeping, in order.
    fn settle_write_failure(
        &mut self,
        settlement: &mut WriteSettlement<'_>,
        error: String,
    ) -> SettingsResult {
        let op = settlement.op;
        let tracked = self.saves.tracks(op);
        // A failed memory toggle put the arm ahead of the restored
        // durable row: pull it back so the next handshake sends the
        // restored value, never the refused one.
        let reset_lowmem = match &settlement.pending.mirror.0 {
            ArmMirrorKind::Memory(_) => settlement
                .newest
                .iter()
                .find(|(name, _)| name == &settlement.member)
                .and_then(|(_, durable)| durable.as_ref())
                .map(|profile| profile.settings.lowmem),
            _ => None,
        };
        let newest = std::mem::take(&mut settlement.newest);
        if let Some(vault) = self.vault_for_write() {
            for (name, durable) in newest {
                vault.restore(&name, durable);
            }
        }
        if let Some(lowmem) = reset_lowmem {
            if let Some(play) = self.play.as_mut() {
                if let Some(arm) = play.arm(&settlement.member) {
                    arm.set_lowmem_handshake(lowmem);
                }
            }
            if let Some(spawn) = self.deferred.get_mut(&settlement.member) {
                spawn.profile.settings.lowmem = lowmem;
                if let Some(arm) = spawn.arm.as_ref() {
                    arm.set_lowmem_handshake(lowmem);
                }
            }
        }
        let failure = WriteFailure::new(
            op,
            settlement.member.clone(),
            settlement.pending.label,
            error.clone(),
        );
        if tracked {
            self.saves
                .settle(op, SaveResult::failed(failure.duplicate()));
        }
        self.write_failures.push(failure);
        self.operations
            .set(op, &settlement.member, Outcome::failed(error.clone()));
        SettingsResult::failed(error)
    }

    /// The settled write's report row: the assignment or settings queue
    /// it belongs to, in the writer's order.
    fn record_settled_write(
        &mut self,
        settlement: &mut WriteSettlement<'_>,
        report: WriteReport,
        settings: SettingsResult,
    ) {
        match report {
            WriteReport::Assignment => {
                self.script_assignment_writes
                    .push_back(ScriptAssignmentWrite {
                        op: settlement.op,
                        result: settings,
                    });
            }
            WriteReport::Settings => {
                self.settings_writes.push(SettingsWrite::new(
                    settlement.op,
                    settlement.member.clone(),
                    settings,
                ));
            }
            WriteReport::None => {}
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
            ArmMirrorKind::AutoLogin(on) => mirror_auto_login(play, name, on),
            ArmMirrorKind::Guardian {
                random_events,
                lamp_skill,
                lamp_auto,
            } => mirror_guardian(
                play,
                name,
                GuardianMirrors {
                    random_events,
                    lamp_auto,
                },
                lamp_skill,
            ),
            ArmMirrorKind::RandomEventPolicy { event, policy } => {
                mirror_event_policy(play, name, event, policy)
            }
            ArmMirrorKind::Survival { new } => mirror_survival(play, name, new),
            ArmMirrorKind::Memory(lowmem) => mirror_memory(play, name, lowmem),
            ArmMirrorKind::Remember(live) => {
                return mirror_remember(play, name, committed, live);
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

/// Re-affirm the memory toggle the command already armed: the durable row
/// and the handshake channel agree again.
fn mirror_memory(play: &mut Play, name: &str, lowmem: bool) {
    if let Some(arm) = play.arm(name) {
        arm.set_lowmem_handshake(lowmem);
    }
}

/// The Remember mirror: the committed row, not the staged vault (a newer
/// edit may be queued behind this one), then the bag's delivery.
fn mirror_remember(
    play: &mut Play,
    name: &str,
    committed: Option<Profile>,
    live: Option<LiveSettings>,
) -> LiveDelivery {
    if let Some(profile) = committed {
        play.remember_profile(profile);
    }
    deliver_settings(play, name, live)
}

/// Whether the write mirrors a script assignment.
fn script_assignment_mirror(pending: &PendingWrite) -> bool {
    matches!(&pending.mirror.0, ArmMirrorKind::ScriptAssignment)
}

/// Whether the write mirrors a card's or the native settings' parameters.
fn script_settings_mirror(pending: &PendingWrite) -> bool {
    matches!(
        &pending.mirror.0,
        ArmMirrorKind::ScriptSettings { .. } | ArmMirrorKind::NativeSettings { .. }
    )
}

/// The report queue a settled write belongs to, read before its mirror
/// moves.
enum WriteReport {
    /// A script assignment write reports through the assignment queue.
    Assignment,
    /// A card's or the native settings' write reports through the settings queue.
    Settings,
    /// No report queue.
    None,
}

/// The report queue the write's mirror names, read before settlement moves
/// the mirror.
fn write_report(pending: &PendingWrite) -> WriteReport {
    if script_assignment_mirror(pending) {
        WriteReport::Assignment
    } else if script_settings_mirror(pending) {
        WriteReport::Settings
    } else {
        WriteReport::None
    }
}

/// The audit line of a successfully settled script-settings save.
fn setting_log_for(
    audit: Option<ScriptSettingsLog>,
    before: Option<&ProfileAuditBefore>,
    committed: Option<&Profile>,
) -> Option<String> {
    let audit = audit?;
    let after = committed?;
    Some(audit.details(before, &after.settings))
}

/// The cure-poison flip a survival write audited, when it changed.
fn survival_transition_for(
    mirror: &ArmMirrorKind,
    before: Option<&ProfileAuditBefore>,
    committed: Option<&Profile>,
) -> Option<(crate::CurePoison, crate::CurePoison)> {
    match (mirror, before, committed) {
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
}

/// Apply the auto-login mirror to the running slot.
fn mirror_auto_login(play: &mut Play, name: &str, on: bool) {
    if let Some(arm) = play.arm(name) {
        arm.set_auto_login(on);
    }
    play.wake(name);
}

/// The guardian mirrors, bundled so the helper takes one bool-free shape.
struct GuardianMirrors {
    random_events: bool,
    lamp_auto: bool,
}

/// Apply the guardian mirrors to the running slot.
fn mirror_guardian(play: &mut Play, name: &str, mirrors: GuardianMirrors, lamp_skill: String) {
    if let Some(arm) = play.arm(name) {
        arm.random_events
            .store(mirrors.random_events, Ordering::Relaxed);
        arm.lamp_auto.store(mirrors.lamp_auto, Ordering::Relaxed);
        *arm.lamp_skill.lock().expect("lock poisoned") = lamp_skill;
    }
}

/// Apply the random-event policy mirror to the running slot.
fn mirror_event_policy(
    play: &mut Play,
    name: &str,
    event: String,
    policy: vault::RandomEventPolicy,
) {
    if let Some(arm) = play.arm(name) {
        arm.random_event_policies
            .lock()
            .expect("lock poisoned")
            .insert(event, policy);
    }
}

/// Apply the survival (cure poison) mirror to the running slot.
fn mirror_survival(play: &mut Play, name: &str, new: crate::profile_draft::CurePoison) {
    if let Some(arm) = play.arm(name) {
        arm.set_cure_poison(new.to_vault());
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
        return deliver_prepared(play, name, live, target);
    }
    if play.script_post_settings_fenced(name, &live.bag, &live.identity, live.generation) {
        return LiveDelivery::DELIVERED;
    }
    match play.script_state(name) {
        script::RunState::Idle | script::RunState::Error => LiveDelivery::NOT_RUNNING,
        _ => LiveDelivery::UNCHANGED,
    }
}

/// Deliver a prepared native bag to its compiled target.
fn deliver_prepared(
    play: &Play,
    name: &str,
    live: LiveSettings,
    target: api::selected::RunKey,
) -> LiveDelivery {
    let Some(config) = live.prepared else {
        return LiveDelivery::rejected("native settings were not prepared");
    };
    match play.script_configure_compiled(name, config, target) {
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
    }
}
