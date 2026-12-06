//! The session's row accessors: the vault and Play handles, slot IO, status
//! rows, transitions and the front end's per-slot view.

use std::collections::HashMap;

use host_play::{Play, SlotStatus};
use vault::Vault;

use super::types::SlotTransition;
use super::OperatorSession;

impl<Io> OperatorSession<Io> {
    pub(crate) fn vault(&self) -> Option<&Vault> {
        self.vault.as_ref()
    }
    pub(crate) fn play(&self) -> Option<&Play> {
        self.play.as_ref()
    }
    /// The play session, for front-end test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn play_for_test(&self) -> Option<&Play> {
        self.play.as_ref()
    }
    /// The play session, for front-end test fixtures (writes).
    #[cfg(any(test, feature = "test-support"))]
    pub fn play_mut_for_test(&mut self) -> Option<&mut Play> {
        self.play.as_mut()
    }
    /// Surface IO of every slot this session spawned (or retains for a
    /// terminal lifetime).
    pub fn slots(&self) -> &HashMap<String, Io> {
        &self.slots
    }
    pub fn slot_io(&self, name: &str) -> Option<&Io> {
        self.slots.get(name)
    }
    pub fn removal_pending(&self, name: &str) -> bool {
        self.removals.contains_key(name)
    }
    /// Rows from the last [`Self::poll`] (or [`Self::start`]).
    #[cfg(any(test, feature = "test-support"))]
    pub fn statuses_for_test(&self) -> &[SlotStatus] {
        &self.statuses
    }
    /// Find a terminal startup failure among slots owned by the live runner.
    #[cfg(feature = "live-harness")]
    pub fn live_terminal_startup_failure(&self) -> Option<String> {
        self.play
            .as_ref()
            .and_then(|_| self.live_runner.terminal_startup_failure(&self.statuses))
    }
    /// Copy the rows into a front end's retained vector, reusing its row
    /// buffers: no allocation when nothing grew.
    pub fn copy_statuses_into(&self, out: &mut Vec<SlotStatus>) {
        out.truncate(self.statuses.len());
        let kept = out.len();
        out.clone_from_slice(&self.statuses[..kept]);
        out.extend_from_slice(&self.statuses[kept..]);
    }
    pub(crate) fn status(&self, name: &str) -> Option<&SlotStatus> {
        self.statuses.iter().find(|s| s.username == name)
    }
    /// The raw status row of `name`, for front-end test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn status_for_test(&self, name: &str) -> Option<&SlotStatus> {
        self.status(name)
    }
    /// Status changes observed by the last poll.
    pub fn transitions(&self) -> &[SlotTransition] {
        &self.transitions
    }
    /// `name`'s status row.
    pub fn slot_view(&self, name: &str) -> Option<crate::SlotView<'_>> {
        self.status(name).map(crate::SlotView::new)
    }
    /// Whether `name` has a status row.
    pub fn has_status(&self, name: &str) -> bool {
        self.status(name).is_some()
    }
}
