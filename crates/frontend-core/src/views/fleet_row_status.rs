//! [`FleetRow`]'s status-facing derivations (the label, the lights, the
//! login notice), [`FleetCounts`] and the borrowed [`FleetView`] a front
//! end reads.

use std::fmt::Write as _;

use crate::operations::OperationReport;
use crate::scripts::ScriptRunState as RunState;
#[cfg(any(test, feature = "test-support"))]
use api::lifecycle::LoginRefusal;

use super::fleet_row::FleetRow;
use super::ops::OpBrief;
use super::phases::{Light, Phase, QueuePlace};
use super::refresh::Views;
use super::slot_detail::SlotDetail;

impl FleetRow {
    /// The current login notice, whatever the phase: `login {error}`, the
    /// same words as the error state line. The newest failed login keeps it
    /// through the retry's state changes until the bot logs in, a newer
    /// login fails, or [`crate::ERROR_MESSAGE_TIMEOUT`] passes.
    pub fn login_notice(&self) -> Option<&str> {
        self.login_notice.as_deref().map(String::as_str)
    }

    /// The last error as history, for a `last error` row: only while the
    /// phase is not an error (the state line then says it) and no login
    /// notice stands (the notice then says it). Both front ends show this.
    pub fn last_error(&self) -> Option<&str> {
        if self.phase.is_error() || self.login_notice.is_some() {
            return None;
        }
        self.error.as_deref()
    }

    /// Newest lifecycle operation on this slot.
    pub fn last_op(&self) -> Option<&OpBrief> {
        self.last_op.as_ref()
    }

    /// Narrow status label (`queued 2/5`, `logging in`, `running`, `blocked`, `idle`, …).
    pub fn brief(&self) -> &str {
        &self.brief
    }

    /// The bot is doing something the label calls `running`: a script is
    /// starting or running, its published walk is live, or a WalkTo walk is
    /// armed. Each is a separate fact; none is inferred from another.
    pub fn busy(&self) -> bool {
        matches!(self.script, RunState::Starting | RunState::Running)
            || self.script_walk
            || self.manual_walk
    }

    pub fn light(&self) -> Light {
        if self.phase.is_error() {
            Light::Red
        } else if !self.connected {
            Light::Grey
        } else if self.busy() {
            Light::Green
        } else {
            Light::Yellow
        }
    }

    /// A current error, a script error or a failed newest operation.
    pub fn has_failure(&self) -> bool {
        self.phase.is_error()
            || self.script == RunState::Error
            || self
                .last_op
                .as_ref()
                .is_some_and(|op| op.outcome().is_failed())
    }

    /// World number (when on a public world) and login phase. This is not
    /// [`Self::brief`]: a logged-in bot with no script is `ready`, not `idle`.
    /// A profile that is not loaded reads `not loaded`.
    pub fn write_world_login(&self, out: &mut String) {
        if !self.loaded {
            out.push_str(crate::fleet::NOT_LOADED);
            return;
        }
        if let Some(world) = self.world {
            let _ = write!(out, "w{world} ");
        }
        out.push_str(self.phase.label());
    }

    pub(crate) fn write_brief(&mut self) {
        self.brief.clear();
        if self.script == RunState::Running && self.parked {
            self.brief.push_str("blocked");
            return;
        }
        if self.script == RunState::Idle && self.write_idle_queue_brief() {
            return;
        }
        let text = match self.phase {
            Phase::Queued => {
                let place = self.queue.unwrap_or(QueuePlace::new(0, 0));
                let _ = write!(self.brief, "queued {}/{}", place.position, place.total);
                return;
            }
            Phase::Ready if self.busy() => "running",
            Phase::Ready => "idle",
            Phase::Preparing => "starting",
            Phase::LoginError => return self.write_login_error_brief(),
            phase => phase.label(),
        };
        self.brief.push_str(text);
    }

    /// The idle-queue label: a queued place shows while the phase does not
    /// carry its own error text.
    fn write_idle_queue_brief(&mut self) -> bool {
        let Some(place) = self.queue else {
            return false;
        };
        if matches!(
            self.phase,
            Phase::LoginError | Phase::Connecting | Phase::Preparing | Phase::Loading
        ) {
            return false;
        }
        let _ = write!(self.brief, "queued {}/{}", place.position, place.total);
        true
    }

    fn write_login_error_brief(&mut self) {
        if let Some(refusal) = self.login_refusal {
            let _ = write!(self.brief, "Login stopped (code {})", refusal.code());
            return;
        }
        self.brief.push_str("error");
    }
}

#[cfg(any(test, feature = "test-support"))]
impl FleetRow {
    /// Fixture seam for front-end view tests: `name` in `phase` on `world`
    /// (connected while loading or ready) at `queue`, with the label those
    /// facts derive.
    pub fn fixture(
        name: &str,
        phase: Phase,
        world: Option<u16>,
        queue: Option<QueuePlace>,
    ) -> Self {
        let mut row = Self {
            name: name.to_string(),
            loaded: true,
            world,
            phase,
            queue,
            connected: matches!(phase, Phase::Loading | Phase::Ready),
            ..Self::default()
        };
        row.write_brief();
        row
    }

    /// Set this row's lifecycle phase (test fixtures).
    pub fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
        self.write_brief();
    }

    /// Set this row's script run state (test fixtures).
    pub fn set_script(&mut self, script: RunState) {
        self.script = script;
        self.write_brief();
    }

    /// Mark this row loaded or not (test fixtures).
    pub fn set_loaded(&mut self, loaded: bool) {
        self.loaded = loaded;
    }

    /// Set the retained lifetime error (test fixtures).
    pub fn set_error(&mut self, error: Option<String>) {
        self.error = error;
    }

    /// Set the current login notice line (test fixtures).
    pub fn set_login_notice(&mut self, notice: Option<String>) {
        self.login_notice = notice.map(Box::new);
    }

    /// Set the typed terminal server refusal (test fixtures).
    pub fn set_login_refusal(&mut self, refusal: Option<LoginRefusal>) {
        self.login_refusal = refusal;
        self.write_brief();
    }

    /// Set the newest operation brief (test fixtures).
    pub fn set_last_op(&mut self, last_op: Option<OpBrief>) {
        self.last_op = last_op;
    }
}

/// Fleet totals for a header line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FleetCounts {
    /// Fleet members.
    pub loaded: usize,
    pub ready: usize,
    /// Members waiting for a login: queued, waiting to connect, or a failed
    /// login waiting for its retry (which also counts as failed). An error
    /// that holds the login for the operator is not waiting for a login.
    pub queued: usize,
    /// Members with [`FleetRow::has_failure`].
    pub failed: usize,
}

/// Borrowed projections, from [`crate::OperatorSession::fleet_view`].
#[derive(Clone, Copy)]
pub struct FleetView<'a> {
    pub(crate) views: &'a Views,
    pub(crate) last: Option<&'a OperationReport>,
}

impl<'a> FleetView<'a> {
    /// Moves whenever anything here changed (rows, counts or the detail).
    pub fn generation(&self) -> u64 {
        self.views.generation
    }

    /// Moves only when the rows or counts changed.
    pub fn rows_generation(&self) -> u64 {
        self.views.rows_generation
    }

    /// One row per fleet member, in load order.
    pub fn rows(&self) -> &'a [FleetRow] {
        &self.views.rows
    }

    /// Copy the rows into a front end's retained vector, reusing its row
    /// buffers: no allocation when nothing grew.
    pub fn copy_rows_into(&self, out: &mut Vec<FleetRow>) {
        let rows = self.rows();
        if out.len() > rows.len() {
            out.truncate(rows.len());
        }
        for (dest, src) in out.iter_mut().zip(rows.iter()) {
            dest.copy_from(src);
        }
        if out.len() < rows.len() {
            out.extend(rows[out.len()..].iter().map(FleetRow::snapshot));
        }
    }

    /// Copy the selected slot's detail into a front end's retained copy,
    /// reusing its buffers.
    pub fn copy_detail_into(&self, out: &mut Option<SlotDetail>) {
        match (out.as_mut(), self.detail()) {
            (Some(held), Some(detail)) => held.copy_from(detail),
            (_, Some(detail)) => *out = Some(detail.snapshot()),
            (_, None) => *out = None,
        }
    }

    /// `name`'s row: a member's, else the selected slot's.
    pub fn row(&self, name: &str) -> Option<&'a FleetRow> {
        if let Some(row) = self.views.rows.iter().find(|row| row.name == name) {
            return Some(row);
        }
        self.detail_row(name)
    }

    pub fn counts(&self) -> FleetCounts {
        self.views.counts
    }

    pub fn detail(&self) -> Option<&'a SlotDetail> {
        self.views.detail.as_ref()
    }

    /// The newest operation of any kind.
    pub fn last_operation(&self) -> Option<&'a OperationReport> {
        self.last
    }

    fn detail_row(&self, name: &str) -> Option<&'a FleetRow> {
        let detail = self.views.detail.as_ref()?;
        (detail.row.name == name).then_some(&detail.row)
    }
}
