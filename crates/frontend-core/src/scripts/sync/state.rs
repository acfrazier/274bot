use std::collections::HashMap;
use std::sync::Arc;

use super::report::SyncReport;
use super::restart::RestartPrompt;
use super::scope::SyncScope;
use super::{LiveDeliveryKind, SettingsWrite};
use crate::operations::{OperationId, Outcome};
use crate::scripts::LiveDelivery;
use crate::session::OperatorSession;
use host_play::Play;

#[derive(Debug, Clone)]
struct RestartBadge {
    selection: script::ScriptSel,
    baseline_active: Option<u64>,
    pending_revision: Option<u64>,
    observed_pending: bool,
    generation: u64,
    dismissed_generation: Option<u64>,
}

impl RestartBadge {
    fn new(selection: script::ScriptSel, baseline_active: Option<u64>) -> Self {
        Self {
            selection,
            baseline_active,
            pending_revision: None,
            observed_pending: false,
            generation: 1,
            dismissed_generation: None,
        }
    }
}

#[derive(Default)]
pub(in crate::scripts) struct SyncState {
    pub(super) prepared: Option<SyncScope>,
    /// Confirmation token; accepted native writes retain it until settlement.
    pub(super) start_hold: Option<Arc<String>>,
    /// The newest applied sync, shown to the operator.
    pub(super) last: Option<SyncReport>,
    /// Older syncs with member writes still in flight. Each settles its own
    /// operation and is dropped then; bounded by the writes in flight.
    pub(super) earlier: Vec<SyncReport>,
    /// The last report settled and its final summary is not shown yet.
    pub(super) announce: bool,
    restart_prompt: Option<RestartPrompt>,
    restart_badges: HashMap<String, RestartBadge>,
    restart_generation: u64,
}

impl SyncState {
    /// A parameter edit on the source changes the bag a prepared sync
    /// would copy: drop it so a stale snapshot is never applied.
    pub(in crate::scripts) fn source_edited(&mut self, profile: &str, card: &str) {
        if self
            .prepared
            .as_ref()
            .is_some_and(|scope| scope.source == profile && scope.card == card)
        {
            self.prepared = None;
            self.start_hold = None;
        }
    }

    /// Fold one settled write into the report it belongs to. Returns the
    /// sync operation and the member outcome to record there.
    pub(in crate::scripts) fn record(
        &mut self,
        write: &SettingsWrite,
    ) -> Option<(OperationId, Outcome)> {
        let mut found = None;
        for (slot, report) in self.earlier.iter().enumerate() {
            if let Some(index) = pending_slot(report, write) {
                found = Some((slot, index));
                break;
            }
        }
        if let Some((slot, index)) = found {
            let report = &mut self.earlier[slot];
            report.pending.swap_remove(index);
            let (settled, prompt, complete) = settle_write(report, write);
            if complete {
                self.earlier.swap_remove(slot);
            }
            if let Some(prompt) = prompt {
                self.queue_restart_prompt(prompt);
            }
            return Some(settled);
        }
        let report = self.last.as_mut()?;
        let index = pending_slot(report, write)?;
        report.pending.swap_remove(index);
        let (settled, prompt, complete) = settle_write(report, write);
        report.refresh();
        if complete {
            self.announce = true;
        }
        if let Some(prompt) = prompt {
            self.queue_restart_prompt(prompt);
        }
        Some(settled)
    }

    pub(in crate::scripts) fn tracks_write(&self, op: OperationId) -> bool {
        self.last
            .iter()
            .chain(self.earlier.iter())
            .any(|report| report_pending(report, op))
    }
    /// Replace the shown report; one still waiting on writes keeps settling
    /// in `earlier`.
    pub(super) fn push(&mut self, report: SyncReport) {
        if let Some(previous) = self.last.replace(report) {
            if !previous.is_settled() {
                self.earlier.push(previous);
            }
        }
    }

    /// The report at `slot`: the older reports first, then the newest.
    pub(super) fn report_mut(&mut self, slot: usize) -> Option<&mut SyncReport> {
        match slot.checked_sub(self.earlier.len()) {
            None => self.earlier.get_mut(slot),
            Some(0) => self.last.as_mut(),
            Some(_) => None,
        }
    }

    /// Retire the reports a queue pump settled (every queued target
    /// skipped or failed and no write pending): an older report is dropped
    /// and the newest announces its summary; each queues its restart
    /// prompt. `last_was_open`: the newest report was unsettled before the
    /// pump.
    pub(super) fn finish_settled_reports(&mut self, last_was_open: bool) {
        let mut index = 0;
        while index < self.earlier.len() {
            if self.earlier[index].is_settled() {
                let report = self.earlier.swap_remove(index);
                if let Some(prompt) = report.restart_prompt() {
                    self.queue_restart_prompt(prompt);
                }
            } else {
                index += 1;
            }
        }
        if last_was_open && self.last.as_ref().is_some_and(SyncReport::is_settled) {
            self.announce = true;
            if let Some(prompt) = self.last.as_ref().and_then(SyncReport::restart_prompt) {
                self.queue_restart_prompt(prompt);
            }
        }
    }

    pub(in crate::scripts) fn take_settled_summary(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.announce) {
            return None;
        }
        self.last
            .as_ref()
            .filter(|report| !report.quiet)
            .map(|report| report.text.clone())
    }

    pub(in crate::scripts) fn pending_restart_prompt(&self) -> Option<&RestartPrompt> {
        self.restart_prompt.as_ref()
    }

    pub(in crate::scripts) fn take_restart_prompt(&mut self) -> Option<RestartPrompt> {
        self.restart_prompt.take()
    }

    pub(in crate::scripts) fn dismiss_restart_prompt(&mut self) {
        let Some(prompt) = self.restart_prompt.take() else {
            return;
        };
        for target in prompt.targets {
            if let Some(badge) = self.restart_badges.get_mut(&target.profile) {
                badge.dismissed_generation = Some(badge.generation);
            }
        }
    }

    pub(in crate::scripts) fn queue_single_restart_prompt(
        &mut self,
        op: OperationId,
        card: super::SettingsCard,
        profile: &str,
    ) {
        if let Some(prompt) =
            RestartPrompt::new(op, card.selection, card.name, vec![profile.to_string()])
        {
            self.queue_restart_prompt(prompt);
        }
    }

    pub(super) fn queue_restart_prompt(&mut self, mut prompt: RestartPrompt) {
        prompt.targets.retain_mut(|target| {
            let Some(badge) = self.restart_badges.get(&target.profile) else {
                return false;
            };
            if badge.dismissed_generation == Some(badge.generation) {
                return false;
            }
            target.selection.clone_from(&badge.selection);
            target.generation = badge.generation;
            true
        });
        if prompt.targets.is_empty() {
            return;
        }
        if let Some(open) = self.restart_prompt.as_mut() {
            open.merge(prompt);
        } else {
            self.restart_prompt = Some(prompt);
        }
    }

    pub(in crate::scripts) fn restart_target_is_current(
        &self,
        profile: &str,
        selection: &script::ScriptSel,
        generation: u64,
        active_revision: Option<u64>,
        pending_revision: Option<u64>,
    ) -> bool {
        let Some(badge) = self.restart_badges.get(profile) else {
            return false;
        };
        let settings_current = match (active_revision, pending_revision) {
            (None, None) => badge.pending_revision.is_none(),
            (Some(active), Some(pending)) => {
                pending > active
                    && badge
                        .pending_revision
                        .is_none_or(|observed| observed == pending)
            }
            _ => false,
        };
        badge.selection == *selection
            && badge.generation == generation
            && badge.dismissed_generation != Some(badge.generation)
            && settings_current
            && baseline_current(badge, active_revision)
    }

    pub(in crate::scripts) fn restart_card(&self, profile: &str) -> Option<&script::ScriptSel> {
        self.restart_badges
            .get(profile)
            .map(|badge| &badge.selection)
    }

    pub(in crate::scripts) fn restart_generation(&self) -> u64 {
        self.restart_generation
    }

    pub(in crate::scripts) fn has_restart_badge(&self, profile: &str) -> bool {
        self.restart_badges.contains_key(profile)
    }

    pub(in crate::scripts) fn note_restart_required(
        &mut self,
        profile: &str,
        selection: &script::ScriptSel,
        active_revision: Option<u64>,
    ) {
        match self.restart_badges.get_mut(profile) {
            Some(badge) if badge.selection == *selection => {
                badge.baseline_active = active_revision;
                badge.pending_revision = None;
                badge.observed_pending = false;
                badge.generation = badge.generation.wrapping_add(1);
            }
            _ => {
                self.restart_badges.insert(
                    profile.to_string(),
                    RestartBadge::new(selection.clone(), active_revision),
                );
                self.restart_generation = self.restart_generation.wrapping_add(1);
            }
        }
    }

    pub(in crate::scripts) fn clear_restart_badge(&mut self, profile: &str) {
        if self.restart_badges.remove(profile).is_none() {
            return;
        }
        self.restart_generation = self.restart_generation.wrapping_add(1);
        let empty = if let Some(prompt) = self.restart_prompt.as_mut() {
            prompt.targets.retain(|target| target.profile != profile);
            prompt.targets.is_empty()
        } else {
            false
        };
        if empty {
            self.restart_prompt = None;
        }
    }

    pub(in crate::scripts) fn observe_restart_activation<Io>(
        &mut self,
        core: &OperatorSession<Io>,
    ) {
        let Some(play) = core.play() else {
            let cleared: Vec<_> = self.restart_badges.keys().cloned().collect();
            for profile in cleared {
                self.clear_restart_badge(&profile);
            }
            return;
        };
        let mut cleared = Vec::new();
        for (profile, badge) in &mut self.restart_badges {
            match badge_state(core, play, profile, badge) {
                BadgeCheck::Stale => {
                    cleared.push(profile.clone());
                    continue;
                }
                BadgeCheck::Skip => continue,
                BadgeCheck::Active => {}
            }
            let Some(status) = play.script_native_status(profile) else {
                continue;
            };
            if let Some(revision) = status.pending_settings {
                badge.pending_revision = Some(revision);
                badge.observed_pending = true;
                continue;
            }
            if status_settled(&status, badge) {
                cleared.push(profile.clone());
            }
        }
        for profile in cleared {
            self.clear_restart_badge(&profile);
        }
    }
}

fn report_pending(report: &SyncReport, op: OperationId) -> bool {
    report.pending.iter().any(|(pending, _)| *pending == op)
}

fn pending_slot(report: &SyncReport, write: &SettingsWrite) -> Option<usize> {
    report
        .pending
        .iter()
        .position(|(op, member)| *op == write.op && *member == write.profile)
}

fn settle_write(
    report: &mut SyncReport,
    write: &SettingsWrite,
) -> ((OperationId, Outcome), Option<RestartPrompt>, bool) {
    let outcome = fold(report, write);
    let complete = report.is_settled();
    let prompt = if complete {
        report.restart_prompt()
    } else {
        None
    };
    ((report.op, outcome), prompt, complete)
}

fn baseline_current(badge: &RestartBadge, active_revision: Option<u64>) -> bool {
    let Some(active) = active_revision else {
        return true;
    };
    match badge.baseline_active {
        Some(baseline) => active <= baseline,
        None => true,
    }
}

enum BadgeCheck {
    Stale,
    Skip,
    Active,
}

fn badge_state<Io>(
    core: &OperatorSession<Io>,
    play: &Play,
    profile: &str,
    badge: &RestartBadge,
) -> BadgeCheck {
    let selection = super::Scripts::assignment(core, profile)
        .and_then(|assignment| super::sel_from_assignment(&assignment));
    if selection.as_ref() != Some(&badge.selection) {
        return BadgeCheck::Stale;
    }
    let (has_arm, logged_out) = super::arm_flags(core, profile);
    if !has_arm || logged_out {
        return BadgeCheck::Stale;
    }
    match play.script_state(profile) {
        script::RunState::Starting | script::RunState::Stopping => BadgeCheck::Skip,
        script::RunState::Running | script::RunState::Paused => {
            let Some(status) = play.script_native_status(profile) else {
                return BadgeCheck::Skip;
            };
            let mismatch = play.script_native_run(profile) != Some(status.run)
                || !matches!(badge.selection, script::ScriptSel::Compiled(id) if id == status.card);
            if mismatch {
                BadgeCheck::Stale
            } else {
                BadgeCheck::Active
            }
        }
        script::RunState::Idle | script::RunState::Error => BadgeCheck::Stale,
    }
}

fn status_settled(status: &script::native::ScriptStatus, badge: &RestartBadge) -> bool {
    (badge.observed_pending
        && badge
            .pending_revision
            .is_some_and(|revision| status.active_settings >= revision))
        || badge
            .baseline_active
            .is_some_and(|revision| status.active_settings > revision)
}

/// Count one settled member write into `report`; the member's outcome.
fn fold(report: &mut SyncReport, write: &SettingsWrite) -> Outcome {
    if let Some(live) = write.result.delivery() {
        return fold_delivery(report, write, live);
    }
    if write.result.is_superseded() {
        report.superseded += 1;
        return Outcome::CANCELLED;
    }
    if let Some(error) = write.result.error() {
        report
            .failed
            .push((write.profile.clone(), error.to_string()));
        return Outcome::failed(error.to_string());
    }
    Outcome::CANCELLED
}

fn fold_delivery(report: &mut SyncReport, write: &SettingsWrite, live: &LiveDelivery) -> Outcome {
    report.saved += 1;
    match live.kind() {
        LiveDeliveryKind::Delivered => report.delivered += 1,
        LiveDeliveryKind::Unchanged => report.unchanged += 1,
        LiveDeliveryKind::Stale => report.stale += 1,
        LiveDeliveryKind::NotRunning => report.not_running += 1,
        LiveDeliveryKind::Applied => report.applied += 1,
        LiveDeliveryKind::PendingBoundary => report.pending_boundary += 1,
        LiveDeliveryKind::RestartRequired => fold_restart_required(report, write),
        LiveDeliveryKind::Rejected => return fold_rejected(report, write, live),
    }
    Outcome::COMPLETED
}

fn fold_restart_required(report: &mut SyncReport, write: &SettingsWrite) {
    report.restart_required += 1;
    if !report.restart_profiles.contains(&write.profile) {
        report.restart_profiles.push(write.profile.clone());
    }
}

fn fold_rejected(report: &mut SyncReport, write: &SettingsWrite, live: &LiveDelivery) -> Outcome {
    let error = live.rejection().unwrap_or_default();
    report
        .live_rejected
        .push((write.profile.clone(), error.to_string()));
    Outcome::failed(format!("saved, live rejected: {error}"))
}
