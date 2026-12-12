//! [`CommandDesk`]: the session's command state — the book, members waiting
//! on an owner's report, and the arms whose events settle posted members.

use super::*;

/// The session's command state: the book, the members waiting on an owner
/// report, and the arms whose events settle posted members.
#[derive(Default)]
pub(in crate::session) struct CommandDesk {
    pub(in crate::session) book: CommandBook,
    pub(super) owned: Vec<OwnedMember>,
    /// Application members settled by an operation (the op's one member).
    pub(super) app_owned: Vec<(RequestId, OperatorCommand, OperationId)>,
    /// Arms with a posted, still pending member; drained for events.
    pub(super) watched: Vec<Arc<SlotArm>>,
    /// Posts recorded while `recording` is set (reused buffer).
    pub(super) posts: Vec<Post>,
    pub(super) recording: bool,
    /// The profile write the next SaveProfile/CreateProfile commits.
    pub(super) profile_write: Option<StagedProfileWrite>,
    /// The guardian edit the next SetGuardian commits.
    pub(super) guardian: Option<GuardianEdit>,
    /// The survival edit the next SetSurvival commits.
    pub(super) survival: Option<SurvivalEdit>,
    /// Member names of the command being opened (reused buffer).
    pub(super) names: Vec<String>,
    /// Name buffers behind `names` and the admitted-member lists.
    pub(super) pool: NamePool,
    /// Members of the command being opened (reused buffer).
    pub(super) targets: Vec<(Subject, Scope)>,
    /// The notice the next AcknowledgeNotice answers.
    pub(super) notice: Option<crate::session::prefs::Notice>,
    /// The path and text the next SaveLog writes.
    pub(super) log_save: Option<(std::path::PathBuf, String)>,
    /// SaveLog commands whose write is still running.
    pub(super) log_saves: Vec<(RequestId, crate::log::SaveTicket)>,
    /// Preference commands whose write is still queued on the
    /// local-state writer thread.
    pub(super) pref_writes: Vec<crate::session::prefs::PrefWriteWatch>,
    /// Saved-setting transitions recorded for a front end that asked to
    /// watch them ([`OperatorSession::watch_setting_events`]). Empty, and
    /// never pushed to, while no front end watches.
    pub(super) setting_events: Vec<crate::session::prefs::SettingEvent>,
    /// Set when the bounded event queue drops at least one transition.
    pub(super) setting_events_overflowed: bool,
    /// Whether a front end drains `setting_events`.
    pub(super) watch_setting_events: bool,
    /// The Quester Paths settings (and whether to write them) the next
    /// SetQuesterPaths applies.
    pub(super) quester_paths: Option<(crate::quester_paths::QuesterPathsView, bool)>,
    /// The bound profile's game data the next Quester Paths row reloads
    /// with.
    pub(super) quester_game_data: Option<Arc<api::game_data::SelectedGameData>>,
    /// External friendly player name staged for `AddExtraFriendlyName` / `RemoveExtraFriendlyName`.
    pub(super) extra_friendly_name: Option<String>,
    /// Combat-engine choice staged for `SetCombatEngine`.
    pub(super) combat_engine: Option<crate::combat_engine_prefs::CombatEnginePreference>,
    /// The rows the next MarkAll marks (reused buffer).
    pub(super) mark_all: Vec<crate::selection::ProfileIdentity>,
    /// The reorder the next ReorderProfiles applies, and the list it came
    /// from.
    pub(super) reorder: Option<(
        crate::profile_order::ReorderOp,
        crate::profile_order::ReorderSurface,
    )>,
    /// What the next vault row commits.
    pub(super) vault: Option<crate::session::vault_rows::StagedVault>,
    /// The next Select also brings the member's worker up (the panel's
    /// chooser pick).
    pub(super) select_opens_slot: bool,
    /// The fleet plan waiting for Confirm or Cancel.
    pub(in crate::session) fleet_plan: Option<crate::fleet_plan::FleetPlan>,
    /// The plan of the planned command being dispatched.
    pub(in crate::session) planned: Option<crate::fleet_plan::FleetPlan>,
    /// The latest fleet action's result view.
    pub(in crate::session) fleet_result: Option<crate::fleet_plan::FleetResult>,
    /// The card the next PlanFleetAction uses instead of the fleet card
    /// (the Scripts window's copy shortcut).
    pub(in crate::session) plan_card: Option<crate::scripts::ScriptChoice>,
    /// The one profile the next PlanFleetAction acts on instead of the
    /// marks (a world bubble, the TUI's cursor row).
    pub(in crate::session) plan_target: Option<crate::selection::ProfileIdentity>,
    /// Switch world members not settled yet ([`crate::session::world_switch`]).
    pub(in crate::session) world_switches: Vec<crate::session::world_switch::WorldSwitch>,
    /// Commands refused before they became operations ([`OperatorSession::refusals`]).
    pub(in crate::session) refusals: u64,
    /// Non-blocking durable server roster editor state (S9e).
    pub(in crate::session) servers: crate::server_roster::ServerRosterDesk,
}

impl CommandDesk {
    pub(in crate::session) fn book(&self) -> &CommandBook {
        &self.book
    }

    /// Feed `arm`'s lifecycle events to the book until its posted members
    /// settle.
    pub(in crate::session) fn watch_arm(&mut self, arm: Arc<SlotArm>) {
        if !self.watched.iter().any(|w| Arc::ptr_eq(w, &arm)) {
            self.watched.push(arm);
        }
    }

    pub(in crate::session) fn stage_vault(
        &mut self,
        staged: crate::session::vault_rows::StagedVault,
    ) {
        self.vault = Some(staged);
    }

    pub(in crate::session) fn take_vault(
        &mut self,
    ) -> Option<crate::session::vault_rows::StagedVault> {
        self.vault.take()
    }

    pub(in crate::session) fn mark_all_staging(
        &mut self,
    ) -> &mut Vec<crate::selection::ProfileIdentity> {
        &mut self.mark_all
    }

    pub(in crate::session) fn stage_reorder(
        &mut self,
        op: crate::profile_order::ReorderOp,
        surface: crate::profile_order::ReorderSurface,
    ) {
        self.reorder = Some((op, surface));
    }

    pub(in crate::session) fn take_reorder(
        &mut self,
    ) -> Option<(
        crate::profile_order::ReorderOp,
        crate::profile_order::ReorderSurface,
    )> {
        self.reorder.take()
    }

    pub(in crate::session) fn stage_notice(&mut self, notice: crate::session::prefs::Notice) {
        self.notice = Some(notice);
    }

    pub(in crate::session) fn take_notice(&mut self) -> Option<crate::session::prefs::Notice> {
        self.notice.take()
    }

    pub(in crate::session) fn stage_log_save(&mut self, path: std::path::PathBuf, text: String) {
        self.log_save = Some((path, text));
    }

    pub(in crate::session) fn take_log_save(&mut self) -> Option<(std::path::PathBuf, String)> {
        self.log_save.take()
    }

    pub(in crate::session) fn watch_log_save(
        &mut self,
        request: RequestId,
        ticket: crate::log::SaveTicket,
    ) {
        self.log_saves.push((request, ticket));
    }

    pub(in crate::session) fn watch_pref_write(
        &mut self,
        watch: crate::session::prefs::PrefWriteWatch,
    ) {
        self.pref_writes.push(watch);
    }

    pub(in crate::session) fn pref_writes(
        &mut self,
    ) -> &mut Vec<crate::session::prefs::PrefWriteWatch> {
        &mut self.pref_writes
    }

    pub(in crate::session) fn preferences_pending(&self) -> bool {
        !self.pref_writes.is_empty()
    }

    pub(in crate::session) fn set_watch_setting_events(&mut self, watch: bool) {
        self.watch_setting_events = watch;
        if !watch {
            self.setting_events.clear();
            self.setting_events_overflowed = false;
        }
    }

    pub(in crate::session) fn watching_setting_events(&self) -> bool {
        self.watch_setting_events
    }

    /// Record one saved-setting transition for a watching front end. With
    /// no watcher this is one bool check: nothing is built or kept. When
    /// the bounded queue fills, the returned batch marks itself incomplete.
    pub(in crate::session) fn note_setting_event(
        &mut self,
        setting: &str,
        state: crate::session::prefs::SettingEventState,
        error: Option<String>,
    ) {
        if !self.watch_setting_events {
            return;
        }
        if self.setting_events.len() >= crate::session::prefs::SETTING_EVENTS_CAP {
            self.setting_events_overflowed = true;
            return;
        }
        self.setting_events
            .push(crate::session::prefs::SettingEvent::new(
                setting.to_owned(),
                state,
                error,
            ));
    }

    pub(in crate::session) fn take_setting_events(
        &mut self,
    ) -> (Vec<crate::session::prefs::SettingEvent>, bool) {
        (
            std::mem::take(&mut self.setting_events),
            std::mem::take(&mut self.setting_events_overflowed),
        )
    }

    pub(in crate::session) fn stage_quester_paths(
        &mut self,
        after: crate::quester_paths::QuesterPathsView,
        persist: bool,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
    ) {
        self.quester_paths = Some((after, persist));
        self.quester_game_data = selected;
    }

    pub(in crate::session) fn stage_quester_game_data(
        &mut self,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
    ) {
        self.quester_game_data = selected;
    }

    pub(in crate::session) fn take_quester_game_data(
        &mut self,
    ) -> Option<Arc<api::game_data::SelectedGameData>> {
        self.quester_game_data.take()
    }

    pub(in crate::session) fn take_quester_paths(
        &mut self,
    ) -> Option<(crate::quester_paths::QuesterPathsView, bool)> {
        self.quester_paths.take()
    }

    pub(in crate::session) fn stage_extra_friendly_name(&mut self, name: String) {
        self.extra_friendly_name = Some(name);
    }

    pub(in crate::session) fn take_extra_friendly_name(&mut self) -> Option<String> {
        self.extra_friendly_name.take()
    }

    pub(in crate::session) fn stage_combat_engine(
        &mut self,
        preference: crate::combat_engine_prefs::CombatEnginePreference,
    ) {
        self.combat_engine = Some(preference);
    }

    pub(in crate::session) fn take_combat_engine(
        &mut self,
    ) -> Option<crate::combat_engine_prefs::CombatEnginePreference> {
        self.combat_engine.take()
    }

    /// Settle every SaveLog whose write finished.
    pub(super) fn settle_log_saves(&mut self) {
        let book = &mut self.book;
        self.log_saves.retain(|(request, ticket)| {
            let Some(outcome) = ticket.poll() else {
                return true;
            };
            let (terminal, detail) = match outcome {
                Ok(_) => (Settlement::Completed(Completion::Done), None),
                Err(reason) => (
                    Settlement::Failed(CommandFailure::Failed(FailureKind::WriteFailed)),
                    Some(reason),
                ),
            };
            let _ = book.settle(*request, Subject::Application, terminal, detail.as_deref());
            false
        });
    }

    /// A handle on the running save of `request` (SaveLog), for the
    /// front end's status line.
    pub(in crate::session) fn log_save_ticket(
        &self,
        request: RequestId,
    ) -> Option<crate::log::SaveTicket> {
        self.log_saves
            .iter()
            .find(|(r, _)| *r == request)
            .map(|(_, ticket)| ticket.share())
    }
}
