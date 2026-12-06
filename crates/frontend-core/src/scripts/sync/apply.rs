#[cfg(any(feature = "js", feature = "luau"))]
use std::path::Path;

use super::report::SyncReport;
use super::scope::{append_preserved, SyncScope};
use super::sync_skip_reason;
#[cfg(any(feature = "js", feature = "luau"))]
use super::CardSource;
use super::{CompiledCardId, ScriptChoice, Scripts, SyncCommandInput};
use crate::command::CardKind;
use crate::session::OperatorSession;

impl Scripts {
    #[cfg(any(feature = "js", feature = "luau"))]
    /// Freeze an Apply-to-all of `source`'s parameters for one card: wall
    /// members already on the card. Unassigned members are skipped; *Apply
    /// to marked* promotes marked unassigned rows afterwards. Read-only: a
    /// source that has not used the card yet contributes the legacy
    /// overrides its first read would migrate, without claiming them.
    /// Nothing is written until [`Self::apply_settings_sync`].
    pub(crate) fn prepare_settings_sync<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        source: &str,
        card_source: CardSource,
        card_name: &str,
        card_path: &Path,
    ) -> &SyncScope {
        let card_source = card_source.to_script();
        let card = script::card_identity_key(card_source, card_path, card_name);
        self.sync.start_hold = core.play().map(|play| {
            play.hold_script_starts(format!(
                "waiting for settings copy confirmation from {source}; waiting for Apply or Cancel"
            ))
        });
        let overrides = self.peek_profile_overrides(core, source, &card, card_name);
        let mut targets = Vec::new();
        let mut skipped = Vec::new();
        for member in core.members().iter().filter(|m| *m != source) {
            match sync_skip_reason(Self::assignment(core, member).as_ref(), &card) {
                None => targets.push(member.clone()),
                Some(reason) => skipped.push((member.clone(), reason.to_string())),
            }
        }
        let prompt = format!(
            "Copy {card_name} parameters from {source} to {} same-card member(s); {} other member(s) skipped.",
            targets.len(),
            skipped.len()
        );
        self.sync.prepared.insert(SyncScope {
            source: source.to_string(),
            card,
            card_name: card_name.to_string(),
            targets,
            skipped,
            overrides,
            selection: script::ScriptSel::Loaded(
                card_source,
                super::lookup_name(card_source, card_name, card_path),
            ),
            excluded: Vec::new(),
            unmarked: None,
            assigning: Vec::new(),
            excluded_fields: Vec::new(),
            field: None,
            frozen: None,
            prompt,
        })
    }

    pub(crate) fn prepare_compiled_settings_sync<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        source: &str,
        id: CompiledCardId,
        field: Option<&str>,
    ) -> Result<&SyncScope, String> {
        let id = id.to_script();
        self.clear_prepared_settings_sync();
        let descriptor = script::compiled_card(id).ok_or("compiled card unavailable")?;
        let excluded_fields = compiled_excluded_fields(descriptor);
        if let Some(field) = field {
            validate_copy_field(descriptor, &excluded_fields, field)?;
        }
        let card = script::compiled_identity_key(id);
        let overrides = self.compiled_overrides(core, source, CompiledCardId::from_script(id))?;
        let (targets, skipped) = compiled_sync_targets(core, source, &card);
        let excluded: Vec<_> = targets
            .iter()
            .map(|target| (target.clone(), excluded_fields.clone()))
            .collect();
        let mut prompt = format!("Copy {} parameters from {source} to {} same-card member(s); {} other member(s) skipped.", descriptor.name, targets.len(), skipped.len());
        append_preserved(&mut prompt, &excluded);
        self.sync.start_hold = core.play().map(|play| {
            play.hold_script_starts(format!(
                "waiting for settings copy confirmation from {source}; waiting for Apply or Cancel"
            ))
        });
        Ok(self.sync.prepared.insert(SyncScope {
            source: source.into(),
            card,
            card_name: descriptor.name.into(),
            targets,
            skipped,
            overrides,
            selection: script::ScriptSel::Compiled(id),
            excluded,
            unmarked: None,
            assigning: Vec::new(),
            excluded_fields,
            field: field.map(str::to_owned),
            frozen: None,
            prompt,
        }))
    }

    pub fn prepared_settings_sync(&self) -> Option<&SyncScope> {
        self.sync.prepared.as_ref()
    }

    /// Freeze the prepared copy to a plan's targets (identity and name at
    /// plan time): see [`SyncScope`]'s `frozen`.
    pub(crate) fn freeze_settings_sync_targets(
        &mut self,
        targets: Vec<(crate::selection::ProfileIdentity, String)>,
    ) {
        if let Some(scope) = self.sync.prepared.as_mut() {
            scope.frozen = Some(targets);
        }
    }

    /// Stage a profile's selected script settings for the Apply-to-all
    /// preparation row.
    pub fn stage_settings_sync_prepare(&mut self, source: &str, selection: &ScriptChoice) {
        self.stage_sync_command(SyncCommandInput::Prepare, source, selection);
    }

    /// Stage the frozen prepared scope for the Apply-to-all confirmation row.
    pub fn stage_settings_sync_apply(&mut self) -> Option<CardKind> {
        let (source, selection, kind) = {
            let scope = self.prepared_settings_sync()?;
            let selection = ScriptChoice::from_script(scope.selection.clone());
            let kind = if selection.compiled_id().is_some() {
                CardKind::Native
            } else {
                CardKind::Script
            };
            (scope.source.clone(), selection, kind)
        };
        self.stage_sync_command(SyncCommandInput::Apply, &source, &selection);
        Some(kind)
    }

    /// Narrow the prepared sync to the marked rows; see
    /// [`SyncScope::restrict_to_marked`]. No effect when nothing is prepared.
    pub(crate) fn restrict_prepared_settings_sync(&mut self, marked: &[String], gone: Vec<String>) {
        if let Some(scope) = self.sync.prepared.as_mut() {
            scope.restrict_to_marked(marked, gone);
        }
    }

    /// Restrict the prepared scope to the frozen shown rows of a no-marks
    /// fleet copy (unassigned members stay skipped).
    pub(crate) fn restrict_prepared_settings_sync_to_shown(&mut self, shown: &[String]) {
        if let Some(scope) = self.sync.prepared.as_mut() {
            scope.restrict_to_shown(shown);
        }
    }

    pub(crate) fn clear_prepared_settings_sync(&mut self) {
        self.sync.prepared = None;
        self.sync.start_hold = None;
    }

    pub(crate) fn cancel_settings_sync(&mut self) {
        let confirming = self.sync.prepared.is_some();
        self.clear_prepared_settings_sync();
        if !confirming {
            if let Some(cancellation) = self
                .sync
                .last
                .as_ref()
                .and_then(|report| report.copy_cancellation.as_ref())
            {
                cancellation.cancel();
            }
        }
    }

    pub fn last_settings_sync(&self) -> Option<&SyncReport> {
        self.sync.last.as_ref()
    }

    /// Test support: targets every open settings copy still holds for room.
    /// Zero once the copy has started them all or settled.
    #[cfg(any(test, feature = "test-support"))]
    pub fn copy_queue_waiting_for_test(&self) -> usize {
        self.sync
            .last
            .iter()
            .chain(self.sync.earlier.iter())
            .map(queued_waiting)
            .sum()
    }
}

fn compiled_excluded_fields(card: &script::native::CompiledCard) -> Vec<String> {
    let mut excluded_fields: Vec<String> = card
        .per_account_settings
        .iter()
        .map(|field| (*field).into())
        .collect();
    if !excluded_fields
        .iter()
        .any(|field| field == script::CLUE_DUEL_PARTNER)
    {
        excluded_fields.push(script::CLUE_DUEL_PARTNER.into());
    }
    excluded_fields
}

fn validate_copy_field(
    card: &script::native::CompiledCard,
    excluded_fields: &[String],
    field: &str,
) -> Result<(), String> {
    if excluded_fields.iter().any(|excluded| excluded == field) {
        return Err(format!(
            "Apply to all: {field} is per-account and cannot be copied"
        ));
    }
    if !(card.schema)().iter().any(|setting| setting.id == field) {
        return Err(format!("Apply to all: unknown setting {field}"));
    }
    Ok(())
}

fn compiled_sync_targets<Io>(
    core: &OperatorSession<Io>,
    source: &str,
    card: &str,
) -> (Vec<String>, Vec<(String, String)>) {
    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    for member in core.members().iter().filter(|member| *member != source) {
        match sync_skip_reason(Scripts::assignment(core, member).as_ref(), card) {
            None => targets.push(member.clone()),
            Some(reason) => skipped.push((member.clone(), reason.into())),
        }
    }
    (targets, skipped)
}

#[cfg(any(test, feature = "test-support"))]
fn queued_waiting(report: &SyncReport) -> usize {
    report
        .queued
        .as_ref()
        .map_or(0, |queue| queue.remaining.len())
}
