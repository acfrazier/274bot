//! Script parameter, loadout and server modals: key handling and settings sync.

use super::*;
use crate::app::TerminalAction;
use frontend_core::command::{LoadoutCommand, ParametersCommand, ScriptsCommand, ServerCommand};

impl TuiSession {
    fn params_bag(
        &mut self,
        app: &TuiApp,
        profile: &str,
    ) -> Result<serde_json::Map<String, serde_json::Value>, String> {
        let selection = app
            .params_card()
            .ok_or_else(|| "parameters unavailable".to_owned())?;
        if let Some(id) = selection.compiled_id() {
            return self
                .scripts
                .compiled_edit_bag(&self.core, Some(profile), id);
        }
        self.scripts
            .merged_selection_bag(&self.core, Some(profile), &selection)
    }

    /// Open the params popup over the focused profile's bag for the card.
    pub(super) fn open_params(&mut self, app: &mut TuiApp) {
        let Some(profile) = app.focused_name() else {
            self.refuse_command(
                app,
                OperatorCommand::Scripts(ScriptsCommand::Parameters(
                    ParametersCommand::SaveScriptSettings(frontend_core::command::CardKind::Native),
                )),
                &[],
                Unavailable::NoFocusedBot.need(),
                "parameters: no focused profile",
            );
            return;
        };
        match self.params_bag(app, &profile) {
            Ok(bag) => app.open_script_params(bag),
            Err(error) => app.error = Some(error),
        }
        self.apply_script_notice(app);
    }

    /// One key into the params popup: edits become typed settings rows on
    /// the focused profile.
    pub(super) fn params_key(
        &mut self,
        app: &mut TuiApp,
        key: crossterm::event::KeyEvent,
    ) -> AppAction {
        let (Some(profile), Some(selection)) = (app.focused_name(), app.params_card()) else {
            app.params_state.open = false;
            return AppAction::Terminal(TerminalAction::None);
        };
        let was_open = app.params_state.open;
        let was_editing = app.params_state.editing;
        let old_params_state = app.params_state.clone();
        let mut pending_setting = None;
        let action = {
            let data = self.bound().and_then(|profile| profile.game_data());
            let mut commit =
                |field: &str, value: serde_json::Value, current: Option<serde_json::Value>| {
                    pending_setting = Some((field.to_owned(), value, current));
                    Ok(())
                };
            app.params_on_key(&mut commit, self.loadouts.store(), data.as_deref(), key)
        };
        if let Some((field, value, current)) = pending_setting {
            save_param_setting(
                self,
                app,
                ParamSave {
                    profile: &profile,
                    selection: &selection,
                    rollback: &old_params_state,
                    field,
                    value,
                    current,
                },
            );
        }
        if key.code == crossterm::event::KeyCode::Esc
            && was_open
            && (!app.params_state.open || (was_editing && !app.params_state.editing))
        {
            discard_param_edit(self, app, &profile, &selection);
        }
        self.apply_script_notice(app);
        action
    }

    /// A key for the loadouts popup, when it is open: the popup's cursor and
    /// text rows take the key, and what it asks of the loadout form is
    /// staged and submitted as that row. `false` when the popup is closed.
    pub(super) fn loadouts_key(
        &mut self,
        app: &mut TuiApp,
        key: crossterm::event::KeyEvent,
    ) -> bool {
        if !app.loadouts_state.open {
            return false;
        }
        self.loadouts_opened(app);
        app.loadouts_state.initialize_if_needed(&self.loadouts);
        let generation = self.loadouts.generation();
        let count = self.loadouts.loadouts().len();
        match app.loadouts_state.on_key(key, count) {
            LoadoutsIntent::None => {}
            LoadoutsIntent::SelectNext => {
                self.loadouts
                    .stage_selection((self.loadouts.selected() + 1) % count);
                self.submit_loadout(app, OperatorCommand::Loadout(LoadoutCommand::SelectLoadout));
            }
            LoadoutsIntent::Save => {
                self.loadouts.stage_draft(app.loadouts_state.text_loadout());
                self.submit_loadout(app, OperatorCommand::Loadout(LoadoutCommand::SaveLoadout));
            }
            LoadoutsIntent::Create => {
                self.submit_loadout(app, OperatorCommand::Loadout(LoadoutCommand::CreateLoadout))
            }
            LoadoutsIntent::Duplicate => {
                self.submit_loadout(
                    app,
                    OperatorCommand::Loadout(LoadoutCommand::DuplicateLoadout),
                );
            }
            LoadoutsIntent::Delete => {
                self.submit_loadout(app, OperatorCommand::Loadout(LoadoutCommand::DeleteLoadout))
            }
        }
        if self.loadouts.generation() != generation {
            app.loadouts_state.fill(&self.loadouts);
        }
        true
    }

    /// The loadouts popup was opened since the last look: select its first
    /// loadout and fill the text rows from it.
    pub(super) fn loadouts_opened(&mut self, app: &mut TuiApp) {
        if !std::mem::take(&mut app.loadouts_state.reopened) {
            return;
        }
        self.loadouts.stage_selection(0);
        self.submit_loadout(app, OperatorCommand::Loadout(LoadoutCommand::SelectLoadout));
        app.loadouts_state.fill(&self.loadouts);
    }

    /// Submit `command` for the loadout form. What the row did is the
    /// form's status line; a refused command shows on the message line.
    fn submit_loadout(&mut self, app: &mut TuiApp, command: OperatorCommand) {
        if let Err(error) = self.submit_raw(command, Targets::Application) {
            app.error = Some(error.to_string());
        }
    }

    pub(super) fn servers_opened(&mut self, app: &mut TuiApp) {
        if !app.servers_state.open {
            return;
        }
        if let Some(roster) = self.core.server_roster() {
            app.servers_state.sync_from_roster_if_changed(roster);
        }
    }

    pub(super) fn servers_key(
        &mut self,
        app: &mut TuiApp,
        key: crossterm::event::KeyEvent,
    ) -> bool {
        if !app.servers_state.open {
            return false;
        }
        if app.servers_state.target_name.is_empty() {
            refill_servers(self, app);
        }
        let server_count = self
            .core
            .server_roster()
            .map_or(0, |roster| roster.servers().servers.len());
        let available_presets = self.core.server_roster_available_presets();
        match app
            .servers_state
            .on_key(key, server_count, available_presets.len())
        {
            ServersIntent::None | ServersIntent::CyclePreset => {}
            ServersIntent::SelectNext => refill_servers(self, app),
            ServersIntent::SaveEdit => servers_save_edit(self, app),
            ServersIntent::AddCustom => servers_add_custom(self, app),
            ServersIntent::Remove => servers_remove(self, app),
            ServersIntent::AddPreset => servers_add_preset(self, app, &available_presets),
        }
        true
    }

    fn submit_server_roster(&mut self, app: &mut TuiApp, command: OperatorCommand) {
        if let Err(error) = self.submit_raw(command, Targets::Application) {
            app.error = Some(error.to_string());
        }
    }

    /// Re-read the params popup's bag from the focused profile.
    pub(super) fn refresh_params_bag(&mut self, app: &mut TuiApp) {
        let Some(profile) = app.focused_name() else {
            return;
        };
        match self.params_bag(app, &profile) {
            Ok(bag) => app.params_bag = bag,
            Err(error) => app.error = Some(error),
        }
    }

    /// Keep terminal write errors beside the field that submitted them.
    pub(super) fn refresh_params_errors(&mut self, app: &mut TuiApp) {
        if !app.params_state.open {
            return;
        }
        let (Some(profile), Some(selection)) = (app.focused_name(), app.params_card()) else {
            return;
        };
        app.params_state.save_errors.retain(|(field, _)| {
            self.scripts
                .parameter_text_error_for(Some(&profile), &selection, field)
                .is_some()
        });
        let mut changed = false;
        for def in app.params_schema.as_ref().iter() {
            let Some(error) =
                self.scripts
                    .parameter_text_error_for(Some(&profile), &selection, def.id())
            else {
                continue;
            };
            if let Some((_, kept)) = app
                .params_state
                .save_errors
                .iter_mut()
                .find(|(field, _)| field == def.id())
            {
                if kept != error {
                    error.clone_into(kept);
                    changed = true;
                }
            } else {
                app.params_state
                    .save_errors
                    .push((def.id().to_owned(), error.to_owned()));
                changed = true;
            }
        }
        #[cfg(feature = "js")]
        refresh_value_issues(self, app, &selection);
        if changed {
            self.refresh_params_bag(app);
        }
    }

    /// Freeze Apply to all for the params popup's card and ask to confirm.
    pub(super) fn prepare_settings_sync(&mut self, app: &mut TuiApp) {
        let Some(profile) = app.focused_name() else {
            return;
        };
        let Some(selection) = app.params_card() else {
            app.error = Some("parameters unavailable".into());
            return;
        };
        let kind = if selection.compiled_id().is_some() {
            frontend_core::command::CardKind::Native
        } else {
            frontend_core::command::CardKind::Script
        };
        self.scripts
            .stage_settings_sync_prepare(&profile, &selection);
        match self.submit_with(
            app,
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::ApplySettingsToMarked(kind),
            )),
            Targets::Profile(&profile),
        ) {
            Ok(_) => match self.scripts.prepared_settings_sync() {
                Some(scope) => {
                    app.params_state.sync_prompt =
                        Some(format!("{} y apply · n cancel", scope.prompt()));
                }
                None => app.error = Some("Apply to all: nothing prepared".into()),
            },
            Err(error) => app.error = Some(error),
        }
        self.apply_script_notice(app);
    }

    pub(super) fn apply_settings_sync(&mut self, app: &mut TuiApp) {
        app.params_state.sync_prompt = None;
        if let Some(kind) = self.scripts.stage_settings_sync_apply() {
            if let Err(error) = self.submit_with(
                app,
                OperatorCommand::Scripts(ScriptsCommand::Parameters(
                    ParametersCommand::ApplySettingsToMarked(kind),
                )),
                Targets::Everyone,
            ) {
                app.error = Some(error);
            }
        } else {
            app.error = Some("Apply to all: nothing prepared".into());
        }
        app.params_state.report = self
            .scripts
            .last_settings_sync()
            .map(|report| report.summary().to_string());
        self.apply_script_notice(app);
    }
}

struct ParamSave<'a> {
    profile: &'a str,
    selection: &'a ScriptChoice,
    rollback: &'a crate::script_params::ParamsState,
    field: String,
    value: serde_json::Value,
    current: Option<serde_json::Value>,
}

fn save_param_setting(session: &mut TuiSession, app: &mut TuiApp, save: ParamSave<'_>) {
    let kind = if save.selection.compiled_id().is_some() {
        frontend_core::command::CardKind::Native
    } else {
        frontend_core::command::CardKind::Script
    };
    session
        .scripts
        .stage_setting(Some(save.profile), save.selection, &save.field, save.value);
    if let Err(error) = session.submit_with(
        app,
        OperatorCommand::Scripts(ScriptsCommand::Parameters(
            ParametersCommand::SaveScriptSettings(kind),
        )),
        Targets::Profile(save.profile),
    ) {
        app.params_state = save.rollback.clone();
        match save.current {
            Some(value) => {
                app.params_bag.insert(save.field, value);
            }
            None => {
                app.params_bag.remove(&save.field);
            }
        }
        app.params_state.error = Some(format!("Save failed: {error}"));
    }
}

fn discard_param_edit(
    session: &mut TuiSession,
    app: &mut TuiApp,
    profile: &str,
    selection: &ScriptChoice,
) {
    if let Some(edit_key) = cur_edit_key(app, profile, selection) {
        session.scripts.stage_parameter_discard(edit_key);
        if let Err(error) = session.submit_with(
            app,
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::DiscardParameterText,
            )),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
    }
}

fn cur_edit_key(
    app: &TuiApp,
    profile: &str,
    selection: &ScriptChoice,
) -> Option<frontend_core::scripts::ParameterEditKey> {
    app.params_schema
        .as_ref()
        .iter()
        .filter(|def| def.visible(&app.params_bag))
        .nth(app.params_state.cursor)
        .map(|field| {
            frontend_core::scripts::ParameterEditKey::new(Some(profile), selection, field.id())
        })
}

fn refill_servers(session: &mut TuiSession, app: &mut TuiApp) {
    if let Some(roster) = session.core.server_roster() {
        app.servers_state.fill_from_roster(roster);
    }
}

fn servers_save_edit(session: &mut TuiSession, app: &mut TuiApp) {
    match app.servers_state.build_profile() {
        Ok(profile) => {
            let Some(expected) = expected_server_version(session, app) else {
                app.servers_state.local_error = Some("server roster is still loading".into());
                return;
            };
            let target = app.servers_state.target_name.clone();
            app.servers_state.local_error = None;
            session.core.stage_edit_server(expected, target, profile);
            session.submit_server_roster(app, OperatorCommand::Server(ServerCommand::EditServer));
        }
        Err(error) => app.servers_state.local_error = Some(error),
    }
}

fn servers_add_custom(session: &mut TuiSession, app: &mut TuiApp) {
    match app.servers_state.build_profile() {
        Ok(profile) => {
            let Some(expected) = expected_server_version(session, app) else {
                app.servers_state.local_error = Some("server roster is still loading".into());
                return;
            };
            app.servers_state.local_error = None;
            session.core.stage_add_server(expected, profile);
            session.submit_server_roster(app, OperatorCommand::Server(ServerCommand::AddServer));
        }
        Err(error) => app.servers_state.local_error = Some(error),
    }
}

fn servers_remove(session: &mut TuiSession, app: &mut TuiApp) {
    let target = app.servers_state.target_name.clone();
    if target.is_empty() {
        app.servers_state.local_error = Some("no server selected to remove".into());
    } else if let Some(expected) = expected_server_version(session, app) {
        app.servers_state.local_error = None;
        session.core.stage_remove_server(expected, target);
        session.submit_server_roster(app, OperatorCommand::Server(ServerCommand::RemoveServer));
    } else {
        app.servers_state.local_error = Some("server roster is still loading".into());
    }
}

fn servers_add_preset(
    session: &mut TuiSession,
    app: &mut TuiApp,
    available_presets: &[frontend_core::server_roster::LaunchProfile],
) {
    let Some(preset) = available_presets
        .get(app.servers_state.preset_index)
        .or_else(|| available_presets.first())
    else {
        return;
    };
    let Some(expected) = expected_server_version(session, app) else {
        app.servers_state.local_error = Some("server roster is still loading".into());
        return;
    };
    app.servers_state.local_error = None;
    session.core.stage_add_server_preset(expected, &preset.name);
    session.submit_server_roster(app, OperatorCommand::Server(ServerCommand::AddServerPreset));
}

fn expected_server_version(
    session: &TuiSession,
    app: &TuiApp,
) -> Option<frontend_core::server_roster::StoreVersion> {
    app.servers_state
        .synced_version
        .or(server_roster_version(session))
}

fn server_roster_version(
    session: &TuiSession,
) -> Option<frontend_core::server_roster::StoreVersion> {
    session.core.server_roster().map(|roster| roster.version())
}

#[cfg(feature = "js")]
fn refresh_value_issues(session: &TuiSession, app: &mut TuiApp, selection: &ScriptChoice) {
    let issues: Vec<(String, String)> = app
        .params_schema
        .as_ref()
        .iter()
        .filter(|def| def.visible(&app.params_bag))
        .filter_map(|def| manifest_issue_for(session, selection, &app.params_bag, def.id()))
        .collect();
    if issues != app.params_state.value_issues {
        app.params_state.value_issues = issues;
    }
}

#[cfg(feature = "js")]
fn manifest_issue_for(
    session: &TuiSession,
    selection: &ScriptChoice,
    bag: &serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Option<(String, String)> {
    let issue = session
        .scripts
        .manifest_value_issue(&session.core, selection, bag, field)?;
    Some((field.to_owned(), issue))
}
