//! Profile writes: staging a profile in the vault, queueing its durable
//! write, and reading the staged and durable profile state.

use super::*;
use crate::operations::{ActionKind, Outcome};
use crate::profile_saves::{SaveRecord, SaveSettled};
use crate::profiles::ProfileAuditKind;
use vault::{ProfileSettings, VaultChange};

impl<Io> OperatorSession<Io> {
    /// Stage `profile` in the vault and queue its durable write, returning at once.
    /// The write settles in [`Self::poll`]: success applies `mirror` to a running slot;
    /// failure restores the durable value and reports through [`Self::take_write_failures`]
    /// (prefixed by `label`).
    pub(crate) fn save_profile(
        &mut self,
        profile: Profile,
        mirror: ArmMirror,
        label: &'static str,
    ) -> Result<OperationId, String> {
        self.save_profile_with_log_action(profile, mirror, label, "profile save")
    }

    /// Save a profile with the action that should own any durable assignment
    /// transition it writes. Native preparations derive their action from
    /// their assignment intent instead.
    pub(crate) fn save_profile_with_log_action(
        &mut self,
        profile: Profile,
        mirror: ArmMirror,
        label: &'static str,
        assignment_action: &'static str,
    ) -> Result<OperationId, String> {
        if let Some((id, bag)) = mirror.native_draft() {
            return self.queue_native_settings(profile, mirror, label, id, bag, None);
        }
        self.ensure_writer();
        self.hold_durable(&profile.username)
            .ok_or_else(|| format!("{label}: vault locked"))?;
        api::hostlog::register_secret(&profile.password);
        if let Some(vault) = self.vault_for_write() {
            vault.stage_upsert(profile.clone());
        }
        Ok(self.submit_write(
            ActionKind::SaveProfile,
            vec![VaultChange::Upsert(profile)],
            mirror,
            label,
            assignment_action,
        ))
    }

    /// Stage a new profile like [`Self::save_profile`], refused when a
    /// profile of that username already exists: a new row never overwrites
    /// another profile.
    pub(crate) fn create_profile(
        &mut self,
        profile: Profile,
        mirror: ArmMirror,
        label: &'static str,
    ) -> Result<OperationId, String> {
        self.create_profile_with_log_action(profile, mirror, label, "profile save")
    }

    /// [`Self::create_profile`] with the action that owns its assignment log.
    pub(crate) fn create_profile_with_log_action(
        &mut self,
        profile: Profile,
        mirror: ArmMirror,
        label: &'static str,
        assignment_action: &'static str,
    ) -> Result<OperationId, String> {
        self.refuse_existing(&profile.username, label)?;
        // The next order reconcile appends this profile in creation
        // sequence with its batch (an import submits in file order).
        self.created_since_reconcile.push(profile.uid);
        self.save_profile_with_log_action(profile, mirror, label, assignment_action)
    }

    /// Rename `old` to `profile.username` in one commit: the new row and the old row's
    /// removal succeed or fail together. Refused when the new name is taken.
    pub(crate) fn rename_profile(
        &mut self,
        old: &str,
        profile: Profile,
        mirror: ArmMirror,
        label: &'static str,
    ) -> Result<OperationId, String> {
        if old == profile.username {
            return self.save_profile(profile, mirror, label);
        }
        self.refuse_existing(&profile.username, label)?;
        if let Some((id, bag)) = mirror.native_draft() {
            return self.queue_native_settings(profile, mirror, label, id, bag, Some(old));
        }
        self.ensure_writer();
        self.hold_durable(&profile.username)
            .ok_or_else(|| format!("{label}: vault locked"))?;
        self.hold_durable(old);
        self.cancel_profile_start(old);
        api::hostlog::register_secret(&profile.password);
        if let Some(vault) = self.vault_for_write() {
            vault.stage_upsert(profile.clone());
            vault.stage_remove(old);
        }
        Ok(self.submit_write(
            ActionKind::SaveProfile,
            vec![
                VaultChange::Upsert(profile),
                VaultChange::Remove(old.to_string()),
            ],
            mirror,
            label,
            "profile rename",
        ))
    }

    pub(super) fn refuse_existing(&self, username: &str, label: &str) -> Result<(), String> {
        if self
            .vault
            .as_ref()
            .is_some_and(|v| v.get(username).is_some())
        {
            return Err(format!(
                "{label}: a profile named {username} already exists"
            ));
        }
        Ok(())
    }

    /// Whether a profile editor's (`username`, `password`, `settings`) draft has unsaved
    /// changes: anything Save would write differs from the vault row. Save writes the
    /// trimmed username, the password as typed, and the `world` and trimmed
    /// `clue_duel_partner`; other settings are persisted by their own controls or
    /// preserved from the vault row, so they never count. `None` (or `""`) is the
    /// new-profile form, where any typed field or non-default setting counts. A missing
    /// row for an existing target counts as dirty.
    pub fn profile_form_dirty(&self, target: Option<&str>, draft: &crate::ProfileDraft) -> bool {
        let username = draft.username();
        let password = draft.password_secret().as_str();
        let settings = draft.settings().settings();
        match target.filter(|t| !t.is_empty()) {
            Some(name) => match self.vault.as_ref().and_then(|v| v.get(name)) {
                Some(row) => {
                    row.username != username.trim()
                        || row.password != password
                        || row.settings.world != settings.world
                        || row.settings.clue_duel_partner.trim()
                            != settings.clue_duel_partner.trim()
                }
                None => true,
            },
            None => {
                !username.trim().is_empty()
                    || !password.is_empty()
                    || *settings != ProfileSettings::default()
            }
        }
    }

    /// Delete a vault profile only; a live member is not logged out or
    /// dropped. Returns `None` when there was no such profile.
    pub(crate) fn vault_remove(&mut self, name: &str) -> Result<Option<OperationId>, String> {
        if self.profile_saving(name) {
            return Err(format!("chooser: {name}: {SAVING}"));
        }
        self.ensure_writer();
        let vault = self
            .vault
            .as_ref()
            .ok_or_else(|| "chooser: vault locked".to_string())?;
        if vault.get(name).is_none() {
            return Ok(None);
        }
        self.hold_durable(name);
        self.cancel_profile_start(name);
        if let Some(vault) = self.vault_for_write() {
            vault.stage_remove(name);
        }
        Ok(Some(self.submit_write(
            ActionKind::DeleteProfile,
            vec![VaultChange::Remove(name.to_string())],
            ArmMirror::none(),
            "chooser",
            "profile delete",
        )))
    }

    /// Removing an assignment owner wins against an unsettled Start, without
    /// stopping an independently running member during vault-only deletion.
    pub(super) fn cancel_profile_start(&self, name: &str) {
        if let Some(play) = self.play.as_ref() {
            if self.starts.contains_key(name)
                || play.script_state(name) == script::RunState::Starting
            {
                play.script_stop(name);
            }
        }
    }

    /// The writer snapshots the durable vault, so it must exist before the
    /// first change is staged.
    pub(super) fn ensure_writer(&mut self) {
        if self.writer.is_none() {
            if let Some(vault) = self.vault.as_ref() {
                let store = host_play::profile_vault::ProfileStore::for_vault(
                    vault.store(),
                    self.vault_state.clone(),
                )
                .expect("a joined vault keeps the state service it was unlocked over");
                self.writer = Some(ProfileWriter::spawn(
                    store,
                    #[cfg(any(test, feature = "test-support"))]
                    Arc::clone(&self.write_gate),
                ));
            }
        }
    }

    pub(super) fn submit_write(
        &mut self,
        action: ActionKind,
        changes: Vec<VaultChange>,
        mirror: ArmMirror,
        label: &'static str,
        assignment_action: &'static str,
    ) -> OperationId {
        let op = self.operations.open(action);
        self.submit_write_at(op, changes, mirror, label, assignment_action);
        op
    }

    pub(super) fn submit_write_at(
        &mut self,
        op: OperationId,
        changes: Vec<VaultChange>,
        mirror: ArmMirror,
        label: &'static str,
        assignment_action: &'static str,
    ) {
        // The operation's member is the profile the edit is about (a
        // rename's new name).
        let member = changes[0].username().to_string();
        self.operations.set(op, &member, Outcome::PENDING);
        for change in &changes {
            self.latest_write.insert(change.username().to_string(), op);
            if matches!(change, VaultChange::Remove(_)) {
                self.profile_edits.insert(change.username().to_string(), op);
            }
        }
        if let Some(card) = mirror.native_identity() {
            self.native_edits.insert((member.clone(), card), op);
        }
        let audit = if matches!(&mirror.0, ArmMirrorKind::Survival { .. }) {
            Some(ProfileAuditKind::SurvivalCurePoison)
        } else {
            mirror
                .script_settings_identity()
                .map(ProfileAuditKind::ScriptSettings)
        };
        self.writes.insert(
            op,
            PendingWrite {
                label,
                mirror,
                member,
                copy_start_hold: None,
                copy_abandoned: false,
            },
        );
        if let Some(writer) = self.writer.as_mut() {
            writer.submit(op, changes, assignment_action, audit);
        }
    }

    /// Persist a profile's auto-login; a running slot's arm follows once the
    /// write is durable. Never spawns or stops a slot.
    pub(crate) fn set_auto_login(&mut self, name: &str, on: bool) -> Result<OperationId, String> {
        let mut profile = self
            .vault
            .as_ref()
            .ok_or_else(|| "auto-login: vault locked".to_string())?
            .get(name)
            .cloned()
            .ok_or_else(|| format!("auto-login: no profile {name}"))?;
        profile.settings.auto_login = on;
        self.save_profile(profile, ArmMirror::auto_login(on), "auto-login")
    }

    /// Persist a profile's random-event guardian fields; a running slot's
    /// arm follows once the write is durable, so toggling off never acts or
    /// holds without a respawn.
    pub(crate) fn set_random_settings(
        &mut self,
        name: &str,
        random_events: bool,
        lamp_skill: &str,
        lamp_auto: bool,
    ) -> Result<OperationId, String> {
        let mut profile = self
            .vault
            .as_ref()
            .ok_or_else(|| "random: vault locked".to_string())?
            .get(name)
            .cloned()
            .ok_or_else(|| format!("random: no profile {name}"))?;
        profile.settings.random_events = random_events;
        profile.settings.lamp_skill = lamp_skill.to_string();
        profile.settings.lamp_auto = lamp_auto;
        let mirror = ArmMirror::guardian(random_events, lamp_skill.to_string(), lamp_auto);
        self.save_profile(profile, mirror, "random")
    }

    /// Persist one hostile random's policy and mirror it to a running slot
    /// once the vault write is durable.
    pub(crate) fn set_random_event_policy(
        &mut self,
        name: &str,
        event: &str,
        policy: crate::GuardianPolicy,
    ) -> Result<OperationId, String> {
        let mut profile = self
            .vault
            .as_ref()
            .ok_or_else(|| "random: vault locked".to_string())?
            .get(name)
            .cloned()
            .ok_or_else(|| format!("random: no profile {name}"))?;
        let event = event.trim().to_ascii_lowercase();
        profile
            .settings
            .set_random_event_policy(&event, policy.to_vault());
        self.save_profile(
            profile,
            ArmMirror::random_event_policy(event, policy),
            "random",
        )
    }

    /// Persist a profile's Cure poison setting through `save_profile` (the only write
    /// path). A running slot's arm follows once the write is durable, never before.
    pub(crate) fn set_survival_settings(
        &mut self,
        name: &str,
        cure_poison: crate::CurePoison,
    ) -> Result<OperationId, String> {
        let mut profile = self
            .vault
            .as_ref()
            .ok_or_else(|| "survival: vault locked".to_string())?
            .get(name)
            .cloned()
            .ok_or_else(|| format!("survival: no profile {name}"))?;
        profile.settings.survival.cure_poison = cure_poison.to_vault();
        self.save_profile(profile, ArmMirror::survival(cure_poison), "survival")
    }

    /// The profile a form's Save writes: the draft's credentials over the existing row's
    /// uid and settings, or a new row with a fresh uid. `None` while the vault is locked.
    pub(crate) fn compose_profile(
        &self,
        rename_from: Option<&str>,
        username: &str,
        draft: &crate::ProfileDraft,
        form_open: bool,
    ) -> Option<Profile> {
        let vault = self.vault.as_ref()?;
        let existing = vault.get(rename_from.unwrap_or(username)).cloned();
        let staged = draft.settings().settings();
        Some(Profile {
            uid: existing
                .as_ref()
                .map(|p| p.uid)
                .unwrap_or_else(|| self.fresh_uid()),
            username: username.to_string(),
            password: draft.password_secret().clone(),
            settings: existing
                .map(|p| {
                    let mut settings = p.settings;
                    if form_open {
                        settings.world = staged.world;
                        settings.clue_duel_partner = staged.clue_duel_partner.trim().to_string();
                    }
                    settings
                })
                .unwrap_or_else(|| staged.clone()),
        })
    }

    /// Persist the cached tutorial state of `name` (an engine `getvar`
    /// reading, or the operator's [`crate::OperatorCommand::SkipTutorial`]).
    /// Unchanged state writes nothing.
    pub(crate) fn record_tutorial_state(
        &mut self,
        name: &str,
        skipped: bool,
    ) -> Result<Option<OperationId>, String> {
        let Some(mut profile) = self.vault.as_ref().and_then(|v| v.get(name)).cloned() else {
            return Ok(None);
        };
        if profile.settings.tutorial_skipped == Some(skipped) {
            return Ok(None);
        }
        profile.settings.tutorial_skipped = Some(skipped);
        self.save_profile(profile, ArmMirror::none(), "tutorial")
            .map(Some)
    }

    /// Persist `name`'s game-image raster mode.
    pub(crate) fn set_profile_raster(
        &mut self,
        name: &str,
        raster: crate::command::RasterMode,
    ) -> Result<Option<OperationId>, String> {
        let Some(mut profile) = self.vault.as_ref().and_then(|v| v.get(name)).cloned() else {
            return Ok(None);
        };
        profile.settings.raster = raster.to_vault();
        self.save_profile(profile, ArmMirror::none(), "render prefs")
            .map(Some)
    }

    /// Whether a vault is open.
    pub fn vault_open(&self) -> bool {
        self.vault.is_some()
    }

    /// The open vault for a staged profile change; moves
    /// [`Self::profiles_generation`] so a fleet model rebuilds its
    /// profile universe.
    pub(crate) fn vault_for_write(&mut self) -> Option<&mut Vault> {
        self.profiles_generation = self.profiles_generation.wrapping_add(1);
        self.vault.as_mut()
    }

    /// Moves whenever the vault's profile rows may have changed (a staged
    /// create, rename, delete or settings write, a restore after a failed
    /// write, or a vault opened or replaced).
    pub fn profiles_generation(&self) -> u64 {
        self.profiles_generation
    }

    /// The staged (vault) row of `name`, as the forms show it.
    pub fn profile(&self, name: &str) -> Option<crate::ProfileView<'_>> {
        self.vault.as_ref()?.get(name).map(crate::ProfileView::new)
    }

    /// Every vault profile, in vault order.
    pub fn profiles(&self) -> impl Iterator<Item = crate::ProfileView<'_>> {
        self.vault
            .iter()
            .flat_map(|vault| vault.profiles().map(crate::ProfileView::new))
    }

    /// Whether `name` has no durable row yet: its first save (new or
    /// renamed profile) is still being written. Such a profile cannot be
    /// selected, loaded, removed or deleted until the write settles.
    pub fn profile_saving(&self, name: &str) -> bool {
        matches!(self.durable.get(name), Some(None))
    }

    /// The profile as last committed to disk: what a spawn or arm may use.
    /// Equal to the vault row unless a write for `name` is still queued.
    pub fn durable_profile(&self, name: &str) -> Option<&Profile> {
        match self.durable.get(name) {
            Some(durable) => durable.as_ref(),
            None => self.vault.as_ref().and_then(|v| v.get(name)),
        }
    }

    /// Record `name`'s durable value before its first queued change is
    /// staged. `None` when the vault is locked.
    pub(super) fn hold_durable(&mut self, name: &str) -> Option<()> {
        let current = self.vault.as_ref()?.get(name).cloned();
        self.durable.entry(name.to_string()).or_insert(current);
        Some(())
    }

    /// Failed profile writes since the last take, for the banner or status
    /// line (each displays as `label: error`).
    pub fn take_write_failures(&mut self) -> Vec<WriteFailure> {
        std::mem::take(&mut self.write_failures)
    }

    /// Register a form save `record` under its write's operation. It moves from
    /// [`Self::saves_in_flight`] to [`Self::take_settled_saves`] once the write settles.
    pub(crate) fn track_save(&mut self, record: SaveRecord) {
        self.saves.track(record);
    }

    /// The form saves whose writes have not settled, oldest first.
    pub fn saves_in_flight(&self) -> &[SaveRecord] {
        self.saves.in_flight()
    }

    /// The form saves settled since the last take, in the order they
    /// settled.
    pub fn take_settled_saves(&mut self) -> Vec<SaveSettled> {
        self.saves.take_settled()
    }

    /// Script-parameter writes settled since the last take: what was saved
    /// and, separately, what reached the run captured at edit time.
    pub fn take_settings_writes(&mut self) -> Vec<SettingsWrite> {
        std::mem::take(&mut self.settings_writes)
    }

    pub(crate) fn take_script_assignment_write(&mut self) -> Option<ScriptAssignmentWrite> {
        self.script_assignment_writes.pop_front()
    }

    /// Wait for every queued profile write and settle it. For startup and
    /// harness boundaries only: it blocks on disk I/O, so frame paths use
    /// [`Self::poll`] instead.
    pub fn flush_writes(&mut self) {
        self.take_preparations(true);
        let mut settled = false;
        while let Some(written) = self.writer.as_mut().and_then(ProfileWriter::wait_take) {
            self.settle_write(written);
            settled = true;
        }
        if settled {
            self.reconcile_after_writes();
        }
        self.take_native_deliveries(true);
    }
}
