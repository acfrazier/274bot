//! Profile identity and the saved Load order: names, ranks, reconcile with
//! the vault, and the order's durable writes.

use super::*;
use api::hostlog::{Category, Level};

impl<Io> OperatorSession<Io> {
    /// Vault usernames plus any running slot outside the vault.
    /// The stable selection identity for a vault profile. Front ends use this
    /// instead of display names when they mirror marked rows.
    pub fn profile_identity(&self, name: &str) -> Option<crate::selection::ProfileIdentity> {
        self.vault
            .as_ref()
            .and_then(|vault| vault.get(name))
            .map(|profile| crate::selection::ProfileIdentity::uid(profile.uid))
    }

    /// [`Self::profile_identity`], or the deterministic fixture identity
    /// for a name with no vault row (it marks nothing real).
    pub fn profile_identity_or_synthetic(&self, name: &str) -> crate::selection::ProfileIdentity {
        self.profile_identity(name)
            .unwrap_or_else(|| crate::selection::ProfileIdentity::synthetic(name))
    }

    /// Every profile name: the vault's in the saved Load order, then any
    /// live slot without a vault row.
    pub fn profile_names(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        if let Some(vault) = self.vault.as_ref() {
            names.extend(
                self.profile_order
                    .names()
                    .iter()
                    .filter(|name| vault.get(name).is_some())
                    .cloned(),
            );
            for profile in vault.profiles() {
                if !names.contains(&profile.username) {
                    names.push(profile.username.clone());
                }
            }
        }
        for s in &self.statuses {
            if !names.contains(&s.username) {
                names.push(s.username.clone());
            }
        }
        names
    }

    /// The saved Load order.
    pub fn profile_order(&self) -> &crate::profile_order::ProfileOrder {
        &self.profile_order
    }

    /// `name`'s place in the saved Load order; `None` for a name it does
    /// not hold (sorted after every ordered name).
    pub(crate) fn order_rank(&self, name: &str) -> Option<usize> {
        self.profile_order.position(name)
    }

    /// Follow the stored Load order when the latest durable snapshot moved it. A
    /// pending reorder keeps its preview until it settles; a failed one reverts to
    /// the durable copy ([`Self::revert_profile_order`]).
    pub(crate) fn follow_profile_order(
        &mut self,
        snapshot: &crate::prefs::PreferenceSnapshot,
        first: bool,
    ) {
        let value = snapshot
            .document()
            .get(crate::profile_order::PROFILE_ORDER_KEY);
        let pending = !self.order_writes.is_empty()
            || matches!(
                self.settings.status(crate::Setting::ProfileOrder),
                crate::SettingStatus::Pending
            );
        if value.is_some() {
            self.order_saved = true;
        } else if first && !pending {
            self.order_saved = false;
        }
        if !first && self.durable_order_doc.as_ref() == value {
            return;
        }
        self.durable_order_doc = value.cloned();
        let loaded = crate::profile_order::ProfileOrder::from_value(value);
        if !pending {
            self.profile_order.replace(loaded);
            self.durable_order.assign_from(&self.profile_order);
            self.profiles_generation = self.profiles_generation.wrapping_add(1);
        } else {
            self.durable_order.replace(loaded);
        }
        self.order_reconciled_at = None;
        self.reconcile_profile_order();
    }

    /// Make the saved order match the vault (seed, append, drop) and the fleet
    /// members. A profile missing from the vault stays while its write is queued, so
    /// a failed write can restore its place.
    pub(crate) fn reconcile_profile_order(&mut self) {
        if self.order_reconciled_at == Some(self.profiles_generation) {
            return;
        }
        let mut created = std::mem::take(&mut self.created_since_reconcile);
        let changed = match self.vault.as_ref() {
            Some(vault) => {
                let durable = &self.durable;
                let pending = |uid: i32| profile_write_pending(durable, uid);
                // The durable copy follows the vault too, so a failed
                // write's revert shows current names.
                self.durable_order
                    .reconcile(vault_profile_rows(vault), pending, &created);
                self.profile_order
                    .reconcile(vault_profile_rows(vault), pending, &created)
            }
            None => crate::profile_order::Reconciled::default(),
        };
        created.clear();
        self.created_since_reconcile = created;
        if changed.stored_changed || changed.sequence_changed {
            self.profiles_generation = self.profiles_generation.wrapping_add(1);
        }
        if changed.stored_changed && self.order_saved {
            self.persist_profile_order_quietly();
        }
        self.order_reconciled_at = Some(self.profiles_generation);
        self.sort_members_by_order();
    }

    /// After profile writes settle: a held deletion may be durable now, so
    /// reconcile again (dropping it from the saved order).
    pub(super) fn reconcile_after_writes(&mut self) {
        if self.profile_order.holds_deleted() {
            self.order_reconciled_at = None;
            self.reconcile_profile_order();
        }
    }

    /// Uid for a new profile: above every uid the vault or the saved order has held,
    /// so a deleted profile's uid is never reused.
    pub fn fresh_uid(&self) -> i32 {
        let vault = self.vault.as_ref().map(crate::profiles::next_vault_uid);
        let order = self
            .profile_order
            .max_uid()
            .max(self.durable_order.max_uid())
            .saturating_add(1);
        vault.unwrap_or(crate::profiles::FIRST_UID).max(order)
    }

    /// Order the fleet members by the saved order (stable: a member the
    /// order lacks keeps its place after the ordered ones). A login
    /// already queued keeps its queue place.
    pub(crate) fn sort_members_by_order(&mut self) {
        let order = &self.profile_order;
        self.fleet.sort_by_rank(|name| order.position(name));
    }

    /// Write the saved order outside a command (a rename, a reconcile). A
    /// queued write is polled by [`Self::poll`]; a failure is logged.
    pub(super) fn persist_profile_order_quietly(&mut self) {
        let Some(preferences) = self.preferences() else {
            return;
        };
        match preferences.begin_set(
            crate::profile_order::PROFILE_ORDER_KEY,
            self.profile_order.to_value(),
        ) {
            // Nothing to wait for; the durable copy follows the snapshot.
            Ok(host_play::local_state::Update::Durable) => {
                let setting = crate::Setting::ProfileOrder;
                let had_failure = self.settings.failure(setting).is_some();
                self.settings.clear_failure(setting);
                if had_failure {
                    self.note_setting(setting, prefs::SettingEventState::Cleared);
                }
                self.note_setting(setting, prefs::SettingEventState::Saved);
            }
            Ok(host_play::local_state::Update::Queued(queued)) => {
                let setting = crate::Setting::ProfileOrder;
                let had_failure = self.settings.failure(setting).is_some();
                self.settings.begin(setting);
                if had_failure {
                    self.note_setting(setting, prefs::SettingEventState::Cleared);
                }
                self.order_writes.push(queued);
                self.note_setting(setting, prefs::SettingEventState::Pending);
            }
            Err(error) => self.fail_order_write(&error, false),
        }
    }

    /// Poll the order writes that are not commands. A failure stays on the Load order
    /// setting; the shown order keeps the vault's truth.
    pub(crate) fn poll_order_writes(&mut self) {
        let mut index = 0;
        while index < self.order_writes.len() {
            match self.order_writes[index].poll() {
                None => index += 1,
                Some(outcome) => {
                    self.order_writes.swap_remove(index);
                    match outcome {
                        Ok(()) => {
                            let setting = crate::Setting::ProfileOrder;
                            let had_failure = self.settings.failure(setting).is_some();
                            self.settings.succeed(setting);
                            if had_failure {
                                self.note_setting(setting, prefs::SettingEventState::Cleared);
                            }
                            self.note_setting(setting, prefs::SettingEventState::Saved);
                        }
                        Err(error) => self.fail_order_write(&error, true),
                    }
                }
            }
        }
    }

    pub(super) fn fail_order_write(
        &mut self,
        error: &crate::prefs::PreferenceError,
        was_pending: bool,
    ) {
        order_write_failed(error);
        let text = prefs::save_failure_text(Some("Load order"), error);
        let event_error = self
            .commands
            .watching_setting_events()
            .then(|| text.clone());
        let now = Instant::now();
        if was_pending {
            self.settings.fail(crate::Setting::ProfileOrder, text, now);
        } else {
            self.settings
                .fail_now(crate::Setting::ProfileOrder, text, now);
        }
        if let Some(error) = event_error {
            self.commands.note_setting_event(
                crate::Setting::ProfileOrder.identity(),
                prefs::SettingEventState::Failed,
                Some(error),
            );
        }
    }
}

/// Log a saved Load order write that failed outside a command. An unknown-outcome
/// save is not logged as unwritten.
fn order_write_failed(error: &crate::prefs::PreferenceError) {
    if error.outcome_unknown() {
        host_log!(
            Category::Lifecycle,
            Level::Warn,
            "profile order: the saved Load order write ended with an unknown outcome: {error}"
        );
    } else {
        host_log!(
            Category::Lifecycle,
            Level::Warn,
            "profile order: the saved Load order was not written: {error}"
        );
    }
}

fn vault_profile_rows(vault: &Vault) -> impl Iterator<Item = (i32, &str)> {
    vault
        .profiles()
        .map(|profile| (profile.uid, profile.username.as_str()))
}

fn write_holds_uid(profile: &Option<Profile>, uid: i32) -> bool {
    profile.as_ref().is_some_and(|p| p.uid == uid)
}

fn profile_write_pending(durable: &HashMap<String, Option<Profile>>, uid: i32) -> bool {
    durable
        .values()
        .any(|profile| write_holds_uid(profile, uid))
}
