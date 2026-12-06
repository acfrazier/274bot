use std::path::Path;

use super::work::AssignmentDeferError;
use crate::scripts::{Scripts, StartKind};

impl Scripts {
    pub(crate) fn has_start_preparation(&self, profile: &str) -> bool {
        self.async_work.starts.contains_key(profile)
    }

    /// Whether `profile` waits in a marked catalog restart
    /// (`pending_marked_action`).
    pub(in crate::scripts) fn pending_marked_restart(&self, profile: &str) -> bool {
        self.async_work
            .pending_marked_action
            .as_ref()
            .is_some_and(|action| marked_restart_waiting(action, profile))
    }

    pub(in crate::scripts) fn start_preparation_pending(&self) -> bool {
        !self.async_work.starts.is_empty()
            || self
                .async_work
                .pending_marked_action
                .as_ref()
                .is_some_and(|action| action.restart)
    }

    pub(in crate::scripts) fn tallied_start_preparation_pending(&self) -> bool {
        self.async_work
            .starts
            .values()
            .any(|preparation| preparation.demand.tallied)
            || self
                .async_work
                .pending_marked_action
                .as_ref()
                .is_some_and(|action| action.restart)
    }

    pub(in crate::scripts) fn cancel_start_preparation(
        &mut self,
        profile: &str,
    ) -> Option<(StartKind, bool)> {
        self.async_work
            .starts
            .remove(profile)
            .map(|preparation| (preparation.demand.kind, preparation.demand.tallied))
    }

    pub(in crate::scripts) fn cancel_all_start_preparations(
        &mut self,
    ) -> Vec<(String, StartKind, bool)> {
        self.async_work
            .starts
            .drain()
            .map(|(profile, preparation)| {
                (profile, preparation.demand.kind, preparation.demand.tallied)
            })
            .collect()
    }

    pub(crate) fn defer_pending_catalog_assignment(
        &mut self,
        action: crate::marked::PendingCatalogAssignment,
    ) -> Result<(), AssignmentDeferError> {
        if self.async_work.pending_marked_action.is_some() {
            return Err(AssignmentDeferError::AlreadyWaiting);
        }
        self.async_work.pending_marked_action = Some(action);
        Ok(())
    }

    pub(crate) fn take_pending_catalog_assignment(
        &mut self,
    ) -> Option<crate::marked::PendingCatalogAssignment> {
        self.async_work.pending_marked_action.take()
    }

    pub(in crate::scripts) fn cancel_pending_catalog_assignment(
        &mut self,
        profile: Option<&str>,
    ) -> Option<Vec<String>> {
        let mut action = self.async_work.pending_marked_action.take()?;
        if !action.restart {
            self.async_work.pending_marked_action = Some(action);
            return None;
        }
        let cancelled = if let Some(profile) = profile {
            let Some(index) = action.profiles.iter().position(|name| name == profile) else {
                self.async_work.pending_marked_action = Some(action);
                return None;
            };
            vec![action.profiles.remove(index)]
        } else {
            std::mem::take(&mut action.profiles)
        };
        if !action.profiles.is_empty() {
            self.async_work.pending_marked_action = Some(action);
        }
        Some(cancelled)
    }

    pub(crate) fn catalog_scan_root(&self) -> Option<&Path> {
        self.catalog_root.as_deref()
    }
}

fn marked_restart_waiting(action: &crate::marked::PendingCatalogAssignment, profile: &str) -> bool {
    action.restart && action.profiles.iter().any(|p| p == profile)
}
