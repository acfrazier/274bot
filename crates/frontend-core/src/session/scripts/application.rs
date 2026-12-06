//! The application rows of the script seam: the coordinator's catalogue,
//! parameter, reload and settings rows the application member owns.

use super::*;

fn dispatch_application<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    row: ScriptRow,
    request: RequestId,
) -> Applied {
    match row {
        ScriptRow::PickBrowseCard | ScriptRow::PrepareScriptCard | ScriptRow::LoadScriptFile => {
            dispatch_application_cards(row, core, scripts, request)
        }
        ScriptRow::Reload
        | ScriptRow::ConfirmReload
        | ScriptRow::CancelReload
        | ScriptRow::ImportCatalog
        | ScriptRow::TranspileAll
        | ScriptRow::DeferCatalogImport => {
            dispatch_application_catalog(row, core, scripts, request)
        }
        ScriptRow::SaveOperatorSettings
        | ScriptRow::EditParameterText
        | ScriptRow::DiscardParameterText
        | ScriptRow::CancelSettingsSync
        | ScriptRow::RestartForSettings
        | ScriptRow::DeferSettingsRestart => {
            dispatch_application_settings(row, core, scripts, request)
        }
        ScriptRow::Start
        | ScriptRow::CancelQueuedStart
        | ScriptRow::SelectScriptCard
        | ScriptRow::Assign
        | ScriptRow::AssignAndRestart
        | ScriptRow::SaveSettings(_)
        | ScriptRow::ApplySettingsToMarked(_)
        | ScriptRow::PaintInput => Applied::Rejected(Rejection::NotApplicable, None),
    }
}

/// The card rows: the browse pick, the transpile target and a loaded file.
fn dispatch_application_cards<Io>(
    row: ScriptRow,
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
) -> Applied {
    #[cfg(not(any(feature = "js", feature = "luau")))]
    let _ = (&core, &request);
    match row {
        ScriptRow::PickBrowseCard => match scripts.take_staged_browse_pick() {
            Some(selection) => {
                scripts.pick_browse_card(selection);
                Applied::Done
            }
            None => Applied::Rejected(Rejection::NotStaged, None),
        },
        #[cfg(feature = "js")]
        ScriptRow::PrepareScriptCard => prepare_script_card(scripts, request),
        #[cfg(any(feature = "js", feature = "luau"))]
        ScriptRow::LoadScriptFile => load_script_file(core, scripts, request),
        #[cfg(not(any(feature = "js", feature = "luau")))]
        ScriptRow::LoadScriptFile => Applied::Rejected(
            Rejection::NotApplicable,
            Some(
                script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                    .to_string(),
            ),
        ),
        #[cfg(not(feature = "js"))]
        ScriptRow::PrepareScriptCard => Applied::Rejected(
            Rejection::NotApplicable,
            Some(
                script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                    .to_string(),
            ),
        ),
        _ => Applied::Rejected(Rejection::NotApplicable, None),
    }
}

/// The staged transpile target: queue it and wait when its work is pending.
#[cfg(feature = "js")]
fn prepare_script_card(scripts: &mut Scripts, request: RequestId) -> Applied {
    let Some((source, lookup)) = scripts.take_staged_transpile_target() else {
        return Applied::Rejected(Rejection::NotStaged, None);
    };
    match scripts.queue_transpile_command(request, source, &lookup) {
        Ok(true) => Applied::Later,
        Ok(false) => Applied::Done,
        Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error)),
    }
}

/// A script file the operator staged: load it and keep the card picked.
#[cfg(any(feature = "js", feature = "luau"))]
fn load_script_file<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
) -> Applied {
    #[cfg(not(feature = "js"))]
    let _ = (&request,);
    let Some(path) = scripts.take_staged_file_path() else {
        return Applied::Rejected(Rejection::NotStaged, None);
    };
    let loaded = scripts.load_file_choice(core, &path);
    match loaded {
        Ok(selection) => {
            scripts.pick_browse_card(Some(selection));
            #[cfg(feature = "js")]
            if scripts.file_cards_persist_pending() {
                scripts.await_file_cards_persist(request);
                return Applied::Later;
            }
            Applied::Done
        }
        Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error)),
    }
}

/// The catalogue rows: reload, the catalog fill/import/refresh and the
/// deferred transpiles.
fn dispatch_application_catalog<Io>(
    row: ScriptRow,
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
) -> Applied {
    #[cfg(not(feature = "js"))]
    let _ = (&core, &scripts, &request);
    match row {
        #[cfg(feature = "js")]
        ScriptRow::Reload | ScriptRow::ConfirmReload => {
            let target = scripts.take_staged_reload_target();
            scripts.begin_reload(core, target);
            settle_reload_command(scripts, request)
        }
        #[cfg(feature = "js")]
        ScriptRow::CancelReload => {
            scripts.cancel_reload();
            Applied::Done
        }
        #[cfg(feature = "js")]
        ScriptRow::ImportCatalog => import_catalog(core, scripts, request),
        #[cfg(feature = "js")]
        ScriptRow::TranspileAll => match scripts.queue_transpile_all_command(request) {
            Ok(true) => Applied::Later,
            Ok(false) => Applied::Done,
            Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error)),
        },
        #[cfg(feature = "js")]
        ScriptRow::DeferCatalogImport => defer_catalog_import(scripts, request),
        #[cfg(not(feature = "js"))]
        ScriptRow::Reload
        | ScriptRow::ConfirmReload
        | ScriptRow::CancelReload
        | ScriptRow::ImportCatalog
        | ScriptRow::TranspileAll
        | ScriptRow::DeferCatalogImport => Applied::Rejected(
            Rejection::NotApplicable,
            Some(
                script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                    .to_string(),
            ),
        ),
        _ => Applied::Rejected(Rejection::NotApplicable, None),
    }
}

/// The staged deferral: queue the catalog import for later.
#[cfg(feature = "js")]
fn defer_catalog_import(scripts: &mut Scripts, request: RequestId) -> Applied {
    let Some(deferred) = scripts.take_staged_defer_catalog() else {
        return Applied::Rejected(Rejection::NotStaged, None);
    };
    match scripts.queue_catalog_import_deferred(deferred, Some(request)) {
        Ok(()) => Applied::Later,
        Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error.to_string())),
    }
}

/// The staged catalog action: fill, import or refresh, each awaited when its
/// work is still pending.
#[cfg(feature = "js")]
fn import_catalog<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
) -> Applied {
    let Some(action) = scripts.take_staged_catalog_action() else {
        return Applied::Rejected(Rejection::NotStaged, None);
    };
    let Some(root) = action.root.as_deref() else {
        if action.kind == CatalogActionKind::Fill {
            return Applied::Skipped(SkipReason::NotReady);
        }
        return Applied::Rejected(
            Rejection::NotApplicable,
            Some("catalog root is unavailable".into()),
        );
    };
    match action.kind {
        CatalogActionKind::Fill => match scripts.request_catalog_fill(root) {
            Ok(()) if scripts.catalog_work_pending() => {
                scripts.await_application_command(request, PendingApplicationWait::CatalogFill);
                Applied::Later
            }
            Ok(()) => Applied::Done,
            Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error.to_string())),
        },
        CatalogActionKind::Import => match scripts.request_catalog_import(root) {
            Ok(()) if scripts.catalog_work_pending() => {
                scripts.await_application_command(request, PendingApplicationWait::CatalogImport);
                Applied::Later
            }
            Ok(()) => Applied::Done,
            Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error.to_string())),
        },
        CatalogActionKind::Refresh => {
            scripts.begin_refresh_catalog(core, root);
            settle_reload_command(scripts, request)
        }
    }
}

/// The settings rows: the operator's own save, the parameter text edits and
/// the settings-sync controls.
fn dispatch_application_settings<Io>(
    row: ScriptRow,
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
) -> Applied {
    match row {
        #[cfg(any(feature = "js", feature = "luau"))]
        ScriptRow::SaveOperatorSettings => save_operator_settings(core, scripts, request),
        ScriptRow::EditParameterText => {
            commit_parameter_validation(core, scripts, request, None, None, true)
        }
        ScriptRow::DiscardParameterText => discard_parameter_text(scripts),
        ScriptRow::CancelSettingsSync => {
            scripts.cancel_settings_sync();
            Applied::Done
        }
        ScriptRow::RestartForSettings => restart_for_settings(core, scripts, request),
        ScriptRow::DeferSettingsRestart => {
            scripts.dismiss_restart_prompt();
            Applied::Done
        }
        #[cfg(not(any(feature = "js", feature = "luau")))]
        ScriptRow::SaveOperatorSettings => Applied::Rejected(
            Rejection::NotApplicable,
            Some(
                script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                    .to_string(),
            ),
        ),
        _ => Applied::Rejected(Rejection::NotApplicable, None),
    }
}
/// The operator's own settings save: the staged bag, else its parameter edit.
#[cfg(any(feature = "js", feature = "luau"))]
fn save_operator_settings<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
) -> Applied {
    if let Some(staged) = scripts.take_staged_setting() {
        return commit_staged_setting(core, scripts, request, staged, None, None);
    }
    commit_parameter_validation(core, scripts, request, None, None, false)
}

/// The staged parameter discard: a field's text, or a profile's whole edit.
fn discard_parameter_text(scripts: &mut Scripts) -> Applied {
    match scripts.take_staged_parameter_discard() {
        Some(staged) => {
            match staged {
                crate::scripts::StagedParameterDiscard::Field(key) => {
                    scripts.discard_parameter_text(&key);
                }
                crate::scripts::StagedParameterDiscard::Profile(profile) => {
                    scripts.discard_profile_parameter_text(&profile);
                }
            }
            Applied::Done
        }
        None => Applied::Rejected(Rejection::NotStaged, None),
    }
}

/// Restart the run so the pending settings take, and wait for it.
fn restart_for_settings<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
) -> Applied {
    let root = scripts.take_staged_start_catalog_root();
    match scripts.restart_pending_settings(core, root.as_deref()) {
        Ok(()) => {
            scripts.await_application_command(request, PendingApplicationWait::RestartSettings);
            Applied::Later
        }
        Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error)),
    }
}

#[cfg(feature = "js")]
fn settle_reload_command(scripts: &mut Scripts, request: RequestId) -> Applied {
    if scripts.reload_validation_pending() {
        scripts.await_application_command(request, PendingApplicationWait::Reload);
        return Applied::Later;
    }
    match scripts
        .reload_outcome()
        .and_then(|outcome| outcome.failure())
    {
        Some(error) => Applied::Failed(FailureKind::JobFailed, Some(error.to_owned())),
        None => Applied::Done,
    }
}

pub(super) fn commit_staged_setting<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
    staged: StagedSetting,
    profile: Option<&str>,
    kind: Option<CardKind>,
) -> Applied {
    if staged.profile.as_deref() != profile {
        return Applied::Rejected(Rejection::NotApplicable, None);
    }
    let native = staged.selection.compiled_id();
    if kind.is_some_and(|kind| (kind == CardKind::Native) != native.is_some()) {
        return Applied::Rejected(Rejection::NotApplicable, None);
    }
    let key = ParameterEditKey::new(profile, &staged.selection, &staged.field);
    let current = scripts.durable_setting_value(core, profile, &staged.selection, &staged.field);
    let current_text = current
        .as_ref()
        .map(script::format_setting_value)
        .unwrap_or_default();
    *scripts.parameter_text_mut(&key, &current_text, current.clone()) =
        script::format_setting_value(&staged.value);
    let result = scripts.commit_parameter_value(
        core,
        &key,
        &staged.selection,
        &staged.field,
        staged.value,
        current,
    );
    parameter_applied(scripts, request, &key, result)
}

pub(super) fn commit_parameter_validation<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
    profile: Option<&str>,
    kind: Option<CardKind>,
    validate_only: bool,
) -> Applied {
    let Some(staged) = scripts.take_staged_parameter_validation() else {
        return Applied::Rejected(Rejection::NotStaged, None);
    };
    let validated = scripts.validate_staged_parameter_validation(core, staged);
    let (key, selection, field, value, current) = match validated {
        Ok(validated) => validated,
        Err(error) => return Applied::Rejected(Rejection::NotApplicable, Some(error)),
    };
    if validate_only {
        return Applied::Done;
    }
    if key != ParameterEditKey::new(profile, &selection, &field)
        || kind.is_some_and(|kind| (kind == CardKind::Native) != selection.compiled_id().is_some())
    {
        return Applied::Rejected(Rejection::NotApplicable, None);
    }
    let result = scripts.commit_parameter_value(core, &key, &selection, &field, value, current);
    parameter_applied(scripts, request, &key, result)
}

fn parameter_applied(
    scripts: &mut Scripts,
    request: RequestId,
    key: &ParameterEditKey,
    result: Result<ParameterCommit, String>,
) -> Applied {
    #[cfg(not(any(feature = "js", feature = "luau")))]
    let _ = (scripts, request, key);
    match result {
        Ok(ParameterCommit::Submitted(operation) | ParameterCommit::Pending(operation)) => {
            Applied::Operation(operation)
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        Ok(ParameterCommit::PendingOperator) => {
            scripts.await_operator_setting_save(key, request);
            Applied::Later
        }
        Ok(ParameterCommit::Unchanged) => Applied::Done,
        Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error)),
    }
}

impl<Io> OperatorSession<Io> {
    /// The application's own rows: the catalogue, the parameters, the
    /// reload handshake and the operator's settings.
    pub(super) fn script_application_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: ScriptRow,
        request: RequestId,
        command: OperatorCommand,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        if !self.app_admitted(request) {
            return;
        }
        let mut models = surface.models();
        let applied = match models.scripts.as_deref_mut() {
            Some(scripts) => dispatch_application(self, scripts, row, request),
            None => Applied::Rejected(Rejection::NoModel, None),
        };
        self.settle_app(request, command, applied, submitted);
    }
}
