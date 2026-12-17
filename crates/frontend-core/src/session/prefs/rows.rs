//! The preference command rows: how each [`PrefRow`] reaches its setter, the
//! Quester Paths settings and reload, the one-time notices, the Save log and
//! the saved Load order.

use crate::command::{
    CombatCommand, DisplayCommand, NavigationCommand, NoticesCommand, PreferencesCommand,
};
use std::path::PathBuf;
use std::sync::Arc;

use api::identity::RequestId;

use super::super::commands::{Applied, Submitted};
use super::{
    no_model, no_store, not_staged, write_refused, Notice, PrefRow, RENDER_ALL_WARNING_ACK_KEY,
};
use crate::command::{FailureKind, OperatorCommand, Rejection, SkipReason};
use crate::quester_paths::QuesterPathsView;
use crate::setting::{Setting, SettingStatus};
use crate::surface::SlotSurface;
use crate::OperatorSession;

/// The command one [`PrefRow`] stages. The two Quester Paths rows share an
/// arm; [`quester_row_command`] picks the one it stages.
fn pref_row_command(row: PrefRow) -> OperatorCommand {
    use OperatorCommand as C;
    match row {
        PrefRow::Draw(..) | PrefRow::ViewportResidency(_) => draw_row_command(row),
        PrefRow::Nav(pref, on) => C::Preferences(PreferencesCommand::Navigation(
            NavigationCommand::SetNavPreference(pref, on),
        )),
        PrefRow::Danger(level) => C::Preferences(PreferencesCommand::Navigation(
            NavigationCommand::SetDangerLevel(level),
        )),
        PrefRow::SessionLog(on) => C::Preferences(PreferencesCommand::Notices(
            NoticesCommand::SetSessionLog(on),
        )),
        PrefRow::PvpStartFights(_)
        | PrefRow::TreatVaultFriendly(_)
        | PrefRow::AddExtraFriendly
        | PrefRow::RemoveExtraFriendly
        | PrefRow::CombatEngine => combat_pref_row_command(row),
        PrefRow::MapBake(choice) => C::Preferences(PreferencesCommand::Navigation(
            NavigationCommand::SetMapBakeChoice(choice),
        )),
        PrefRow::QuesterPaths | PrefRow::ReloadQuesterPaths => quester_row_command(row),
        PrefRow::AcknowledgeNotice => C::Preferences(PreferencesCommand::Notices(
            NoticesCommand::AcknowledgeNotice,
        )),
        PrefRow::SaveLog => C::Preferences(PreferencesCommand::Notices(NoticesCommand::SaveLog)),
    }
}

/// The command a draw or viewport-residency row stages.
fn draw_row_command(row: PrefRow) -> OperatorCommand {
    use OperatorCommand as C;
    match row {
        PrefRow::Draw(switch, on) => C::Preferences(PreferencesCommand::Display(
            DisplayCommand::SetDraw(switch, on),
        )),
        PrefRow::ViewportResidency(residency) => C::Preferences(PreferencesCommand::Display(
            DisplayCommand::SetViewportResidency(residency),
        )),
        _ => unreachable!("only draw and viewport-residency rows reach draw_row_command"),
    }
}

/// The command a Quester Paths row stages: stage the settings or reload the
/// source. Only those two rows reach it.
fn quester_row_command(row: PrefRow) -> OperatorCommand {
    use OperatorCommand as C;
    match row {
        PrefRow::QuesterPaths => C::Preferences(PreferencesCommand::Navigation(
            NavigationCommand::SetQuesterPaths,
        )),
        PrefRow::ReloadQuesterPaths => C::Preferences(PreferencesCommand::Navigation(
            NavigationCommand::ReloadQuesterPaths,
        )),
        _ => unreachable!("only Quester Paths rows reach quester_row_command"),
    }
}

fn combat_pref_row_command(row: PrefRow) -> OperatorCommand {
    use OperatorCommand as C;
    match row {
        PrefRow::PvpStartFights(on) => C::Preferences(PreferencesCommand::Combat(
            CombatCommand::SetPvpStartFights(on),
        )),
        PrefRow::TreatVaultFriendly(on) => C::Preferences(PreferencesCommand::Combat(
            CombatCommand::SetTreatVaultProfilesAsFriendly(on),
        )),
        PrefRow::AddExtraFriendly => C::Preferences(PreferencesCommand::Combat(
            CombatCommand::AddExtraFriendlyName,
        )),
        PrefRow::RemoveExtraFriendly => C::Preferences(PreferencesCommand::Combat(
            CombatCommand::RemoveExtraFriendlyName,
        )),
        PrefRow::CombatEngine => {
            C::Preferences(PreferencesCommand::Combat(CombatCommand::SetCombatEngine))
        }
        _ => unreachable!("only combat preference rows reach combat_pref_row_command"),
    }
}

/// The Quester Paths settings the surface shows now; absent when the model
/// is absent.
fn quester_active_view<S: SlotSurface>(surface: &mut S) -> Option<QuesterPathsView> {
    let models = surface.models();
    let paths = models.quester.as_deref()?;
    Some(QuesterPathsView::new(
        paths.settings().enabled(),
        paths.settings().folder().into(),
    ))
}

impl<Io> OperatorSession<Io> {
    /// Stage the next [`crate::command::NoticesCommand::SaveLog`]: write `text` (the
    /// rows a log view shows) to `path`.
    pub fn stage_log_save(&mut self, path: PathBuf, text: String) {
        self.commands.stage_log_save(path, text);
    }

    /// Stage the Quester Paths settings the next
    /// [`crate::command::NavigationCommand::SetQuesterPaths`] applies, with the bound
    /// profile's game data a changed source reloads with; with `persist`
    /// false (a live harness run) they are applied and not written.
    pub fn stage_quester_paths(
        &mut self,
        after: QuesterPathsView,
        persist: bool,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
    ) {
        self.commands.stage_quester_paths(after, persist, selected);
    }

    /// Stage the bound profile's game data the next
    /// [`crate::command::NavigationCommand::ReloadQuesterPaths`] reloads with.
    pub fn stage_quester_reload(
        &mut self,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
    ) {
        self.commands.stage_quester_game_data(selected);
    }

    /// A handle on the running write of the SaveLog command `request`, for
    /// the front end's status line ([`crate::log::SaveTicket::poll`]).
    pub fn log_save(&self, request: RequestId) -> Option<crate::log::SaveTicket> {
        self.commands.log_save_ticket(request)
    }

    /// Advance the Quester Paths reload `paths` owns with `selected` game
    /// data (once per front-end frame) and settle the
    /// [`crate::command::NavigationCommand::ReloadQuesterPaths`] it finished.
    pub fn advance_quester_paths(
        &mut self,
        paths: &mut crate::QuesterPathsController,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
    ) {
        let nav = if paths.needs_navigation() {
            self.nav_world()
                .as_ref()
                .and_then(|world| nav_planner::producer::lease(world).ok())
        } else {
            None
        };
        paths.advance(selected, nav);
        if let Some((request, outcome)) = paths.take_settled_reload() {
            let (terminal, detail) = match outcome {
                Ok(()) => (
                    api::identity::Settlement::Completed(crate::command::Completion::Done),
                    None,
                ),
                Err(reason) => (
                    api::identity::Settlement::Failed(crate::command::CommandFailure::Failed(
                        FailureKind::JobFailed,
                    )),
                    Some(reason),
                ),
            };
            self.settle_later(
                request,
                crate::command::Subject::Application,
                terminal,
                detail.as_deref(),
            );
        }
    }

    pub(in crate::session) fn pref_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: PrefRow,
        request: RequestId,
        admitted: bool,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let command = pref_row_command(row);
        if !admitted {
            self.settle_app(request, command, Applied::NotAdmitted, submitted);
            return;
        }
        let applied = self.apply_pref_row(row, request, surface);
        self.settle_app(request, command, applied, submitted);
    }

    /// The command a pref row applies: each row reaches its setter. The two
    /// Quester Paths rows share an arm; [`Self::apply_quester_row`] picks
    /// the one it stages.
    fn apply_pref_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: PrefRow,
        request: RequestId,
        surface: &mut S,
    ) -> Applied {
        match row {
            PrefRow::QuesterPaths | PrefRow::ReloadQuesterPaths => {
                self.apply_quester_row(request, surface, row)
            }
            PrefRow::Draw(..) | PrefRow::ViewportResidency(_) => {
                self.apply_draw_row(request, surface, row)
            }
            PrefRow::Nav(preference, on) => self.set_nav_preference(request, preference, on),
            PrefRow::Danger(level) => self.set_danger_level(request, level),
            PrefRow::SessionLog(on) => self.set_session_log(request, on),
            PrefRow::PvpStartFights(_)
            | PrefRow::TreatVaultFriendly(_)
            | PrefRow::AddExtraFriendly
            | PrefRow::RemoveExtraFriendly
            | PrefRow::CombatEngine => self.apply_combat_pref_row(request, row),
            PrefRow::MapBake(choice) => self.set_map_bake_choice(request, choice),
            PrefRow::AcknowledgeNotice => self.acknowledge_notice(request, surface),
            PrefRow::SaveLog => self.save_log(request),
        }
    }

    fn apply_draw_row<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        surface: &mut S,
        row: PrefRow,
    ) -> Applied {
        match row {
            PrefRow::Draw(switch, on) => self.set_draw(request, switch, on, surface),
            PrefRow::ViewportResidency(residency) => {
                self.set_viewport_residency(request, residency, surface)
            }
            _ => unreachable!("only draw and viewport-residency rows reach apply_draw_row"),
        }
    }

    /// A Quester Paths row: the settings row stages the source, the reload
    /// row reloads the staged source.
    fn apply_quester_row<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        surface: &mut S,
        row: PrefRow,
    ) -> Applied {
        match row {
            PrefRow::QuesterPaths => self.set_quester_paths(request, surface),
            PrefRow::ReloadQuesterPaths => self.reload_quester_paths(request, surface),
            _ => unreachable!("only Quester Paths rows reach apply_quester_row"),
        }
    }

    fn apply_combat_pref_row(&mut self, request: RequestId, row: PrefRow) -> Applied {
        match row {
            PrefRow::PvpStartFights(on) => self.set_pvp_start_fights(request, on),
            PrefRow::TreatVaultFriendly(on) => self.set_treat_vault_friendly(request, on),
            PrefRow::AddExtraFriendly => self.add_extra_friendly_name(request),
            PrefRow::RemoveExtraFriendly => self.remove_extra_friendly_name(request),
            PrefRow::CombatEngine => self.set_combat_engine(request),
            _ => unreachable!("only combat preference rows reach apply_combat_pref_row"),
        }
    }

    /// The Quester source is durable-only: the folder members are written,
    /// and the controller applies and reloads the source when the latest
    /// snapshot holds it. A failed write leaves the prior source active. A
    /// run that does not persist applies the source at once.
    fn set_quester_paths<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        surface: &mut S,
    ) -> Applied {
        let setting = Setting::QuesterPaths;
        let Some((after, persist)) = self.commands.take_quester_paths() else {
            return not_staged("Quest Paths settings");
        };
        let _ = self.commands.take_quester_game_data();
        let Some(active) = quester_active_view(surface) else {
            return no_model("Quest Paths settings");
        };
        if !persist {
            if let Some(paths) = surface.models().quester.as_deref_mut() {
                paths.apply_unsaved(&after);
            }
            return Applied::Done;
        }
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        if after.folder().to_str().is_none() {
            return self.refused(
                setting,
                Applied::Rejected(
                    Rejection::NotApplicable,
                    Some(
                        "Quest Paths settings: the folder is not valid UTF-8 and cannot be saved"
                            .into(),
                    ),
                ),
            );
        }
        let before = match self.quester_intent.take() {
            Some(intent) if matches!(self.settings.status(setting), SettingStatus::Pending) => {
                intent
            }
            _ => active,
        };
        match crate::QuesterPathsController::submit_changed(&preferences, &before, &after) {
            Ok(write) => {
                self.quester_intent = Some(after);
                self.after_write(request, setting, write, "Quest Paths settings")
            }
            Err(error) => self.refused(
                setting,
                write_refused(format!("Quest Paths settings: {error}")),
            ),
        }
    }

    fn reload_quester_paths<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        surface: &mut S,
    ) -> Applied {
        let selected = self.commands.take_quester_game_data();
        let nav = self
            .nav_world()
            .as_ref()
            .and_then(|world| nav_planner::producer::lease(world).ok());
        let mut models = surface.models();
        let Some(paths) = models.quester.as_deref_mut() else {
            return no_model("Quest Paths");
        };
        match paths.request_reload_for(request, selected, nav) {
            Ok(()) => Applied::Later,
            Err(crate::quester_paths::ReloadRefused::Running) => {
                Applied::Skipped(SkipReason::NotReady)
            }
            Err(crate::quester_paths::ReloadRefused::NoGameData) => Applied::Rejected(
                Rejection::NotApplicable,
                Some("Load a profile before reloading quest Paths.".into()),
            ),
            Err(crate::quester_paths::ReloadRefused::NoNavData) => Applied::Rejected(
                Rejection::NotApplicable,
                Some("Wait for the navigation map before reloading quest Paths.".into()),
            ),
        }
    }

    /// A notice's "don't show again" is durable-only: the front end hides
    /// the notice when the snapshot holds the acknowledgement, so a write
    /// that is pending or failed never dismisses it for good.
    fn acknowledge_notice<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        surface: &mut S,
    ) -> Applied {
        let Some(notice) = self.commands.take_notice() else {
            return not_staged("notice");
        };
        let setting = Setting::Notice(notice);
        match notice {
            Notice::BackgroundBots => self.acknowledge_background_bots(request, setting),
            Notice::RenderAllWarning => {
                match self.write_preference(RENDER_ALL_WARNING_ACK_KEY, true.into()) {
                    Ok(write) => {
                        self.after_write(request, setting, write, RENDER_ALL_WARNING_ACK_KEY)
                    }
                    Err(applied) => self.refused(setting, applied),
                }
            }
            Notice::QuesterPaths => match surface.models().quester.as_deref_mut() {
                Some(paths) => {
                    paths.clear_notice();
                    Applied::Done
                }
                None => no_model("Quest Paths"),
            },
        }
    }

    /// Acknowledging the background-bots notice persists it through the
    /// process local-state service; without a store it is refused.
    fn acknowledge_background_bots(&mut self, request: RequestId, setting: Setting) -> Applied {
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        match crate::resources::begin_persist_background_bots_ack(&preferences) {
            Ok(write) => self.after_write(request, setting, write, "background bots"),
            Err(error) => self.refused(
                setting,
                write_refused(crate::resources::background_bots_ack_error(&error)),
            ),
        }
    }

    fn save_log(&mut self, request: RequestId) -> Applied {
        let Some((path, text)) = self.commands.take_log_save() else {
            return not_staged("log save");
        };
        let ticket = crate::log::save_text(path, text);
        self.commands.watch_log_save(request, ticket);
        Applied::Later
    }

    /// Write the saved Load order. `Done` when nothing waits; a queued
    /// write keeps the member pending ([`Self::settle_pref_writes`]). A
    /// refused or failed write shows the stored order again, never a failed
    /// preview.
    pub(in crate::session) fn write_profile_order(&mut self, request: RequestId) -> Applied {
        let write = match self.write_preference(
            crate::profile_order::PROFILE_ORDER_KEY,
            self.profile_order.to_value(),
        ) {
            Ok(write) => write,
            Err(refused) => {
                self.revert_profile_order();
                return self.refused(Setting::ProfileOrder, refused);
            }
        };
        self.order_saved = true;
        self.after_write(request, Setting::ProfileOrder, write, "profile order")
    }

    /// Put back the stored Load order (a reorder whose write failed),
    /// reconciled with the vault.
    pub(super) fn revert_profile_order(&mut self) {
        self.profile_order.assign_from(&self.durable_order);
        self.order_reconciled_at = None;
        self.profiles_generation = self.profiles_generation.wrapping_add(1);
        self.reconcile_profile_order();
    }
}
