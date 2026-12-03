//! Dispatch of app actions to the session.

use super::*;

/// Route one [`AppAction`] onto the session: map walks arm through the
/// core's walk arms, chat and manual walks go through its slot accessors,
/// script actions dispatch the shared script coordinator, and the settings
/// popup persists on the next pump.
pub(super) fn dispatch(session: &mut TuiSession, app: &mut TuiApp, action: AppAction) {
    match action {
        AppAction::Quit if session.is_live_mode() => app.quit = true,
        AppAction::Quit => session.quit(app),
        AppAction::Refused(refusal) => {
            let bot = refusal.bot.as_deref();
            match refusal.command {
                Some(command) => session.refuse_command(
                    app,
                    command,
                    bot.as_slice(),
                    refusal.need,
                    &refusal.reason,
                ),
                None => session.show_refusal(app, refusal.need, &refusal.reason),
            }
        }
        AppAction::Focus(name) => {
            session.focus(&name);
            session.clear_resolved_error(app);
        }
        AppAction::MapOpen => {
            session.bind_map_context(app);
            session.open_map_catalogue(app);
        }
        AppAction::MapClose => {
            session.release_map_catalogue();
            app.map_reach = None;
            app.map_model.close();
        }
        AppAction::ArmWalk(tile) => session.arm_walk_on(app, tile),
        AppAction::MapWalkGroup => session.map_walk_group(app),
        AppAction::WalkTile(tile) => session.wasd_walk(app, tile),
        AppAction::MapTeleport(tile) => session.map_teleport(app, tile),
        AppAction::ReloadPaths => session.start_quester_paths_reload(app),
        AppAction::DismissPathsNotice => session.dismiss_paths_notice(app),
        AppAction::SetMark(name, on) => session.set_mark(app, &name, on),
        AppAction::MarkAll(identities) => session.mark_all(app, identities),
        AppAction::ClearMarks => session.clear_marks(app),
        AppAction::MarkFleet(op) => session.mark_fleet(app, op),
        AppAction::PickFleetCard(card) => session.pick_fleet_card(app, card),
        AppAction::ReorderProfiles(op) => session.reorder_profiles(app, op),
        AppAction::FleetFilter(edit) => session.set_fleet_filter(app, edit),
        AppAction::SetFleetSort(order) => session.set_fleet_sort(app, order),
        AppAction::SaveLog => session.save_log(app),
        AppAction::SetSessionLog(on) => session.set_session_log(app, on),
        AppAction::MapWilderness(on) => session.set_special_areas(app, on),
        AppAction::Chat(action) => session.chat_send(app, action),
        AppAction::Login => session.login(app),
        AppAction::Logout => session.logout(app),
        AppAction::MemoryRelog(name) => session.memory_relog_request(app, &name),
        AppAction::MemoryRelogNow(name) => session.memory_relog_now(app, &name),
        AppAction::Remove(name) => session.remove(app, &name),
        AppAction::ScriptParams => session.open_params(app),
        AppAction::ScriptStart(sel) => session.script_start(app, &sel),
        AppAction::ScriptPause => session.script_toggle_pause(app),
        AppAction::ScriptStop => session.script_stop(app),
        AppAction::ScriptBrowse =>
        {
            #[cfg(feature = "js")]
            if app.script_browse_open {
                session.on_script_browse_open(app);
            }
        }
        #[cfg(feature = "js")]
        AppAction::ScriptImportCatalog => {
            session.rs2b0t_catalog_open = true;
            session.rs2b0t_catalog_dir = app.rs2b0t_catalog_dir.clone();
            app.rs2b0t_catalog_open = true;
            app.catalog_sel = 0;
        }
        #[cfg(feature = "js")]
        AppAction::ScriptDeferCatalog => session.defer_rs2b0t_catalog(app),
        #[cfg(feature = "js")]
        AppAction::ScriptUseCatalog => {
            let root = app.rs2b0t_catalog_dir.clone();
            session.rs2b0t_catalog_dir.clone_from(&root);
            app.error = match session.import_rs2b0t_catalog(app, &root) {
                Ok(_) => session.scripts.publish_load_failures(),
                Err(error) => Some(error),
            };
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        AppAction::ScriptLoad(path) => session.script_load(app, &path),
        AppAction::Luau(action) => session.set_luau_setting(app, action),
        AppAction::PlanFleet(action) => session.plan_fleet_action(app, action, None),
        AppAction::PickWorld(profile) => session.pick_world(app, profile),
        AppAction::PlanSwitchWorld(profile, world) => session.plan_fleet_action(
            app,
            frontend_core::FleetAction::SwitchWorld(world),
            profile.as_deref(),
        ),
        AppAction::RunFleetPlan(action) => session.run_fleet_plan(app, action),
        AppAction::CancelFleetPlan => session.cancel_fleet_plan(app),
        #[cfg(feature = "js")]
        AppAction::ScriptReload => session.script_reload(app),
        #[cfg(feature = "js")]
        AppAction::ScriptReloadCancel => session.script_reload_cancel(app),
        AppAction::ScriptSyncPrepare => session.prepare_settings_sync(app),
        AppAction::ScriptSyncApply => session.apply_settings_sync(app),
        AppAction::ScriptSyncCancel => {
            if let Err(error) = session.submit_with(
                app,
                OperatorCommand::CancelSettingsSync,
                Targets::Application,
            ) {
                app.error = Some(error);
            }
        }
        AppAction::ScriptRestartSettings => {
            #[cfg(feature = "js")]
            {
                match session.start_catalog_root() {
                    Ok(root) => session.scripts.stage_start_catalog_root(root),
                    Err(error) => {
                        app.error = Some(error);
                        return;
                    }
                }
            }
            if let Err(error) = session.submit_with(
                app,
                OperatorCommand::RestartForSettings,
                Targets::Application,
            ) {
                app.error = Some(error);
            }
            session.apply_script_notice(app);
        }
        AppAction::ScriptRestartLater => {
            if let Err(error) = session.submit_with(
                app,
                OperatorCommand::DeferSettingsRestart,
                Targets::Application,
            ) {
                app.error = Some(error);
            }
        }
        AppAction::AckBackground => session.ack_background_bots(app),
        AppAction::SkipTutorial => session.skip_tutorial(app),
        AppAction::SettingsDraftEdited(edit) => {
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
            if let Err(error) = session.submit_with(
                app,
                OperatorCommand::EditProfileDraft(
                    frontend_core::command::ProfileDraftField::Settings,
                ),
                Targets::Application,
            ) {
                app.error = Some(error);
            }
        }
        #[cfg(feature = "js")]
        AppAction::ProfileImport(action) => session.profile_import(app, action),
        AppAction::OpenNewProfile => session.open_new_profile(app),
        AppAction::NewProfileKey(key) => session.new_profile_key(app, key),
        AppAction::ParamsKey(key) => {
            let action = session.params_key(app, key);
            dispatch(session, app, action);
        }
        AppAction::LoadoutsKey(key) => {
            session.loadouts_key(app, key);
        }
        AppAction::ServersKey(key) => {
            session.servers_key(app, key);
        }
        AppAction::MouseCapture(on) => set_mouse_capture(on),
        AppAction::Batch(actions) => {
            for action in actions {
                dispatch(session, app, action);
            }
        }
        AppAction::None => {}
    }
}
