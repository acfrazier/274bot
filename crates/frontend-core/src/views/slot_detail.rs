//! [`SlotDetail`]: the selected slot's retained detail view. The native
//! status projection and the test fixture seams live in
//! [`super::slot_detail_native`].

use std::sync::Arc;
use std::time::Instant;

use api::lifecycle::LoginRefusal;

use super::fleet_row::FleetRow;

/// The selected slot's detail. Only this slot is materialized.
#[derive(Debug, Default, PartialEq)]
pub struct SlotDetail {
    pub(crate) row: FleetRow,
    /// One status line for the phase: `ingame scene 2`, `waiting in login
    /// queue (2/5)`, `login code 3: …`, …
    pub(crate) state: String,
    /// When the in-flight phase began, for an elapsed timer; `None` when no
    /// timer applies (ready, logged out, errors, a server countdown).
    pub(crate) since: Option<Instant>,
    /// Local-player name, empty until the player is observed.
    pub(crate) player: String,
    /// Published tile `(x, z, level)`; `-1` fields when not observed.
    pub(crate) tile: (i32, i32, i32),
    /// The tile routing may start from: only while ready.
    pub(crate) ready_tile: Option<(i32, i32, i32)>,
    /// Open main modal interface, -1 when none.
    pub(crate) modal: i32,
    /// `holding` while the welcome modal holds script work, or the bounded
    /// dismiss failure.
    pub(crate) welcome: Option<String>,
    /// Random-event guardian status: `dialog: mysterious old man`, with
    /// `(hold)` while the slot holds on it and `(off)` when the profile
    /// toggle is off (detection still runs).
    pub(crate) random: Option<String>,
    /// Latest typed survival decision from the slot's native runner.
    pub(crate) survival: script::survival::SurvivalReport,
    /// The profile's last successful script assignment (display name).
    pub(crate) card: Option<String>,
    /// Only focused detail retains the richer native output; fleet rows stay scalar.
    pub(crate) native_status: Option<Arc<script::native::ScriptStatus>>,
    /// Retained native/v2 walk reason; only the focused detail projects it.
    pub(crate) walk_risk: Option<Arc<str>>,
    /// Current or last manual WalkTo reason, separate from script ownership.
    pub(crate) manual_walk_risk: Option<Arc<str>>,
}

impl SlotDetail {
    /// Reuses the destination's buffers. Not [`Clone`]: seam views do not
    /// implement it.
    pub fn copy_from(&mut self, source: &Self) {
        self.row.copy_from(&source.row);
        self.state.clone_from(&source.state);
        self.since = source.since;
        self.player.clone_from(&source.player);
        self.tile = source.tile;
        self.ready_tile = source.ready_tile;
        self.modal = source.modal;
        self.welcome.clone_from(&source.welcome);
        self.random.clone_from(&source.random);
        self.survival = source.survival;
        self.card.clone_from(&source.card);
        self.native_status.clone_from(&source.native_status);
        self.walk_risk.clone_from(&source.walk_risk);
        self.manual_walk_risk.clone_from(&source.manual_walk_risk);
    }

    /// A retained copy of this detail.
    pub fn snapshot(&self) -> Self {
        let mut detail = Self::default();
        detail.copy_from(self);
        detail
    }

    /// The projected fleet row for this slot.
    pub fn row(&self) -> &FleetRow {
        &self.row
    }

    /// The selected slot's typed terminal server refusal.
    pub fn login_refusal(&self) -> Option<LoginRefusal> {
        self.row.login_refusal()
    }

    /// One status line for the phase.
    pub fn state(&self) -> &str {
        &self.state
    }

    /// The current login notice as a line of its own: `None` when no notice
    /// stands or when the state line already says it (an error phase that
    /// shows this same failure). Both front ends show it next to the state
    /// line, and in place of the `last error` row ([`FleetRow::last_error`]).
    pub fn login_notice_line(&self) -> Option<&str> {
        if self.row.login_refusal().is_some() {
            return None;
        }
        self.row
            .login_notice()
            .filter(|notice| *notice != self.state)
    }

    /// When the in-flight phase began, for an elapsed timer.
    pub fn since(&self) -> Option<Instant> {
        self.since
    }

    /// Local-player name, empty until the player is observed.
    pub fn player(&self) -> &str {
        &self.player
    }

    /// Published tile `(x, z, level)`; `-1` fields when not observed.
    pub fn tile(&self) -> (i32, i32, i32) {
        self.tile
    }

    /// The tile routing may start from: only while ready.
    pub fn ready_tile(&self) -> Option<(i32, i32, i32)> {
        self.ready_tile
    }

    /// Open main modal interface, -1 when none.
    pub fn modal(&self) -> i32 {
        self.modal
    }

    /// Welcome-modal hold or dismiss failure.
    pub fn welcome(&self) -> Option<&str> {
        self.welcome.as_deref()
    }

    /// Random-event guardian status line.
    pub fn random(&self) -> Option<&str> {
        self.random.as_deref()
    }

    /// The latest non-empty survival decision, if one is active.
    pub fn survival(&self) -> Option<script::survival::SurvivalReport> {
        (self.survival.decision != script::survival::Decision::None).then_some(self.survival)
    }

    /// The profile's last successful script assignment (display name).
    pub fn card(&self) -> Option<&str> {
        self.card.as_deref()
    }

    /// Retained native/v2 walk reason.
    pub fn walk_risk(&self) -> Option<&str> {
        self.walk_risk.as_deref()
    }

    /// Current or last manual WalkTo reason.
    pub fn manual_walk_risk(&self) -> Option<&str> {
        self.manual_walk_risk.as_deref()
    }
}
