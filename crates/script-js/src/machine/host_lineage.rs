//! Host start lineage and capture of parent authority.

use super::family::Handle;
use super::host::Host;
use super::row::Row;
use super::seat_start::{CapturedLineage, StartContext};

impl Host {
    pub(super) fn start_context_for(&self, parent: Option<Handle>) -> StartContext {
        let Some(handle) = parent else {
            return StartContext::default();
        };
        if let Some(row) = self.rows.iter().find(|row| row.handle == handle) {
            return row.start_context();
        }
        if let Some(row) = self.stepping.iter().find(|row| row.handle == handle) {
            return row.start_context();
        }
        if let Some(revoked) = self
            .revoked_local
            .iter()
            .find(|revoked| revoked.handle == handle)
        {
            return revoked.context;
        }
        if handle < self.revoked_floor {
            return StartContext {
                history_expired: true,
                ..StartContext::default()
            };
        }
        if handle < self.next {
            // Ordinary completion is not a continuation authority.
            StartContext::default()
        } else {
            StartContext {
                parent_revoked: true,
                ..StartContext::default()
            }
        }
    }

    pub(super) fn capture_push(&self, parent: Option<Handle>) -> CapturedLineage {
        match parent {
            Some(handle) if self.execution.is_some() => self.capture_of(handle),
            _ => CapturedLineage::default(),
        }
    }

    /// The lineage a push under the row `handle` captures: a live row, a stepping row, a revoked
    /// row, or nothing when the handle is out of range.
    fn capture_of(&self, handle: Handle) -> CapturedLineage {
        if let Some(row) = self.rows.iter().find(|row| row.handle == handle) {
            return row.capture();
        }
        if let Some(row) = self.stepping.iter().find(|row| row.handle == handle) {
            return row.capture();
        }
        if let Some(revoked) = self
            .revoked_local
            .iter()
            .find(|revoked| revoked.handle == handle)
        {
            return CapturedLineage {
                dropped: true,
                ..revoked.lineage
            };
        }
        if handle < self.revoked_floor || handle >= self.next {
            return CapturedLineage {
                dropped: true,
                ..CapturedLineage::default()
            };
        }
        CapturedLineage::default()
    }

    pub(super) fn remember_revoked(&mut self, row: &Row) {
        if row.handle < self.revoked_floor
            || self
                .revoked_local
                .iter()
                .any(|revoked| revoked.handle == row.handle)
        {
            return;
        }
        if self.revoked_local.len() == api::script_contract::REVOKED_RING {
            if let Some(oldest) = self.revoked_local.pop_front() {
                self.revoked_floor = self.revoked_floor.max(oldest.handle.saturating_add(1));
            }
        }
        self.revoked_local.push_back(row.revoked_record());
    }
    pub(super) fn is_revoked(&self, handle: Handle) -> bool {
        self.revoked_local
            .iter()
            .any(|revoked| revoked.handle == handle)
    }
}
