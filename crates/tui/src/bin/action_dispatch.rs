//! Dispatch of app actions to the session.

use super::*;

/// Route one [`AppAction`] onto the session: map walks arm through the
/// core's walk arms, chat and manual walks go through its slot accessors,
/// script actions dispatch the shared script coordinator, and the settings
/// popup persists on the next pump.
pub(super) fn dispatch(session: &mut TuiSession, app: &mut TuiApp, action: AppAction) {
    if let AppAction::Batch(actions) = action {
        for action in actions {
            dispatch(session, app, action);
        }
        return;
    }
    if let AppAction::PickFleetCard(card) = action {
        session.pick_fleet_card(app, card);
        return;
    }
    dispatch_quit(session, app, &action);
    dispatch_refused(session, app, &action);
    dispatch_map(session, app, &action);
    dispatch_paths(session, app, &action);
    dispatch_marks(session, app, &action);
    dispatch_fleet(session, app, &action);
    dispatch_fleet2(session, app, &action);
    dispatch_script_run(session, app, &action);
    dispatch_scripts(session, app, &action);
    dispatch_scripts2(session, app, &action);
    dispatch_script_load(session, app, &action);
    dispatch_settings(session, app, &action);
    dispatch_restart(session, app, &action);
    dispatch_settings_draft(session, app, &action);
    dispatch_profile(session, app, &action);
    dispatch_params(session, app, &action);
    dispatch_session(session, app, &action);
    dispatch_memory(session, app, &action);
}

fn dispatch_quit(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        #[cfg(feature = "live-harness")]
        AppAction::Quit if session.is_live_mode() => app.quit = true,
        AppAction::Quit => session.quit(app),
        AppAction::Focus(name) => {
            session.focus(name);
            session.clear_resolved_error(app);
        }
        AppAction::None => {}
        _ => {}
    }
}

fn dispatch_refused(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    let AppAction::Refused(refusal) = action else {
        return;
    };
    let bot = refusal.bot.as_deref();
    match &refusal.command {
        Some(command) => session.refuse_command(
            app,
            *command,
            bot.as_slice(),
            refusal.need.clone(),
            &refusal.reason,
        ),
        None => session.show_refusal(app, refusal.need.clone(), &refusal.reason),
    }
}

fn dispatch_map(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::MapOpen => {
            session.bind_map_context(app);
            session.open_map_catalogue(app);
        }
        AppAction::MapClose => {
            session.release_map_catalogue();
            app.map_reach = None;
            app.map_model.close();
        }
        AppAction::ArmWalk(tile) => session.arm_walk_on(app, *tile),
        AppAction::WalkTile(tile) => session.wasd_walk(app, *tile),
        AppAction::WalkNearest(tile) => session.view_walk(app, *tile),
        AppAction::Op(target, operation) => session.view_op(app, *target, *operation),
        AppAction::Camera { yaw, pitch } => session.orbit_camera(app, *yaw, *pitch),
        AppAction::MapTeleport(tile) => session.map_teleport(app, *tile),
        AppAction::MapWilderness(on) => session.set_special_areas(app, *on),
        _ => {}
    }
}

fn dispatch_paths(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::MapWalkGroup => session.map_walk_group(app),
        AppAction::ReloadPaths => session.start_quester_paths_reload(app),
        AppAction::DismissPathsNotice => session.dismiss_paths_notice(app),
        _ => {}
    }
}

fn dispatch_marks(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::SetMark(name, on) => session.set_mark(app, name, *on),
        AppAction::MarkAll(identities) => session.mark_all(app, identities.clone()),
        AppAction::ClearMarks => session.clear_marks(app),
        AppAction::MarkFleet(op) => session.mark_fleet(app, *op),
        _ => {}
    }
}

fn dispatch_fleet(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::ReorderProfiles(op) => session.reorder_profiles(app, *op),
        AppAction::FleetFilter(edit) => session.set_fleet_filter(app, *edit),
        AppAction::SetFleetSort(order) => session.set_fleet_sort(app, *order),
        AppAction::PlanFleet(action) => session.plan_fleet_action(app, *action, None),
        _ => {}
    }
}

fn dispatch_fleet2(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::PickWorld(profile) => session.pick_world(app, profile.clone()),
        AppAction::PlanSwitchWorld(profile, world) => session.plan_fleet_action(
            app,
            frontend_core::FleetAction::SwitchWorld(*world),
            profile.as_deref(),
        ),
        AppAction::RunFleetPlan(action) => session.run_fleet_plan(app, *action),
        AppAction::CancelFleetPlan => session.cancel_fleet_plan(app),
        _ => {}
    }
}

/// The script run controls, handled in every feature build.
fn dispatch_script_run(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::ScriptParams => session.open_params(app),
        AppAction::ScriptStart(sel) => session.script_start(app, sel),
        AppAction::ScriptPause => session.script_toggle_pause(app),
        AppAction::ScriptStop => session.script_stop(app),
        _ => {}
    }
}

#[cfg(feature = "js")]
fn dispatch_scripts(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    if matches!(action, AppAction::ScriptDeferCatalog) {
        session.defer_rs2b0t_catalog(app);
    }
}

#[cfg(feature = "js")]
fn dispatch_scripts2(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::ScriptBrowse => {
            if app.script_browse_open {
                session.on_script_browse_open(app);
            }
        }
        AppAction::ScriptImportCatalog => {
            session.rs2b0t_catalog_open = true;
            session.rs2b0t_catalog_dir = app.rs2b0t_catalog_dir.clone();
            app.rs2b0t_catalog_open = true;
            app.catalog_list = crate::picker::ListCursor::default();
        }
        AppAction::ScriptHideCatalog => {
            session.rs2b0t_catalog_open = false;
            app.rs2b0t_catalog_open = false;
        }
        AppAction::ScriptUseCatalog => {
            let root = app.rs2b0t_catalog_dir.clone();
            session.rs2b0t_catalog_dir.clone_from(&root);
            match session.import_rs2b0t_catalog(app, &root) {
                Ok(_) => app.error = session.scripts.publish_load_failures(),
                Err(error) => app.catalog_import_failed(error),
            }
        }
        _ => {}
    }
}

#[cfg(not(feature = "js"))]
fn dispatch_scripts(session: &mut TuiSession, app: &mut TuiApp, _action: &AppAction) {
    let _ = (session, app);
}

#[cfg(not(feature = "js"))]
fn dispatch_scripts2(session: &mut TuiSession, app: &mut TuiApp, _action: &AppAction) {
    let _ = (session, app);
}

fn dispatch_script_load(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    #[cfg(not(any(feature = "js", feature = "luau")))]
    let _ = (&session, &app);
    match action {
        #[cfg(any(feature = "js", feature = "luau"))]
        AppAction::ScriptLoad(path) => session.script_load(app, path),
        #[cfg(feature = "js")]
        AppAction::ScriptReload => session.script_reload(app),
        #[cfg(feature = "js")]
        AppAction::ScriptReloadCancel => session.script_reload_cancel(app),
        _ => {}
    }
}

fn dispatch_settings(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::ScriptSyncPrepare => session.prepare_settings_sync(app),
        AppAction::ScriptSyncApply => session.apply_settings_sync(app),
        AppAction::ScriptSyncCancel => submit_or_error(
            session,
            app,
            OperatorCommand::CancelSettingsSync,
            Targets::Application,
        ),
        AppAction::AckBackground => session.ack_background_bots(app),
        AppAction::SkipTutorial => session.skip_tutorial(app),
        _ => {}
    }
}

fn dispatch_restart(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::ScriptRestartSettings => {
            #[cfg(feature = "js")]
            if !stage_start_catalog_root(session, app) {
                return;
            }
            restart_for_settings(session, app);
        }
        AppAction::ScriptRestartLater => submit_or_error(
            session,
            app,
            OperatorCommand::DeferSettingsRestart,
            Targets::Application,
        ),
        _ => {}
    }
}

#[cfg(feature = "js")]
fn stage_start_catalog_root(session: &mut TuiSession, app: &mut TuiApp) -> bool {
    match session.start_catalog_root() {
        Ok(root) => {
            session.scripts.stage_start_catalog_root(root);
            true
        }
        Err(error) => {
            app.error = Some(error);
            false
        }
    }
}

fn restart_for_settings(session: &mut TuiSession, app: &mut TuiApp) {
    if let Err(error) = session.submit_with(
        app,
        OperatorCommand::RestartForSettings,
        Targets::Application,
    ) {
        app.error = Some(error);
    }
    session.apply_script_notice(app);
}

fn submit_or_error(
    session: &mut TuiSession,
    app: &mut TuiApp,
    command: OperatorCommand,
    targets: Targets<'_>,
) {
    if let Err(error) = session.submit_with(app, command, targets) {
        app.error = Some(error);
    }
}

fn dispatch_settings_draft(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    let AppAction::SettingsDraftEdited(edit) = action else {
        return;
    };
    apply_settings_edit(app, *edit);
    submit_or_error(
        session,
        app,
        OperatorCommand::EditProfileDraft(frontend_core::command::ProfileDraftField::Settings),
        Targets::Application,
    )
}

fn apply_settings_edit(app: &mut TuiApp, edit: crate::settings::SettingsEdit) {
    match edit {
        crate::settings::SettingsEdit::RandomEvents(value) => {
            *app.settings.random_events_mut() = value;
        }
        crate::settings::SettingsEdit::LampSkill(skill) => {
            *app.settings.lamp_skill_mut() = skill.into();
        }
        crate::settings::SettingsEdit::LampAuto(value) => {
            *app.settings.lamp_auto_mut() = value;
        }
        crate::settings::SettingsEdit::RandomEventPolicy { event, policy } => {
            app.settings.set_random_event_policy(event, policy);
        }
        crate::settings::SettingsEdit::Lowmem(value) => {
            *app.settings.lowmem_mut() = value;
        }
        crate::settings::SettingsEdit::CurePoison(value) => {
            app.settings.survival_mut().set_cure_poison(value);
        }
    }
}

#[cfg(feature = "js")]
fn dispatch_profile(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::ProfileImport(step) => session.profile_import(app, step.clone()),
        AppAction::OpenNewProfile => session.open_new_profile(app),
        AppAction::NewProfileKey(key) => session.new_profile_key(app, *key),
        _ => {}
    }
}

#[cfg(not(feature = "js"))]
fn dispatch_profile(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::OpenNewProfile => session.open_new_profile(app),
        AppAction::NewProfileKey(key) => session.new_profile_key(app, *key),
        _ => {}
    }
}

fn dispatch_params(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::ParamsKey(key) => {
            let action = session.params_key(app, *key);
            dispatch(session, app, action);
        }
        AppAction::LoadoutsKey(key) => {
            session.loadouts_key(app, *key);
        }
        AppAction::ServersKey(key) => {
            session.servers_key(app, *key);
        }
        AppAction::MouseCapture(on) => set_mouse_capture(*on),
        _ => {}
    }
}

fn dispatch_session(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::Login => session.login(app),
        AppAction::Logout => session.logout(app),
        AppAction::Chat(action) => session.chat_send(app, *action),
        AppAction::SaveLog => session.save_log(app),
        AppAction::SetSessionLog(on) => session.set_session_log(app, *on),
        _ => {}
    }
}

fn dispatch_memory(session: &mut TuiSession, app: &mut TuiApp, action: &AppAction) {
    match action {
        AppAction::MemoryRelog(name) => session.memory_relog_request(app, name),
        AppAction::MemoryRelogNow(name) => session.memory_relog_now(app, name),
        AppAction::Remove(name) => session.remove(app, name),
        _ => {}
    }
}
