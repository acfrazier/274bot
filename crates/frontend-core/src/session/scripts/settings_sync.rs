//! The settings copy a run's whole fleet takes: what it stages, the
//! whole-fleet prepare a loaded card goes through, and the apply every
//! member settles from.

use super::bulk::broadcast_script_result;
use super::rows::RowScope;
use super::*;

/// Copy the staged settings across the run and file one outcome per member.
pub(super) fn dispatch_settings_sync<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    kind: CardKind,
    scope: RowScope<'_>,
) -> Vec<(String, Applied)> {
    let Some(staged) = scripts.take_staged_sync_command() else {
        return broadcast_script_result(scope.names, Applied::Rejected(Rejection::NotStaged, None));
    };
    if (kind == CardKind::Native) != staged.selection.compiled_id().is_some() {
        return broadcast_script_result(
            scope.names,
            Applied::Rejected(Rejection::NotApplicable, None),
        );
    }
    match staged.command {
        SyncCommandInput::Prepare if matches!(scope.targets, Targets::Marked) => {
            prepare_marked_sync(
                core,
                scripts,
                scope.names,
                scope.marks,
                &staged.source,
                &staged.selection,
            )
        }
        SyncCommandInput::Prepare => prepare_fleet_sync(
            core,
            scripts,
            scope.names,
            &staged.source,
            &staged.selection,
        ),
        SyncCommandInput::Apply => apply_fleet_sync(core, scripts, scope.names),
    }
}

/// Prepare the copy the fleet's shown marks name.
fn prepare_marked_sync<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    names: &[String],
    marks: Option<&MarkedSelection>,
    source: &str,
    selection: &ScriptChoice,
) -> Vec<(String, Applied)> {
    let Some(marks) = marks else {
        return broadcast_script_result(names, Applied::Rejected(Rejection::NoModel, None));
    };
    let applied =
        match crate::marked::prepare_apply_settings_marked(marks, core, scripts, source, selection)
        {
            Ok(_) => Applied::Done,
            Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error)),
        };
    broadcast_script_result(names, applied)
}

/// Prepare the copy over the whole fleet: the compiled card directly, a
/// loaded JS or Luau card through its metadata.
fn prepare_fleet_sync<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    names: &[String],
    source: &str,
    selection: &ScriptChoice,
) -> Vec<(String, Applied)> {
    let applied = if let Some(id) = selection.compiled_id() {
        match scripts.prepare_compiled_settings_sync(core, source, id, None) {
            Ok(_) => Applied::Done,
            Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error)),
        }
    } else {
        #[cfg(any(feature = "js", feature = "luau"))]
        {
            prepare_loaded_sync(core, scripts, source, selection)
        }
        #[cfg(not(any(feature = "js", feature = "luau")))]
        {
            Applied::Rejected(
                Rejection::NotApplicable,
                Some(
                    script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                        .to_string(),
                ),
            )
        }
    };
    broadcast_script_result(names, applied)
}

/// Prepare a loaded JS or Luau card's copy through its browsed metadata.
#[cfg(any(feature = "js", feature = "luau"))]
fn prepare_loaded_sync<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    source: &str,
    selection: &ScriptChoice,
) -> Applied {
    if let script::ScriptSel::Loaded(script_source, lookup) = selection.as_script() {
        let metadata = scripts.browse_card(selection).and_then(|card| {
            let path = card.path()?;
            let name = if card.kind() == crate::scripts::CardRuntime::Luau {
                lookup.as_str()
            } else {
                card.name()
            };
            Some((name.to_owned(), path.to_path_buf()))
        });
        match metadata {
            Some((name, path)) => {
                scripts.prepare_settings_sync(
                    core,
                    source,
                    crate::scripts::CardSource::from_script(*script_source),
                    &name,
                    &path,
                );
                Applied::Done
            }
            None => Applied::Rejected(
                Rejection::NotApplicable,
                Some("script card is unavailable".into()),
            ),
        }
    } else {
        Applied::Rejected(Rejection::NotApplicable, None)
    }
}

/// Apply the prepared copy: every member settles from the copy's own
/// outcome for it.
fn apply_fleet_sync<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    names: &[String],
) -> Vec<(String, Applied)> {
    let source = scripts
        .prepared_settings_sync()
        .map(|scope| scope.source().to_owned());
    match scripts.apply_settings_sync(core) {
        // A member settles from the copy's own outcome for it, under the
        // name the copy wrote (a planned copy follows a rename).
        Ok(operation) => names
            .iter()
            .map(|name| {
                let copied = copy_settled_under(core, operation, name);
                let applied = if source.as_deref() == Some(name.as_str()) {
                    Applied::Done
                } else if copied {
                    Applied::Operation(operation)
                } else {
                    Applied::Skipped(SkipReason::NotReady)
                };
                (name.clone(), applied)
            })
            .collect(),
        Err(error) => broadcast_script_result(
            names,
            Applied::Rejected(Rejection::NotApplicable, Some(error)),
        ),
    }
}

/// Whether the copy's own outcome settled under this member's name.
fn copy_settled_under<Io>(
    core: &OperatorSession<Io>,
    operation: crate::operations::OperationId,
    name: &str,
) -> bool {
    core.operations
        .get(operation)
        .is_some_and(|report| report.outcome(name).is_some())
}
