//! Staged edits and read-only views of the command seam: the command book,
//! server roster rows, profile writes and the guardian/survival edits the
//! front ends stage before submitting.

use super::*;

impl<Io> OperatorSession<Io> {
    /// The command book: every open command's report and the bounded
    /// settled history.
    pub fn commands(&self) -> &CommandBook {
        &self.commands.book
    }

    /// The owner's refusal or failure text of the first failed member of
    /// `request`, for a surface's error banner.
    pub fn command_failure(&self, request: RequestId) -> Option<&str> {
        self.commands
            .book
            .report(request)?
            .members()
            .iter()
            .find(|member| matches!(member.terminal(), Some(Settlement::Failed(_))))
            .and_then(|member| member.detail())
    }

    /// Why `request` did not apply, for a surface's error banner when no
    /// member completed it: the one member's reason (`not logged in`), or for
    /// several members the counts and the first bot with its reason
    /// (`WalkTo: not applied for 3 bots, first: alice (not logged in)`). A
    /// member's reason is its refusal or failure text, else the words of its
    /// skip. `None` when no member reported anything, so the surface may say
    /// its own generic text.
    pub fn not_applied_reason(&self, request: RequestId, label: &str) -> Option<String> {
        let report = self.commands.book.report(request)?;
        let mut reasons: Vec<(Option<crate::selection::ProfileIdentity>, String)> = Vec::new();
        for member in report.members() {
            let reason = match member.terminal() {
                Some(Settlement::Completed(Completion::Done)) | None => continue,
                Some(Settlement::Completed(Completion::Skipped(skip))) => {
                    crate::session::scripts::skip_label(*skip).to_owned()
                }
                Some(_) => match member.detail() {
                    Some(detail) => detail.to_owned(),
                    None => continue,
                },
            };
            let who = match member.subject() {
                Subject::Profile(identity) => Some(identity),
                Subject::Application => None,
            };
            reasons.push((who, reason));
        }
        match reasons.as_slice() {
            [] => None,
            [(_, reason)] => Some(reason.clone()),
            [(who, reason), ..] => {
                let first =
                    who.map_or_else(|| "application".to_owned(), |id| self.name_for_identity(id));
                let first = api::hostlog::cut_chars(&first, 16);
                Some(
                    api::hostlog::cut_chars(
                        &format!(
                            "{label}: not applied for {} bots, first: {first} ({reason})",
                            reasons.len()
                        ),
                        crate::SUMMARY_MAX,
                    )
                    .into_owned(),
                )
            }
        }
    }

    /// Stage a new custom server profile for the next [`crate::command::ServerCommand::AddServer`],
    /// checked against the `expected` roster version the operator loaded.
    pub fn stage_add_server(
        &mut self,
        expected: api::local_state::StoreVersion,
        profile: crate::server_roster::LaunchProfile,
    ) {
        self.commands.servers.staged_add = Some((expected, profile));
    }

    /// Stage a shipped preset name for the next [`crate::command::ServerCommand::AddServerPreset`],
    /// checked against the `expected` roster version the operator loaded.
    pub fn stage_add_server_preset(
        &mut self,
        expected: api::local_state::StoreVersion,
        preset: impl Into<String>,
    ) {
        self.commands.servers.staged_preset = Some((expected, preset.into()));
    }

    /// Stage an edit replacing `target` for the next [`crate::command::ServerCommand::EditServer`],
    /// checked against the `expected` roster version the operator loaded.
    pub fn stage_edit_server(
        &mut self,
        expected: api::local_state::StoreVersion,
        target: impl Into<String>,
        profile: crate::server_roster::LaunchProfile,
    ) {
        self.commands.servers.staged_edit = Some((expected, target.into(), profile));
    }

    /// Stage a server name to remove for the next [`crate::command::ServerCommand::RemoveServer`],
    /// checked against the `expected` roster version the operator loaded.
    pub fn stage_remove_server(
        &mut self,
        expected: api::local_state::StoreVersion,
        target: impl Into<String>,
    ) {
        self.commands.servers.staged_remove = Some((expected, target.into()));
    }

    /// The last observed durable server roster snapshot (never blocks).
    pub fn server_roster(&self) -> Option<&crate::server_roster::ServerRoster> {
        self.commands.servers.snapshot.as_ref()
    }

    /// Shipped presets not yet present in the last observed saved roster.
    pub fn server_roster_available_presets(&self) -> Vec<crate::server_roster::LaunchProfile> {
        self.commands.servers.snapshot.as_ref().map_or_else(
            crate::server_roster::shipped_presets,
            crate::server_roster::available_presets,
        )
    }

    /// Whether a server roster edit is currently waiting for SQLite settlement.
    pub fn server_roster_pending(&self) -> bool {
        self.commands.servers.pending.is_some()
    }

    /// Status line from the latest server roster submission or settlement.
    pub fn server_roster_status(&self) -> Option<&str> {
        self.commands.servers.status.as_deref()
    }

    /// Error line from the latest refused or failed server roster edit.
    pub fn server_roster_error(&self) -> Option<&str> {
        self.commands.servers.error.as_deref()
    }

    /// Generation counter bumped whenever the roster snapshot, status, or error changes.
    pub fn server_roster_generation(&self) -> u64 {
        self.commands.servers.generation
    }

    /// Stage the profile write the next SaveProfile / CreateProfile
    /// commits (a profile form's Save).
    pub(crate) fn stage_profile_write(&mut self, write: StagedProfileWrite) {
        self.commands.profile_write = Some(write);
    }

    /// Stage a new profile with `username`, `password`, a fresh uid and
    /// default settings for the next [`crate::command::AccountCommand::CreateProfile`].
    pub fn stage_new_profile(&mut self, username: &str, password: &str) {
        let uid = self.fresh_uid();
        let profile = vault::Profile {
            username: username.to_string(),
            password: password.into(),
            uid,
            settings: vault::ProfileSettings::default(),
        };
        self.stage_profile_write(StagedProfileWrite::new(
            profile,
            None,
            true,
            crate::session::ArmMirror::none(),
            "profile",
        ));
    }

    /// Stage `profile` as the write the next [`crate::command::AccountCommand::SaveProfile`]
    /// commits, `mirror` applied to a running slot when it is durable
    /// (tests: the profile form stages this for the panel).
    #[cfg(any(test, feature = "test-support"))]
    pub fn stage_profile_save_for_test(
        &mut self,
        profile: vault::Profile,
        mirror: crate::session::ArmMirror,
        label: &'static str,
    ) {
        self.stage_profile_write(StagedProfileWrite::new(profile, None, false, mirror, label));
    }

    /// Stage the guardian edit the next [`crate::command::AccountCommand::SetGuardian`]
    /// commits.
    pub fn stage_guardian(&mut self, edit: GuardianEdit) {
        self.commands.guardian = Some(edit);
    }

    /// Stage the survival edit the next [`crate::command::AccountCommand::SetSurvival`]
    /// commits.
    pub fn stage_survival(&mut self, edit: SurvivalEdit) {
        self.commands.survival = Some(edit);
    }

    /// Stage that the next [`crate::command::SessionCommand::Select`] also brings the
    /// member's worker up without changing its login intent (the panel's
    /// chooser pick; a TUI focus change only selects). The submit needs
    /// the surface's slot devices.
    pub fn stage_select_opens_slot(&mut self) {
        self.commands.select_opens_slot = true;
    }

    /// Stage an external friendly character name for [`crate::command::CombatCommand::AddExtraFriendlyName`]
    /// or [`crate::command::CombatCommand::RemoveExtraFriendlyName`].
    pub fn stage_extra_friendly_name(&mut self, name: impl Into<String>) {
        self.commands.stage_extra_friendly_name(name.into());
    }

    /// Stage the combat-engine choice for [`crate::command::CombatCommand::SetCombatEngine`].
    pub fn stage_combat_engine(
        &mut self,
        preference: crate::combat_engine_prefs::CombatEnginePreference,
    ) {
        self.commands.stage_combat_engine(preference);
    }

    /// The name Load all prefers to select when nothing is selected (the
    /// surface's remembered last focus). A staged input of `Load`
    /// [`Targets::Everyone`].
    pub fn set_focus_hint(&mut self, last: Option<&str>) {
        self.focus_hint = last.map(str::to_string);
    }
}
