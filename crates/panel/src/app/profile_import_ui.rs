//! The rs2b0t profile import controls of the Profiles window.

use super::*;
use frontend_core::command::{AccountCommand, CatalogCommand, ProfileCommand, ScriptsCommand};

#[cfg(feature = "js")]
const IMPORT_DELETE_POPUP: &str = "Delete the rs2b0t export file?";

/// The rs2b0t profile import in the editor pane (vault unlocked): export path, then a preview
/// (nothing is written until Import), then the report. The flow is frontend-core's, shared with
/// the TUI. Returns whether Enter asked for the preview.
#[cfg(feature = "js")]
pub(super) fn profile_import_body(ui: &Ui, session: &mut Session) -> bool {
    use frontend_core::rs2b0t_import::Stage;
    ui.text_colored(ACCENT, "Import rs2b0t profiles");
    let stage = session.profile_import.stage();
    let entered = match stage {
        Stage::Path => import_path_stage(ui, session),
        Stage::Preview => {
            import_preview_stage(ui, session);
            false
        }
        Stage::Report => {
            if !session.profile_import_settled {
                session.refresh_profile_import();
            }
            false
        }
    };
    if let Some(error) = session.profile_import.error() {
        ui.text_colored(ERROR, error);
    }
    if stage != Stage::Path {
        ui.separator();
        for line in &session.profile_import_lines {
            ui.text_wrapped(line);
        }
    }
    entered
}

#[cfg(feature = "js")]
/// The Path stage: the export file's path. An edit submits it; Enter asks
/// for the preview (the returned flag).
fn import_path_stage(ui: &Ui, session: &mut Session) -> bool {
    use frontend_core::rs2b0t_import::PROFILE_FILE_NAME;
    ui.text_wrapped(format!(
        "Path of the {PROFILE_FILE_NAME} file rs2b0t exported (its Settings → export). \
         The preview lists every account and setting before anything is written."
    ));
    ui.set_next_item_width(-1.0);
    let path_changed = ui
        .input_text("##rs2b0t-import-path", session.profile_import.path_mut())
        .hint(PROFILE_FILE_NAME)
        .enter_returns_true(true)
        .build();
    if path_changed {
        let _ = session.submit(
            OperatorCommand::Profile(ProfileCommand::Import(
                frontend_core::command::ImportCommand::EditProfileImportPath,
            )),
            Targets::Application,
        );
    }
    path_changed
}

#[cfg(feature = "js")]
/// The Preview stage: the conflict policy radios, the unusable-accounts
/// checkbox, and the plan's lines. Nothing is written until Import.
fn import_preview_stage(ui: &Ui, session: &mut Session) {
    use frontend_core::rs2b0t_import::ConflictPolicy;
    ui.text_disabled("Existing profiles:");
    let policy = session.profile_import.policy();
    let mut next = policy;
    let style = ui.clone_style();
    let radio = |label: &str| {
        ui.frame_height() + style.item_inner_spacing()[0] + ui.calc_text_size(label)[0]
    };
    let one_line = radio("Skip (keep them)") + style.item_spacing()[0] + radio("Overwrite")
        <= ui.content_region_avail()[0];
    if ui.radio_button("Skip (keep them)", policy == ConflictPolicy::Skip) {
        next = ConflictPolicy::Skip;
    }
    if one_line {
        ui.same_line();
    }
    if ui.radio_button("Overwrite", policy == ConflictPolicy::Overwrite) {
        next = ConflictPolicy::Overwrite;
    }
    if next != policy {
        let _ = session.submit(
            OperatorCommand::Profile(ProfileCommand::Import(
                frontend_core::command::ImportCommand::SetProfileImportPolicy(next),
            )),
            Targets::Application,
        );
    }
    let unusable = session
        .profile_import
        .plan()
        .map_or(0, |plan| plan.unusable());
    if unusable > 0 {
        let mut include = session.profile_import.include_unusable();
        if ui.checkbox("Import unusable accounts", &mut include) {
            let _ = session.submit(
                OperatorCommand::Profile(ProfileCommand::Import(
                    frontend_core::command::ImportCommand::SetProfileImportIncludeUnusable(include),
                )),
                Targets::Application,
            );
        }
    }
}

#[cfg(feature = "js")]
pub(super) fn profile_import_bar_height(ui: &Ui, width: f32) -> f32 {
    button_rows(ui, width) * ui.frame_height_with_spacing()
}

/// The import's buttons under its body, and the delete-file confirm.
#[cfg(feature = "js")]
pub(super) fn profile_import_bar(ui: &Ui, session: &mut Session, width: f32, entered: bool) {
    use frontend_core::rs2b0t_import::Stage;
    let (bw, stack) = scaled_button_row_layout(ui, width, 2);
    let (changed, closed) = match session.profile_import.stage() {
        Stage::Path => import_path_bar(ui, session, bw, PathBarState { stack, entered }),
        Stage::Preview => import_preview_bar(ui, session, bw, stack),
        Stage::Report => import_report_bar(ui, session, bw, stack),
    };
    if closed {
        return;
    }
    if changed {
        session.refresh_profile_import();
    }
}

#[cfg(feature = "js")]
/// The Path bar's inputs: whether the button row stacks and whether Enter
/// in the path field asked for the preview.
struct PathBarState {
    stack: bool,
    entered: bool,
}

#[cfg(feature = "js")]
/// The Path stage's buttons: Preview (or Enter) and Cancel. Returns
/// `(changed, closed)`.
fn import_path_bar(ui: &Ui, session: &mut Session, bw: f32, state: PathBarState) -> (bool, bool) {
    let mut changed = false;
    if ui.button_with_size("Preview", [bw, 0.0]) || state.entered {
        let _ = session.submit(
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ImportCatalog)),
            Targets::Application,
        );
        let _ = session.submit(
            OperatorCommand::Profile(ProfileCommand::Import(
                frontend_core::command::ImportCommand::PreviewProfileImport,
            )),
            Targets::Application,
        );
        changed = true;
    }
    if !state.stack {
        gap_line(ui);
    }
    if ui.button_with_size("Cancel##rs2b0t-import", [bw, 0.0]) {
        session.close_profile_import();
        return (changed, true);
    }
    (changed, false)
}

#[cfg(feature = "js")]
/// The Preview stage's buttons: Import and Back.
fn import_preview_bar(ui: &Ui, session: &mut Session, bw: f32, stack: bool) -> (bool, bool) {
    let mut changed = false;
    if ui.button_with_size("Import", [bw, 0.0]) {
        import_preview_action(session);
        changed = true;
    }
    if !stack {
        gap_line(ui);
    }
    if ui.button_with_size("Back##rs2b0t-import", [bw, 0.0]) {
        let _ = session.submit(
            OperatorCommand::Profile(ProfileCommand::Import(
                frontend_core::command::ImportCommand::ReturnToProfileImportPath,
            )),
            Targets::Application,
        );
        changed = true;
    }
    (changed, false)
}

#[cfg(feature = "js")]
/// Import: replan the preview against the current vault, then stage and
/// submit each planned account write. A refused replan is refused as the
/// preview it repeats.
fn import_preview_action(session: &mut Session) {
    match session
        .profile_import
        .prepare_confirmation(&session.core, &session.scripts)
    {
        Ok(()) => {
            let planned = session
                .profile_import
                .planned_writes()
                .map(|(index, name, command)| (index, name.to_owned(), command))
                .collect::<Vec<_>>();
            for (index, name, planned_command) in planned {
                let staged = if planned_command
                    == OperatorCommand::Profile(ProfileCommand::Account(
                        AccountCommand::CreateProfile,
                    )) {
                    session.profile_import.stage_create_account(index)
                } else if planned_command
                    == OperatorCommand::Profile(ProfileCommand::Account(
                        AccountCommand::SaveProfile,
                    ))
                {
                    session.profile_import.stage_save_account(index)
                } else {
                    session.refuse_command(
                        planned_command,
                        &[&name],
                        None,
                        &format!("Profile import account {name} has an unsupported writer."),
                    );
                    break;
                };
                if let Err(error) = staged {
                    session.refuse_command(planned_command, &[&name], None, &error.to_string());
                    break;
                }
                let targets = if planned_command
                    == OperatorCommand::Profile(ProfileCommand::Account(
                        AccountCommand::CreateProfile,
                    )) {
                    Targets::Application
                } else {
                    Targets::Profile(&name)
                };
                let _ = session.submit(planned_command, targets);
                session.profile_import.cancel_staged_account(index);
            }
        }
        Err(error) => session.refuse_command(
            OperatorCommand::Profile(ProfileCommand::Import(
                frontend_core::command::ImportCommand::PreviewProfileImport,
            )),
            &[],
            None,
            &error.to_string(),
        ),
    }
}

#[cfg(feature = "js")]
/// The Report stage's buttons: the delete-export confirm chain and Done.
/// Returns `(changed, closed)`.
fn import_report_bar(ui: &Ui, session: &mut Session, bw: f32, stack: bool) -> (bool, bool) {
    let mut changed = false;
    if session.profile_import.can_delete(&session.core) {
        if ui.button_with_size("Delete export file…", [bw, 0.0]) {
            session.import_delete_understood = false;
            let _ = session.submit(
                OperatorCommand::Profile(ProfileCommand::Import(
                    frontend_core::command::ImportCommand::SetProfileImportDeletePrompt(true),
                )),
                Targets::Application,
            );
            if session.profile_import.delete_asked() {
                ui.open_popup(IMPORT_DELETE_POPUP);
            }
        }
        if !stack {
            gap_line(ui);
        }
    }
    {
        let _saving = ui.begin_disabled_with_cond(session.import_writing());
        if ui.button_with_size("Done##rs2b0t-import", [bw, 0.0]) {
            session.close_profile_import();
            return (changed, true);
        }
    }
    let delete_prompt_asked = session.profile_import.delete_asked();
    let body = match session.profile_import.export_path() {
        Some(path) => format!(
            "Delete {}? It holds your rs2b0t passwords in plain text. This cannot be undone.",
            path.display()
        ),
        None => "Delete the export file?".into(),
    };
    if scary_confirm_popup(
        ui,
        IMPORT_DELETE_POPUP,
        &body,
        "Delete",
        &mut session.import_delete_understood,
    ) {
        let _ = session.submit(
            OperatorCommand::Profile(ProfileCommand::Import(
                frontend_core::command::ImportCommand::DeleteProfileImportExport,
            )),
            Targets::Application,
        );
        changed = true;
    } else if delete_prompt_asked && !ui.is_popup_open(IMPORT_DELETE_POPUP) {
        let _ = session.submit(
            OperatorCommand::Profile(ProfileCommand::Import(
                frontend_core::command::ImportCommand::SetProfileImportDeletePrompt(false),
            )),
            Targets::Application,
        );
    }
    (changed, false)
}
