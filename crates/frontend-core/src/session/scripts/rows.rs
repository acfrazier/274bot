//! The member rows of the script seam: one scripted command over its
//! admitted members, the marks and card it runs on, and the per-profile
//! row each admitted member takes.

use super::application::{commit_parameter_validation, commit_staged_setting};
use super::bulk::{bulk_outcome, marked_assignment_label};
use super::settings_sync::dispatch_settings_sync;
use super::start_group::dispatch_start_group;
use super::*;

/// The scope a scripted row runs over: whom it is for, whether a plan is
/// dispatching, the card that plan froze and the marks the row acts on.
pub(super) struct RowScope<'a> {
    /// Whom the row is for.
    pub(super) targets: Targets<'a>,
    /// Whether a planned command is dispatching.
    pub(super) planned: bool,
    /// The plan's card (`Some(None)`: each bot's own assignment).
    pub(super) planned_card: Option<Option<ScriptChoice>>,
    /// The marks the row acts on: the plan's, else the fleet's shown marks.
    pub(super) marks: Option<&'a MarkedSelection>,
    /// The run's admitted members the row settles over.
    pub(super) names: &'a [String],
}

/// The staged inputs a member's row acts on: the catalog root a Start
/// freezes and the reason a cancelled queued Start carries.
pub(super) struct StagedRow<'a> {
    /// The catalog root the staged Start freezes.
    pub(super) root: Option<&'a std::path::Path>,
    /// Why a cancelled queued Start was cancelled.
    pub(super) cancel_reason: Option<&'a str>,
}

/// The staged assignment a member takes: its card, the catalog root the
/// assignment's Start freezes, and whether a restart follows.
pub(super) struct StagedAssignment {
    /// The card the member is assigned.
    pub(super) selection: ScriptChoice,
    /// The catalog root the assignment's Start freezes.
    pub(super) catalog_root: Option<PathBuf>,
    /// Whether the assignment restarts the run.
    pub(super) restart: bool,
}

impl<Io> OperatorSession<Io> {
    pub(super) fn script_member_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: ScriptRow,
        targets: Targets<'_>,
        request: RequestId,
        command: OperatorCommand,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let names = self.admitted_names(request);
        // A planned command runs over its plan's frozen marks and card.
        let planned_marks = self.planned_marks();
        let planned_card = self.planned_card();
        let mut models = surface.models();
        let marks = match planned_marks.as_ref() {
            Some(marks) => Some(marks),
            None => models.fleet.as_deref().map(crate::FleetModel::marks),
        };
        let Some(scripts) = models.scripts.as_deref_mut() else {
            self.settle_without_script_model(request, command, names, submitted);
            return;
        };
        let scope = RowScope {
            marks,
            names: &names,
            planned: planned_marks.is_some(),
            planned_card,
            targets,
        };
        if let ScriptRow::ApplySettingsToMarked(kind) = row {
            self.settle_settings_sync_row(kind, request, command, scripts, submitted, scope);
            return;
        }
        if row == ScriptRow::Start && matches!(scope.targets, Targets::Everyone | Targets::Marked) {
            self.settle_start_group_row(scripts, request, command, scope, submitted);
            return;
        }
        self.settle_script_members(row, request, command, scripts, submitted, scope);
    }

    /// Settle every admitted member as one the scripts model cannot reach.
    fn settle_without_script_model(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        names: Vec<String>,
        submitted: &mut Submitted,
    ) {
        for name in names {
            self.settle_member(
                request,
                command,
                &name,
                Applied::Rejected(Rejection::NoModel, None),
                submitted,
            );
        }
    }

    /// Settle the marked settings copy over the scope its plan prepared.
    fn settle_settings_sync_row(
        &mut self,
        kind: CardKind,
        request: RequestId,
        command: OperatorCommand,
        scripts: &mut Scripts,
        submitted: &mut Submitted,
        scope: RowScope<'_>,
    ) {
        if scope.planned {
            // A planned copy applies the scope its plan prepared.
            scripts.stage_settings_sync_apply();
        }
        for (name, applied) in dispatch_settings_sync(self, scripts, kind, scope) {
            self.settle_member(request, command, &name, applied, submitted);
        }
    }

    /// Settle a group Start over its admitted members and file the bulk row.
    fn settle_start_group_row(
        &mut self,
        scripts: &mut Scripts,
        request: RequestId,
        command: OperatorCommand,
        scope: RowScope<'_>,
        submitted: &mut Submitted,
    ) {
        let marked = matches!(scope.targets, Targets::Marked);
        let results = dispatch_start_group(self, scripts, request, scope);
        let mut bulk_rows = Vec::new();
        for (name, applied) in results {
            if marked {
                bulk_rows.push(crate::BulkRow::new(name.clone(), bulk_outcome(&applied)));
            }
            self.settle_member(request, command, &name, applied, submitted);
        }
        if marked {
            submitted.set_bulk(crate::BulkReport::new(
                "Start marked",
                "started",
                bulk_rows,
                None,
            ));
        }
    }

    /// The card and catalog root a marked assignment row stages for one
    /// member: the plan's frozen card, else the browsed one.
    fn staged_assignment(
        &mut self,
        row: ScriptRow,
        scripts: &mut Scripts,
        planned_card: &Option<Option<ScriptChoice>>,
    ) -> Option<(Option<ScriptChoice>, Option<PathBuf>)> {
        marked_assignment_label(row).map(|_| {
            (
                match planned_card {
                    Some(card) => card.as_ref().map(ScriptChoice::duplicate),
                    None => scripts.browse_selection().map(ScriptChoice::duplicate),
                },
                scripts.take_staged_start_catalog_root(),
            )
        })
    }

    /// Settle every admitted member through its own row.
    fn settle_script_members(
        &mut self,
        row: ScriptRow,
        request: RequestId,
        command: OperatorCommand,
        scripts: &mut Scripts,
        submitted: &mut Submitted,
        scope: RowScope<'_>,
    ) {
        let marked = matches!(scope.targets, Targets::Marked);
        let start_root = (row == ScriptRow::Start)
            .then(|| scripts.take_staged_start_catalog_root())
            .flatten();
        let cancel_reason = if row == ScriptRow::CancelQueuedStart {
            scripts.take_staged_cancel_reason()
        } else {
            None
        };
        let staged = StagedRow {
            root: start_root.as_deref(),
            cancel_reason,
        };
        let assignment = self.staged_assignment(row, scripts, &scope.planned_card);
        let mut bulk_rows = Vec::new();
        for name in scope.names {
            let saving = scope.planned && self.profile_write_pending(name);
            let applied = if saving {
                Applied::Skipped(SkipReason::ProfileSaving)
            } else if let Some((selection, root)) = &assignment {
                match selection {
                    Some(selection) => assign_profile(
                        self,
                        scripts,
                        request,
                        name,
                        StagedAssignment {
                            selection: selection.duplicate(),
                            catalog_root: root.clone(),
                            restart: row == ScriptRow::AssignAndRestart,
                        },
                    ),
                    None => Applied::Rejected(Rejection::NotStaged, None),
                }
            } else {
                dispatch_profile(self, scripts, row, request, name, &staged)
            };
            if marked && marked_assignment_label(row).is_some() {
                bulk_rows.push(crate::BulkRow::new(name.clone(), bulk_outcome(&applied)));
            }
            self.settle_member(request, command, name, applied, submitted);
        }
        if marked {
            if let Some((label, done)) = marked_assignment_label(row) {
                submitted.set_bulk(crate::BulkReport::new(label, done, bulk_rows, None));
            }
        }
    }
}

/// One member's row: its Start, its queued Start, its card pick, its
/// settings save or its paint input.
fn dispatch_profile<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    row: ScriptRow,
    request: RequestId,
    profile: &str,
    staged: &StagedRow<'_>,
) -> Applied {
    match row {
        ScriptRow::Start => start_profile(core, scripts, request, profile, staged.root),
        ScriptRow::CancelQueuedStart => cancel_queued_start(core, scripts, profile, staged),
        ScriptRow::SelectScriptCard => select_script_card(scripts, profile),
        ScriptRow::Assign | ScriptRow::AssignAndRestart => {
            Applied::Rejected(Rejection::NotStaged, None)
        }
        ScriptRow::SaveSettings(kind) => save_settings(core, scripts, request, profile, kind),
        ScriptRow::PaintInput => paint_input(core, scripts, profile),
        ScriptRow::PickBrowseCard
        | ScriptRow::PrepareScriptCard
        | ScriptRow::SaveOperatorSettings
        | ScriptRow::EditParameterText
        | ScriptRow::DiscardParameterText
        | ScriptRow::ApplySettingsToMarked(_)
        | ScriptRow::CancelSettingsSync
        | ScriptRow::RestartForSettings
        | ScriptRow::DeferSettingsRestart
        | ScriptRow::LoadScriptFile
        | ScriptRow::Reload
        | ScriptRow::ConfirmReload
        | ScriptRow::CancelReload
        | ScriptRow::ImportCatalog
        | ScriptRow::TranspileAll
        | ScriptRow::DeferCatalogImport => Applied::Rejected(Rejection::NotApplicable, None),
    }
}

/// Start this member's run, queueing it when its Start is still waiting.
fn start_profile<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
    profile: &str,
    catalog_root: Option<&std::path::Path>,
) -> Applied {
    let waiting = scripts.start_queue_place(profile).is_some();
    #[cfg(feature = "js")]
    let waiting = waiting || scripts.has_start_preparation(profile);
    if waiting {
        register_start_command(core, scripts, request, profile);
        return Applied::Later;
    }
    match scripts.start_selected(core, profile, None, catalog_root) {
        Ok(Some(operation)) => Applied::Operation(operation),
        Ok(None) => {
            let waiting = scripts.start_queue_place(profile).is_some();
            #[cfg(feature = "js")]
            let waiting = waiting || scripts.has_start_preparation(profile);
            if waiting {
                register_start_command(core, scripts, request, profile);
                Applied::Later
            } else {
                Applied::Done
            }
        }
        Err(error) => Applied::Rejected(Rejection::StartRefused, Some(error.to_string())),
    }
}

/// Register this member's queued Start for its run.
fn register_start_command<Io>(
    core: &OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
    profile: &str,
) {
    scripts.register_start_command(
        profile.to_owned(),
        request,
        Subject::Profile(core.profile_identity_or_synthetic(profile)),
    );
}

/// One admitted member of a group Start.
pub(super) fn start_group_member<Io>(
    core: &OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
    profile: &str,
    accepted: bool,
) -> Applied {
    if accepted {
        register_start_command(core, scripts, request, profile);
        return Applied::Later;
    }
    if core.play().is_none() {
        return Applied::Skipped(SkipReason::NotReady);
    }
    match core
        .play()
        .map_or(script::RunState::Idle, |play| play.script_state(profile))
    {
        script::RunState::Starting
        | script::RunState::Running
        | script::RunState::Paused
        | script::RunState::Stopping => Applied::Skipped(SkipReason::AlreadyActive),
        script::RunState::Idle | script::RunState::Error => Applied::Rejected(
            Rejection::StartRefused,
            Some("Start was not admitted".into()),
        ),
    }
}

/// Cancel this member's queued Start and republish the run's places.
fn cancel_queued_start<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    profile: &str,
    staged: &StagedRow<'_>,
) -> Applied {
    let cancelled = scripts.cancel_queued_as(profile, staged.cancel_reason.unwrap_or("cancelled"));
    scripts.publish_start_places(core);
    if cancelled {
        Applied::Done
    } else {
        Applied::Skipped(SkipReason::NotReady)
    }
}

/// Make the browsed card this member's pending pick.
fn select_script_card(scripts: &mut Scripts, profile: &str) -> Applied {
    match scripts.browse_selection() {
        Some(selection) => {
            scripts.set_pending_browse(profile, selection.duplicate());
            Applied::Done
        }
        None => Applied::Rejected(Rejection::NotStaged, None),
    }
}

/// Save this member's settings: the staged bag, else its parameter edit.
fn save_settings<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
    profile: &str,
    kind: CardKind,
) -> Applied {
    if let Some(staged) = scripts.take_staged_setting() {
        commit_staged_setting(core, scripts, request, staged, Some(profile), Some(kind))
    } else {
        commit_parameter_validation(core, scripts, request, Some(profile), Some(kind), false)
    }
}

/// One paint input aimed at a single profile's run.
fn paint_input<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    profile: &str,
) -> Applied {
    let Some(input) = scripts.take_staged_paint_input() else {
        return Applied::Rejected(Rejection::NotStaged, None);
    };
    if core.play().is_none() {
        return Applied::Rejected(Rejection::NoHost, None);
    }
    match input.0 {
        // A host control id is never a script click: it reaches the run
        // only as its own lifecycle row.
        PaintAction::Click { id, .. } if crate::scripts::is_host_control(&id) => {
            return Applied::Rejected(
                Rejection::NotApplicable,
                Some("a host paint control is not a script click".into()),
            );
        }
        PaintAction::Click { id, generation } => core.script_paint_click(profile, &id, generation),
        PaintAction::Select {
            key,
            name,
            generation,
        } => core.script_paint_select(profile, &key, &name, generation),
        // The seam routes a holding binding to its own row before dispatch;
        // one that reaches this row was refused.
        PaintAction::Refused(reason) => {
            return Applied::Rejected(Rejection::NotApplicable, Some(reason.into()));
        }
        PaintAction::Control(_) => {
            return Applied::Rejected(
                Rejection::NotApplicable,
                Some("the paint control names no single profile".into()),
            );
        }
    }
    Applied::Done
}

/// Assign this member's card, optionally restarting its run.
fn assign_profile<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
    profile: &str,
    staged: StagedAssignment,
) -> Applied {
    let subject = Subject::Profile(core.profile_identity_or_synthetic(profile));
    match scripts.dispatch_assignment_command(
        core,
        crate::scripts::PendingAssignmentWrite {
            request,
            subject,
            profile: profile.to_owned(),
            selection: staged.selection,
            catalog_root: staged.catalog_root,
            restart: staged.restart,
        },
    ) {
        AssignmentCommandResult::Done => Applied::Done,
        AssignmentCommandResult::Operation(operation) => Applied::Operation(operation),
        AssignmentCommandResult::Later => Applied::Later,
        AssignmentCommandResult::Skipped(reason) => Applied::Skipped(reason),
        AssignmentCommandResult::Rejected(error) => {
            Applied::Rejected(Rejection::NotApplicable, Some(error))
        }
    }
}
