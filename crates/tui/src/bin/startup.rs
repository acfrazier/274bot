//! Deferred startup work: queueing, pruning and applying Load + Login
//! targets in the reconciled saved order.

use super::*;

fn startup_identity_exists(core: &OperatorSession<()>, identity: &ProfileIdentity) -> bool {
    core.profiles()
        .any(|profile| ProfileIdentity::uid(profile.uid()) == *identity)
}

fn startup_sort_key(core: &OperatorSession<()>, identity: &ProfileIdentity) -> usize {
    core.profiles()
        .find(|profile| ProfileIdentity::uid(profile.uid()) == *identity)
        .and_then(|profile| core.profile_order().position(profile.username()))
        .unwrap_or(usize::MAX)
}

impl TuiSession {
    fn startup_profile_name(&self, identity: ProfileIdentity) -> Option<&str> {
        self.core
            .profiles()
            .find(|profile| ProfileIdentity::uid(profile.uid()) == identity)
            .map(|profile| profile.username())
    }

    /// Remove deleted profiles without cancelling other startup targets.
    pub(super) fn prune_startup_targets(&mut self) {
        let core = &self.core;
        self.startup_profiles
            .retain(|identity| startup_identity_exists(core, identity));
        if self
            .startup_focus
            .is_some_and(|identity| !self.startup_profiles.contains(&identity))
        {
            self.startup_focus = self.startup_profiles.last().copied();
        }
        if self.startup_profiles.is_empty() && !self.startup_default_pending {
            self.startup_focus = None;
            self.startup_focus_cancelled = false;
        }
    }

    /// Cancel only `identity` from the deferred startup work.
    pub(super) fn cancel_startup_target(&mut self, identity: ProfileIdentity) -> bool {
        let before = self.startup_profiles.len();
        self.startup_profiles.retain(|queued| *queued != identity);
        let cancelled = self.startup_profiles.len() != before;
        if cancelled && self.startup_focus == Some(identity) {
            self.startup_focus = self.startup_profiles.last().copied();
        }
        if self.startup_profiles.is_empty() && !self.startup_default_pending {
            self.startup_focus = None;
            self.startup_focus_cancelled = false;
        }
        cancelled
    }

    /// Supersede only focus; the deferred startup loads and logins remain.
    pub(super) fn cancel_startup_focus(&mut self) {
        if self.startup_default_pending
            || !self.startup_profiles.is_empty()
            || self.startup_focus.is_some()
        {
            self.startup_focus_cancelled = true;
        }
    }

    fn queue_startup_profile(&mut self, identity: ProfileIdentity) {
        if !self.startup_profiles.contains(&identity) {
            self.startup_profiles.push(identity);
        }
    }

    pub(super) fn queue_startup_focus(&mut self, name: &str) {
        let Some(identity) = self.core.profile_identity(name) else {
            return;
        };
        self.queue_startup_profile(identity);
        self.startup_focus = Some(identity);
        self.startup_focus_cancelled = false;
    }

    /// Choose the default only after shared preparation reconciles profile order.
    pub(super) fn queue_default_startup(&mut self) {
        self.startup_default_pending = false;
        let Some(name) = self.core.profile_order().names().first() else {
            return;
        };
        let Some(identity) = self.core.profile_identity(name) else {
            return;
        };
        self.queue_startup_profile(identity);
        if self.startup_focus.is_none() && !self.startup_focus_cancelled {
            self.startup_focus = Some(identity);
        }
    }

    /// Load and log in each unique startup target in the reconciled saved order.
    pub(super) fn apply_startup_requests(&mut self) {
        self.prune_startup_targets();
        let core = &self.core;
        self.startup_profiles
            .sort_unstable_by_key(|identity| startup_sort_key(core, identity));
        let queued = std::mem::take(&mut self.startup_profiles);
        let focus = self.startup_focus.take();
        let cancel_focus = std::mem::take(&mut self.startup_focus_cancelled);
        self.startup_default_pending = false;
        for identity in queued {
            if let Some(name) = self.startup_profile_name(identity).map(str::to_owned) {
                self.load_and_login(&name);
            }
        }
        if !cancel_focus {
            if let Some(name) =
                focus.and_then(|identity| self.startup_profile_name(identity).map(str::to_owned))
            {
                self.focus(&name);
            }
        }
    }
}
