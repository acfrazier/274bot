//! [`SlotDetail`]'s native-status projection and its test fixture seams.

#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;

use crate::scripts::{ScriptRunState as RunState, StatusView};

#[cfg(any(test, feature = "test-support"))]
use super::fleet_row::FleetRow;
use super::script::{
    park_reason, parked, script_status_label, text_field, ReasonLine, ScriptPhase,
};
use super::slot_detail::SlotDetail;

impl SlotDetail {
    /// The focused slot's native status, including its last status after the run ends.
    /// Returns `None` when the slot has no native status to retain.
    pub fn native_status(&self) -> Option<StatusView<'_>> {
        self.native_status.as_deref().map(StatusView::new)
    }

    /// Replaces the retained native status (fixtures; the field is private).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_native_status(mut self, status: Option<Arc<script::native::ScriptStatus>>) -> Self {
        self.native_status = status;
        self
    }

    /// The phase and park reason the Status card shows for this slot's
    /// script. `None` when no script runs and no terminal failure remains.
    pub fn script_phase(&self) -> Option<ScriptPhase<'_>> {
        let view = self.native_status()?;
        let status = view.status();
        if self.row.script == RunState::Idle && status.failure.is_none() {
            return None;
        }
        Some(ScriptPhase {
            label: script_status_label(self.row.script, Some(view)),
            phase: if parked(status) {
                Some("blocked")
            } else {
                text_field(status, "action_state").or_else(|| text_field(status, "phase"))
            },
            reason: park_reason(status)
                .or_else(|| text_field(status, "waiting_for"))
                .map(ReasonLine::new),
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl SlotDetail {
    /// Mutable fleet row, for test fixtures.
    pub fn row_mut(&mut self) -> &mut FleetRow {
        &mut self.row
    }

    /// Set the phase status line (test fixtures).
    pub fn set_state(&mut self, state: impl Into<String>) {
        self.state = state.into();
    }

    /// Set the open main modal interface (test fixtures).
    pub fn set_modal(&mut self, modal: i32) {
        self.modal = modal;
    }

    /// Replace the projected fleet row (test fixtures).
    pub fn set_row(&mut self, row: FleetRow) {
        self.row = row;
    }

    /// Set the published tile (test fixtures).
    pub fn set_tile(&mut self, tile: (i32, i32, i32)) {
        self.tile = tile;
    }

    /// Set the ready-tile (test fixtures).
    pub fn set_ready_tile(&mut self, tile: Option<(i32, i32, i32)>) {
        self.ready_tile = tile;
    }

    /// Set the local-player name (test fixtures).
    pub fn set_player(&mut self, player: impl Into<String>) {
        self.player = player.into();
    }

    /// Set the retained manual WalkTo reason (test fixtures).
    pub fn set_manual_walk_risk(&mut self, reason: Option<Arc<str>>) {
        self.manual_walk_risk = reason;
    }

    /// Set the typed survival report (test fixtures).
    pub fn set_survival(&mut self, survival: script::survival::SurvivalReport) {
        self.survival = survival;
    }
}
