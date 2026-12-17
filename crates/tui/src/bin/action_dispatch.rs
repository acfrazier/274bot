//! Dispatch of app actions to the session.

use super::*;
use frontend_core::command::{FormCommand, ParametersCommand, ProfileCommand, ScriptsCommand};

#[cfg(any(feature = "js", feature = "luau"))]
use crate::app::ScriptCatalogAction;
use crate::app::{
    FleetAction, MapAction, MarkAction, ParamsAction, PathAction, ProfileAction, ScriptRunAction,
    ScriptSettingsAction, ScriptsAction, SessionAction, SettingsAction, TerminalAction,
};
pub(super) fn dispatch(session: &mut TuiSession, app: &mut TuiApp, action: AppAction) {
    match action {
        AppAction::Session(action) => dispatch_session(session, app, action),
        AppAction::Map(action) => dispatch_map(session, app, action),
        AppAction::Paths(action) => dispatch_path(session, app, action),
        AppAction::Marks(action) => dispatch_mark(session, app, action),
        AppAction::Fleet(action) => dispatch_fleet(session, app, action),
        AppAction::Scripts(action) => dispatch_scripts(session, app, action),
        AppAction::Settings(action) => dispatch_settings(session, app, action),
        AppAction::Profile(action) => dispatch_profile(session, app, action),
        AppAction::Params(action) => dispatch_params(session, app, action),
        AppAction::Terminal(action) => dispatch_terminal(session, app, action),
    }
}

fn dispatch_session(session: &mut TuiSession, app: &mut TuiApp, action: SessionAction) {
    match action {
        SessionAction::Quit => {
            #[cfg(feature = "live-harness")]
            if session.is_live_mode() {
                app.quit = true;
                return;
            }
            session.quit(app);
        }
        SessionAction::Refused(refusal) => dispatch_refused(session, app, refusal),
        SessionAction::Focus(name) => {
            session.focus(&name);
            session.clear_resolved_error(app);
        }
        SessionAction::Chat(action) => session.chat_send(app, action),
        SessionAction::Login => session.login(app),
        SessionAction::Logout => session.logout(app),
        SessionAction::MemoryRelog(name) => session.memory_relog_request(app, &name),
        SessionAction::MemoryRelogNow(name) => session.memory_relog_now(app, &name),
        SessionAction::Remove(name) => session.remove(app, &name),
    }
}

fn dispatch_map(session: &mut TuiSession, app: &mut TuiApp, action: MapAction) {
    match action {
        MapAction::MapOpen => {
            session.bind_map_context(app);
            session.open_map_catalogue(app);
        }
        MapAction::MapClose => {
            session.release_map_catalogue();
            app.map_reach = None;
            app.map_model.close();
        }
        MapAction::ArmWalk(tile) => session.arm_walk_on(app, tile),
        MapAction::WalkTile(tile) => session.wasd_walk(app, tile),
        MapAction::WalkNearest(tile) => session.view_walk(app, tile),
        MapAction::Op(target, operation) => session.view_op(app, target, operation),
        MapAction::Camera { yaw, pitch } => session.orbit_camera(app, yaw, pitch),
        MapAction::MapTeleport(tile) => session.map_teleport(app, tile),
        MapAction::MapWilderness(on) => session.set_special_areas(app, on),
    }
}

fn dispatch_path(session: &mut TuiSession, app: &mut TuiApp, action: PathAction) {
    match action {
        PathAction::MapWalkGroup => session.map_walk_group(app),
        PathAction::ReloadPaths => session.start_quester_paths_reload(app),
        PathAction::DismissPathsNotice => session.dismiss_paths_notice(app),
    }
}

fn dispatch_mark(session: &mut TuiSession, app: &mut TuiApp, action: MarkAction) {
    match action {
        MarkAction::SetMark(name, on) => session.set_mark(app, &name, on),
        MarkAction::MarkAll(identities) => session.mark_all(app, identities),
        MarkAction::ClearMarks => session.clear_marks(app),
        MarkAction::MarkFleet(op) => session.mark_fleet(app, op),
    }
}

fn dispatch_fleet(session: &mut TuiSession, app: &mut TuiApp, action: FleetAction) {
    match action {
        FleetAction::PickFleetCard(card) => session.pick_fleet_card(app, card),
        FleetAction::ReorderProfiles(op) => session.reorder_profiles(app, op),
        FleetAction::FleetFilter(edit) => session.set_fleet_filter(app, edit),
        FleetAction::SetFleetSort(order) => session.set_fleet_sort(app, order),
        FleetAction::PlanFleet(action) => session.plan_fleet_action(app, action, None),
        FleetAction::PickWorld(profile) => session.pick_world(app, profile),
        FleetAction::PlanSwitchWorld(profile, world) => session.plan_fleet_action(
            app,
            frontend_core::FleetAction::SwitchWorld(world),
            profile.as_deref(),
        ),
        FleetAction::RunFleetPlan(action) => session.run_fleet_plan(app, action),
        FleetAction::CancelFleetPlan => session.cancel_fleet_plan(app),
    }
}

fn dispatch_scripts(session: &mut TuiSession, app: &mut TuiApp, action: ScriptsAction) {
    match action {
        ScriptsAction::Runs(action) => dispatch_script_run(session, app, action),
        ScriptsAction::Settings(action) => dispatch_script_settings(session, app, action),
        #[cfg(any(feature = "js", feature = "luau"))]
        ScriptsAction::Catalog(action) => dispatch_script_catalog(session, app, action),
    }
}

fn dispatch_script_run(session: &mut TuiSession, app: &mut TuiApp, action: ScriptRunAction) {
    match action {
        ScriptRunAction::ScriptStart(sel) => session.script_start(app, &sel),
        ScriptRunAction::ScriptPause => session.script_toggle_pause(app),
        ScriptRunAction::ScriptStop => session.script_stop(app),
        ScriptRunAction::ScriptBrowse =>
        {
            #[cfg(feature = "js")]
            if app.script_browse_open {
                session.on_script_browse_open(app);
            }
        }
        ScriptRunAction::ScriptParams => session.open_params(app),
        #[cfg(feature = "js")]
        ScriptRunAction::ScriptReload => session.script_reload(app),
        #[cfg(feature = "js")]
        ScriptRunAction::ScriptReloadCancel => session.script_reload_cancel(app),
    }
}

fn dispatch_script_settings(
    session: &mut TuiSession,
    app: &mut TuiApp,
    action: ScriptSettingsAction,
) {
    match action {
        ScriptSettingsAction::ScriptSyncPrepare => session.prepare_settings_sync(app),
        ScriptSettingsAction::ScriptSyncApply => session.apply_settings_sync(app),
        ScriptSettingsAction::ScriptSyncCancel => submit_or_error(
            session,
            app,
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::CancelSettingsSync,
            )),
            Targets::Application,
        ),
        ScriptSettingsAction::ScriptRestartSettings => {
            #[cfg(feature = "js")]
            if !stage_start_catalog_root(session, app) {
                return;
            }
            restart_for_settings(session, app);
        }
        ScriptSettingsAction::ScriptRestartLater => submit_or_error(
            session,
            app,
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::DeferSettingsRestart,
            )),
            Targets::Application,
        ),
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
fn dispatch_script_catalog(
    session: &mut TuiSession,
    app: &mut TuiApp,
    action: ScriptCatalogAction,
) {
    match action {
        #[cfg(feature = "js")]
        ScriptCatalogAction::ScriptImportCatalog => {
            session.rs2b0t_catalog_open = true;
            session.rs2b0t_catalog_dir = app.rs2b0t_catalog_dir.clone();
            app.rs2b0t_catalog_open = true;
            app.catalog_list = crate::picker::ListCursor::default();
        }
        #[cfg(feature = "js")]
        ScriptCatalogAction::ScriptHideCatalog => {
            session.rs2b0t_catalog_open = false;
            app.rs2b0t_catalog_open = false;
        }
        #[cfg(feature = "js")]
        ScriptCatalogAction::ScriptDeferCatalog => session.defer_rs2b0t_catalog(app),
        #[cfg(feature = "js")]
        ScriptCatalogAction::ScriptUseCatalog => {
            let root = app.rs2b0t_catalog_dir.clone();
            session.rs2b0t_catalog_dir.clone_from(&root);
            match session.import_rs2b0t_catalog(app, &root) {
                Ok(_) => app.error = session.scripts.publish_load_failures(),
                Err(error) => app.catalog_import_failed(error),
            }
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        ScriptCatalogAction::ScriptLoad(path) => session.script_load(app, &path),
    }
}

fn dispatch_settings(session: &mut TuiSession, app: &mut TuiApp, action: SettingsAction) {
    match action {
        SettingsAction::AckBackground => session.ack_background_bots(app),
        SettingsAction::SkipTutorial => session.skip_tutorial(app),
        SettingsAction::SettingsDraftEdited(edit) => {
            apply_settings_edit(app, edit);
            submit_or_error(
                session,
                app,
                OperatorCommand::Profile(ProfileCommand::Form(FormCommand::EditProfileDraft(
                    frontend_core::command::ProfileDraftField::Settings,
                ))),
                Targets::Application,
            )
        }
    }
}

fn dispatch_profile(session: &mut TuiSession, app: &mut TuiApp, action: ProfileAction) {
    match action {
        #[cfg(feature = "js")]
        ProfileAction::ProfileImport(step) => session.profile_import(app, step),
        ProfileAction::OpenNewProfile => session.open_new_profile(app),
        ProfileAction::NewProfileKey(key) => session.new_profile_key(app, key),
    }
}

fn dispatch_params(session: &mut TuiSession, app: &mut TuiApp, action: ParamsAction) {
    match action {
        ParamsAction::ParamsKey(key) => {
            let action = session.params_key(app, key);
            dispatch(session, app, action);
        }
        ParamsAction::LoadoutsKey(key) => {
            session.loadouts_key(app, key);
        }
        ParamsAction::ServersKey(key) => {
            session.servers_key(app, key);
        }
    }
}

fn dispatch_terminal(session: &mut TuiSession, app: &mut TuiApp, action: TerminalAction) {
    match action {
        TerminalAction::SaveLog => session.save_log(app),
        TerminalAction::SetSessionLog(on) => session.set_session_log(app, on),
        TerminalAction::MouseCapture(on) => set_mouse_capture(on),
        TerminalAction::Batch(actions) => {
            for action in actions {
                dispatch(session, app, action);
            }
        }
        TerminalAction::None => {}
    }
}

fn dispatch_refused(session: &mut TuiSession, app: &mut TuiApp, refusal: crate::app::Refusal) {
    let bot = refusal.bot.as_deref();
    match refusal.command {
        Some(command) => {
            session.refuse_command(app, command, bot.as_slice(), refusal.need, &refusal.reason)
        }
        None => session.show_refusal(app, refusal.need, &refusal.reason),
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
        OperatorCommand::Scripts(ScriptsCommand::Parameters(
            ParametersCommand::RestartForSettings,
        )),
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
