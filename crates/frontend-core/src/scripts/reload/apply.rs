use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::scripts::{CardSource, PendingCard, PendingStart, Scripts, StartKind};
use crate::session::{OperatorSession, ScriptStart};

use super::helpers::{
    catalog_set_fingerprint, format_reload_failures, generations_for, logout_pending,
    lookups_match, newly_paused_during, reload_warning_text, slots_with_identity,
};
use super::pending::CatalogPending;
use super::validation::{ManualValidation, PreparationRequest, ValidationBatch};
use super::{PendingReload, PendingReloadKind, ReloadOutcome, ReloadWarning};

impl Scripts {
    pub(super) fn complete_manual_validation<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        manual: ManualValidation,
        mut batch: ValidationBatch,
    ) {
        let ManualValidation {
            source,
            lookup,
            identity_key,
            fingerprint,
            running_before,
            paused_before,
        } = manual;
        let Some((prepared, result)) = batch.pop().filter(|_| batch.is_empty()) else {
            self.fail_reload("reload", "validation returned no candidate".into());
            return;
        };
        if let script_js::CardValidation::Failed(error) = result {
            self.js.record_prepared_failure(&prepared, &error);
            self.fail_reload("reload", error);
            return;
        }
        let (running, paused) = slots_with_identity(core, &identity_key);
        let paused_during_prep: Vec<String> = paused
            .iter()
            .filter(|name| is_prior_run(&running_before, name))
            .cloned()
            .collect();
        let affected: Vec<String> = running_before
            .iter()
            .chain(paused_before.iter())
            .cloned()
            .collect();
        let warning = ReloadWarning {
            identity_key,
            source,
            lookup,
            fingerprint,
            epoch: self.reload.generation,
            running,
            paused,
            paused_during_prep,
            affected_generations: generations_for(core, &affected),
        };
        self.finish_manual_validation(core, prepared, warning);
    }

    fn finish_manual_validation<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        prepared: script_js::PreparedCard,
        warning: ReloadWarning,
    ) {
        if !warning.running.is_empty()
            || !warning.paused.is_empty()
            || !warning.paused_during_prep.is_empty()
        {
            self.show(reload_warning_text(&warning));
            self.reload.install(PendingReload {
                warning,
                prepared: vec![prepared],
                warmed: Vec::new(),
                kind: PendingReloadKind::MANUAL,
            });
            self.finish_reload(ReloadOutcome::NEEDS_CONFIRM);
        } else {
            let outcome = self.apply_prepared_reload(core, vec![prepared], warning);
            self.finish_reload(outcome);
        }
    }

    pub(super) fn complete_catalog_validation<Io>(&mut self, input: CatalogValidation<'_, Io>) {
        let CatalogValidation {
            core,
            root,
            diff,
            prepared_count,
            mut prepare_failed,
            batch,
        } = input;
        let (prepared, warmed, running, paused) =
            self.split_catalog_candidates(core, batch, prepared_count, &mut prepare_failed);
        let set_fingerprint = catalog_set_fingerprint(&diff);
        let affected_generations = affected_slot_generations(core, &running, &paused);
        let warning = ReloadWarning {
            identity_key: first_prepared_identity(&prepared),
            source: script::ScriptSource::Catalog,
            lookup: diff.changed.first().cloned().unwrap_or_default(),
            fingerprint: set_fingerprint.clone(),
            epoch: self.reload.generation,
            running,
            paused,
            paused_during_prep: Vec::new(),
            affected_generations,
        };
        if !warning.running.is_empty() || !warning.paused.is_empty() {
            self.show(reload_warning_text(&warning));
            self.reload.install(PendingReload {
                warning,
                prepared,
                warmed,
                kind: PendingReloadKind::catalog(CatalogPending {
                    root,
                    added: diff.added,
                    removed: diff.removed,
                    failed: prepare_failed,
                    set_fingerprint,
                }),
            });
            self.finish_reload(ReloadOutcome::NEEDS_CONFIRM);
        } else {
            let outcome = self.apply_catalog_prepared(CatalogApply {
                core,
                diff,
                prepared,
                warmed,
                prepare_failed,
                warning,
            });
            self.finish_reload(outcome);
        }
    }

    fn split_catalog_candidates<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        batch: ValidationBatch,
        prepared_count: usize,
        prepare_failed: &mut Vec<script_js::LoadFailure>,
    ) -> (
        Vec<script_js::PreparedCard>,
        Vec<script_js::PreparedCard>,
        Vec<String>,
        Vec<String>,
    ) {
        let candidate_count = batch.len();
        let mut prepared = Vec::with_capacity(prepared_count.min(candidate_count));
        let mut warmed = Vec::with_capacity(candidate_count.saturating_sub(prepared_count));
        for (index, (candidate, result)) in batch.into_iter().enumerate() {
            match result {
                script_js::CardValidation::Failed(error) => {
                    self.js.record_prepared_failure(&candidate, &error);
                    if let Some(failure) = self
                        .js
                        .load_failure(&candidate.card.identity_key())
                        .cloned()
                    {
                        prepare_failed.push(failure);
                    }
                    self.show(format!("catalog {}: {error}", candidate.card.name));
                }
                script_js::CardValidation::Validated | script_js::CardValidation::NotChecked
                    if index < prepared_count =>
                {
                    prepared.push(candidate);
                }
                script_js::CardValidation::Validated | script_js::CardValidation::NotChecked => {
                    warmed.push(candidate);
                }
            }
        }
        let mut running = Vec::new();
        let mut paused = Vec::new();
        for candidate in &prepared {
            let (r, p) = slots_with_identity(core, &candidate.card.identity_key());
            running.extend(r);
            paused.extend(p);
        }
        (prepared, warmed, running, paused)
    }

    /// Reload `target` (see [`Self::reload_target`]). Bounded preparation and
    /// throwaway QuickJS validation run off the caller, polled by [`Scripts::poll`].
    /// A second Reload submits a bounded confirmation scan for a shown warning.
    pub(crate) fn begin_reload<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        target: Option<(CardSource, String)>,
    ) {
        if self.reload.preparation.is_some() || self.reload.validation.is_some() {
            return;
        }
        self.reload.outcome = None;
        let Some((source, lookup)) = target else {
            self.fail_reload("reload", "no script to reload".into());
            return;
        };
        let source = source.to_script();
        let confirming = self.manual_pending_binds(source, &lookup);
        let confirmation_fingerprint = if confirming {
            self.reload
                .pending
                .as_ref()
                .map(|pending| pending.warning.fingerprint.clone())
        } else {
            None
        };
        let Some(card) = self.js.get(source, &lookup) else {
            self.fail_reload("reload", format!("no script ({source:?}, {lookup})"));
            return;
        };
        let identity_key = card.identity_key();
        let (running_before, paused_before) = slots_with_identity(core, &identity_key);
        let snapshot =
            match self
                .js
                .card_preparation_snapshot(source, &lookup, confirmation_fingerprint)
            {
                Ok(snapshot) => Arc::new(snapshot),
                Err(error) => return self.fail_reload("reload", error),
            };
        let manual = ManualValidation {
            source,
            lookup,
            identity_key,
            fingerprint: String::new(),
            running_before,
            paused_before,
        };
        self.submit_preparation(PreparationRequest::Manual {
            snapshot,
            manual,
            confirming,
        });
        if !confirming {
            self.clear_notice();
        }
    }

    /// Discard the prepared candidate without touching any execution.
    pub(crate) fn cancel_reload(&mut self) {
        self.reload.outcome = None;
        self.clear_notice();
        self.invalidate_reload_work("catalog import validation was cancelled");
    }

    pub(super) fn manual_pending_binds(&self, source: script::ScriptSource, lookup: &str) -> bool {
        let Some(pending) = self.reload.pending.as_ref() else {
            return false;
        };
        if !pending.kind.is_manual() {
            return false;
        }
        let warning = &pending.warning;
        warning.epoch == self.reload.generation
            && warning.source == source
            && lookups_match(source, &warning.lookup, lookup)
    }

    pub(super) fn commit_manual_pending<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
    ) -> ReloadOutcome {
        let Some(mut pending) = self.reload.pending.take() else {
            return ReloadOutcome::failed("no pending reload");
        };
        if pending.warning.epoch != self.reload.generation {
            self.reload.clear_pending();
            return ReloadOutcome::failed("reload cancelled");
        }
        if let Some(paused_during) = newly_paused_during(core, &pending.warning) {
            pending.warning.paused_during_prep = paused_during;
            let (running_now, paused_now) =
                slots_with_identity(core, &pending.warning.identity_key);
            pending.warning.running = running_now;
            pending.warning.paused = paused_now;
            self.show(reload_warning_text(&pending.warning));
            self.reload.install(pending);
            return ReloadOutcome::NEEDS_CONFIRM;
        }
        self.apply_prepared_reload(core, pending.prepared, pending.warning)
    }

    fn apply_prepared_reload<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        prepared: Vec<script_js::PreparedCard>,
        warning: ReloadWarning,
    ) -> ReloadOutcome {
        let mut persist_files = false;
        for item in &prepared {
            let card = self.js.commit_prepared_in_memory(item.clone(), true);
            persist_files |= card.source == script::ScriptSource::File;
        }
        if persist_files {
            self.queue_file_cards_persist(None);
        }
        let (restarted, stopped_paused, failed, errors) =
            self.replace_prepared_slots(core, &prepared, &warning);
        self.reload.clear_pending();
        if failed > 0 {
            self.show(format_reload_failures(restarted, stopped_paused, &errors));
        } else {
            self.clear_notice();
        }
        ReloadOutcome::applied(restarted, stopped_paused, failed)
    }

    /// Restart one replaced slot on the prepared card. The caller has just
    /// stopped it, so the slot is usually still reaping (`Stopping`): the
    /// slot queues this Start behind the reap. `Ok` means the Start was
    /// accepted; its setup settles in [`Scripts::poll`].
    fn start_prepared<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        prepared: &script_js::PreparedCard,
    ) -> Result<(), String> {
        if core.play().is_none() {
            return Err("no play".into());
        }
        self.cancel_queued(profile);
        let card = &prepared.card;
        let bag = self.prepared_start_bag(core, profile, card)?;
        #[cfg(any(test, feature = "test-support"))]
        if self.fail_reload_start_for.as_deref() == Some(profile) {
            return Err("injected start failure".into());
        }
        let start = ScriptStart::load(
            card.js.clone(),
            card.checked,
            bag,
            prepared.siblings.clone(),
        );
        if let Err(e) = core.start_script(profile, start, Some(card.identity_key())) {
            return self.js.record_start_result(card, Err(e));
        }
        self.starts.insert(
            profile.to_string(),
            PendingStart {
                card: PendingCard::Loaded(Box::new(card.clone())),
                kind: StartKind::Reload,
                tallied: false,
            },
        );
        Ok(())
    }

    fn prepared_start_bag<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        card: &script_js::JsCard,
    ) -> Result<Option<serde_json::Map<String, serde_json::Value>>, String> {
        let bag = self.merged_profile_bag(
            core,
            profile,
            CardSource::from_script(card.source),
            &card.name,
            &card.path,
            crate::scripts::SchemaRef::new(&card.settings_schema),
        )?;
        Ok((!bag.is_empty()).then_some(bag))
    }

    /// Replace every warned run still eligible: same identity, the warned
    /// generation, no logout pending, still assigned this card. Running
    /// runs restart; paused ones stop.
    fn replace_prepared_slots<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        prepared: &[script_js::PreparedCard],
        warning: &ReloadWarning,
    ) -> (usize, usize, usize, Vec<String>) {
        let mut restarted = 0usize;
        let mut stopped_paused = 0usize;
        let mut failed = 0usize;
        let mut errors = Vec::new();
        let prepared_by_key = prepared_index(prepared);
        let targets = replacement_targets(warning);
        for slot_name in targets {
            if self.reload.generation != warning.epoch {
                errors.push("reload cancelled".into());
                failed += 1;
                break;
            }
            if core.play().is_none() {
                errors.push(format!("{slot_name}: no play"));
                failed += 1;
                continue;
            }
            let Some(target) = eligible_replacement(core, &prepared_by_key, warning, &slot_name)
            else {
                continue;
            };
            let (slot_restarted, slot_stopped, error) = self.restart_or_stop(core, &target);
            restarted += slot_restarted;
            stopped_paused += slot_stopped;
            if let Some(error) = error {
                failed += 1;
                errors.push(error);
            }
        }
        (restarted, stopped_paused, failed, errors)
    }

    fn restart_or_stop<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        target: &SlotTarget<'_>,
    ) -> (usize, usize, Option<String>) {
        let Some(play) = core.play() else {
            return (0, 0, None);
        };
        match play.script_state(&target.name) {
            script::RunState::Running | script::RunState::Starting => {
                if !play.script_stop_if_identity_generation(
                    &target.name,
                    &target.live_key,
                    target.warned_gen,
                ) {
                    return (0, 0, None);
                }
                match self.start_prepared(core, &target.name, target.prepared) {
                    Ok(()) => (1, 0, None),
                    Err(e) => (0, 0, Some(format!("{}: {e}", target.name))),
                }
            }
            script::RunState::Paused
                if play.script_stop_if_identity_generation(
                    &target.name,
                    &target.live_key,
                    target.warned_gen,
                ) =>
            {
                (0, 1, None)
            }
            _ => (0, 0, None),
        }
    }

    /// Queue a bounded catalogue refresh. New cards are prepared internally,
    /// so callers receive no names to warm on the UI thread.
    pub(crate) fn begin_refresh_catalog<Io>(
        &mut self,
        _core: &mut OperatorSession<Io>,
        root: &Path,
    ) -> Vec<String> {
        if self.reload.preparation.is_some() || self.reload.validation.is_some() {
            return Vec::new();
        }
        self.reload.outcome = None;
        if self.catalog_pending_binds(root) {
            let snapshot = match self.js.catalog_preparation_snapshot(root) {
                Ok(snapshot) => Arc::new(snapshot),
                Err(error) => {
                    self.fail_reload("Refresh catalog", error.to_string());
                    return Vec::new();
                }
            };
            self.submit_preparation(PreparationRequest::CatalogConfirmation {
                snapshot,
                root: root.to_path_buf(),
            });
            return Vec::new();
        }
        if self
            .reload
            .pending
            .as_ref()
            .is_some_and(|pending| pending.kind.is_catalog())
        {
            self.reload.clear_pending();
        }
        let snapshot = match self.js.catalog_preparation_snapshot(root) {
            Ok(snapshot) => Arc::new(snapshot),
            Err(error) => {
                self.fail_reload("Refresh catalog", error.to_string());
                return Vec::new();
            }
        };
        self.submit_preparation(PreparationRequest::Catalog {
            snapshot,
            root: root.to_path_buf(),
        });
        self.clear_notice();
        Vec::new()
    }

    fn catalog_pending_binds(&self, root: &Path) -> bool {
        let Some(pending) = self.reload.pending.as_ref() else {
            return false;
        };
        if pending.warning.epoch != self.reload.generation {
            return false;
        }
        pending
            .kind
            .as_catalog()
            .is_some_and(|catalog| catalog.root == root)
    }

    pub(super) fn commit_catalog_pending<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        diff: script_js::CatalogDiff,
    ) -> ReloadOutcome {
        let Some(mut pending) = self.reload.pending.take() else {
            return ReloadOutcome::failed("no pending catalog refresh");
        };
        if !pending.kind.is_catalog() {
            self.reload.pending = Some(pending);
            return ReloadOutcome::failed("pending reload is not catalog");
        }
        if pending.warning.epoch != self.reload.generation {
            self.reload.clear_pending();
            return ReloadOutcome::failed("reload cancelled");
        }
        if let Some(paused_during) = newly_paused_during(core, &pending.warning) {
            pending.warning.paused_during_prep = paused_during;
            let mut running = Vec::new();
            let mut paused = Vec::new();
            for prepared in &pending.prepared {
                let (r, p) = slots_with_identity(core, &prepared.card.identity_key());
                running.extend(r);
                paused.extend(p);
            }
            pending.warning.running = running;
            pending.warning.paused = paused;
            self.show(reload_warning_text(&pending.warning));
            self.reload.install(pending);
            return ReloadOutcome::NEEDS_CONFIRM;
        }
        let warmed = pending.take_warmed();
        let failed = pending
            .kind
            .into_catalog()
            .map(|catalog| catalog.failed)
            .unwrap_or_default();
        self.apply_catalog_prepared(CatalogApply {
            core,
            diff,
            prepared: pending.prepared,
            warmed,
            prepare_failed: failed,
            warning: pending.warning,
        })
    }

    fn apply_catalog_prepared<Io>(&mut self, input: CatalogApply<'_, Io>) -> ReloadOutcome {
        let CatalogApply {
            core,
            mut diff,
            prepared,
            warmed,
            prepare_failed,
            warning,
        } = input;
        let removed = diff.removed.clone();
        let changed_ok = self.commit_prepared_cards(&prepared);
        diff.changed.clear();
        let mut report = self.js.apply_catalog_diff(diff);
        for failure in &prepare_failed {
            self.js.record_failure(failure.clone());
        }
        for item in &warmed {
            self.js.commit_prepared_in_memory(item.clone(), true);
        }
        report.changed = changed_ok;
        report.failed.extend(prepare_failed);
        for name in &removed {
            self.mark_removed_catalog_assignments(core, name);
        }
        let (restarted, stopped_paused, failed, errors) =
            self.replace_prepared_slots(core, &prepared, &warning);
        let (summary, banner) = self.catalog_report_banner(&report.summary(), failed, &errors);
        self.show(banner.publish(&crate::LogTarget::script_load()));
        self.reload.catalog_report = Some(summary);
        self.reload.clear_pending();
        ReloadOutcome::applied(restarted, stopped_paused, failed)
    }

    fn commit_prepared_cards(&mut self, prepared: &[script_js::PreparedCard]) -> usize {
        let mut changed_ok = 0usize;
        for item in prepared {
            self.js.commit_prepared_in_memory(item.clone(), true);
            changed_ok += 1;
        }
        changed_ok
    }

    fn catalog_report_banner(
        &mut self,
        counts: &str,
        failed: usize,
        errors: &[String],
    ) -> (String, crate::Brief) {
        let named = self.js.named_failure_output();
        let mut summary = counts.to_string();
        if failed > 0 {
            summary = format!("{summary}, start failed {}: {}", failed, errors.join("; "));
        }
        if !named.is_empty() {
            summary = format!("{summary}\n{named}");
        }
        let mut detail = self.fresh_load_failure_lines();
        detail.extend(errors.iter().cloned());
        let banner = crate::Brief::new(format!(
            "Refresh catalog: {counts}{}",
            if failed > 0 {
                format!(", start failed {failed}")
            } else {
                String::new()
            }
        ));
        let banner = if !detail.is_empty() {
            banner.with_detail(detail)
        } else if named.is_empty() {
            banner
        } else {
            banner.logged_by_producer()
        };
        (summary, banner)
    }

    pub(super) fn mark_removed_catalog_assignments<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        card_name: &str,
    ) {
        let key =
            script::card_identity_key(script::ScriptSource::Catalog, Path::new(""), card_name);
        let mut names = Vec::new();
        if let Some(vault) = core.vault() {
            for profile in vault.profiles() {
                if profile
                    .settings
                    .script_assignment
                    .as_ref()
                    .is_some_and(|a| a.key() == key)
                {
                    names.push(profile.username.clone());
                }
            }
        }
        for name in names {
            self.mark_assignment_unavailable(core, &name, format!("catalog removed: {card_name}"));
        }
    }
}

pub(super) struct CatalogValidation<'a, Io> {
    pub(super) core: &'a mut OperatorSession<Io>,
    pub(super) root: PathBuf,
    pub(super) diff: script_js::CatalogDiff,
    pub(super) prepared_count: usize,
    pub(super) prepare_failed: Vec<script_js::LoadFailure>,
    pub(super) batch: ValidationBatch,
}

struct CatalogApply<'a, Io> {
    core: &'a mut OperatorSession<Io>,
    diff: script_js::CatalogDiff,
    prepared: Vec<script_js::PreparedCard>,
    warmed: Vec<script_js::PreparedCard>,
    prepare_failed: Vec<script_js::LoadFailure>,
    warning: ReloadWarning,
}

struct SlotTarget<'a> {
    name: String,
    live_key: String,
    warned_gen: u64,
    prepared: &'a script_js::PreparedCard,
}

fn replacement_targets(warning: &ReloadWarning) -> Vec<String> {
    let mut targets: Vec<String> = warning
        .running
        .iter()
        .chain(warning.paused.iter())
        .cloned()
        .collect();
    targets.sort();
    targets.dedup();
    targets
}

fn affected_slot_generations<Io>(
    core: &OperatorSession<Io>,
    running: &[String],
    paused: &[String],
) -> Vec<(String, u64)> {
    let affected: Vec<String> = running.iter().chain(paused.iter()).cloned().collect();
    generations_for(core, &affected)
}

fn first_prepared_identity(prepared: &[script_js::PreparedCard]) -> String {
    prepared
        .first()
        .map(|candidate| candidate.card.identity_key())
        .unwrap_or_default()
}

fn prepared_index(prepared: &[script_js::PreparedCard]) -> Vec<(String, &script_js::PreparedCard)> {
    prepared
        .iter()
        .map(|p| (p.card.identity_key(), p))
        .collect()
}

fn eligible_replacement<'a, Io>(
    core: &OperatorSession<Io>,
    prepared_by_key: &'a [(String, &'a script_js::PreparedCard)],
    warning: &ReloadWarning,
    slot_name: &str,
) -> Option<SlotTarget<'a>> {
    let play = core.play()?;
    let live_key = play.script_source_identity(slot_name)?;
    let prepared = prepared_by_key.iter().find(|(k, _)| k == &live_key)?.1;
    let warned_gen = warning
        .affected_generations
        .iter()
        .find(|(n, _)| n == slot_name)?
        .1;
    if play.script_runtime_generation(slot_name) != Some(warned_gen) {
        return None;
    }
    if logout_pending(core, slot_name) {
        return None;
    }
    let assignment_matches = Scripts::assignment(core, slot_name)
        .is_some_and(|a| a.key() == prepared.card.identity_key());
    assignment_matches.then(|| SlotTarget {
        name: slot_name.to_string(),
        live_key,
        warned_gen,
        prepared,
    })
}

fn is_prior_run(running_before: &[String], name: &str) -> bool {
    running_before.iter().any(|prior| prior == name)
}
