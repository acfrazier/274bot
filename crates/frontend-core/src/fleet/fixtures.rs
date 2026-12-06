//! Fixture seams for the fleet view model: the test-only entry points the
//! front ends' tests use to drive the universe, the marks, the filter and
//! the order without a session or a command.

use crate::command::FleetOrder;
use crate::selection::ProfileIdentity;
use crate::views::FleetRow;

use super::model::FleetModel;

/// The row's identity for the fixture universe: the given id when there
/// is one, else the name's synthetic fixture identity.
#[cfg(any(test, feature = "test-support"))]
fn identity_for(ids: &[ProfileIdentity], index: usize, row: &FleetRow) -> ProfileIdentity {
    ids.get(index)
        .copied()
        .unwrap_or_else(|| ProfileIdentity::synthetic(row.name()))
}

#[cfg(any(test, feature = "test-support"))]
impl FleetModel {
    /// Fixture seam: replace the universe with `rows` (and their `ids`,
    /// parallel; a missing id is the name's fixture identity) without a
    /// session, as a refresh would.
    pub fn set_universe_for_test(&mut self, rows: Vec<FleetRow>, ids: &[ProfileIdentity]) {
        self.ids = rows
            .iter()
            .enumerate()
            .map(|(index, row)| identity_for(ids, index, row))
            .collect();
        self.rows = rows;
        self.seen = None;
        self.universe_changed();
    }

    /// Fixture seam: mark or unmark `identity` without a command.
    pub fn set_mark_for_test(&mut self, identity: ProfileIdentity, marked: bool) {
        self.set_mark(identity, marked);
    }

    /// Fixture seam: mark every identity of `identities` without a command.
    pub fn mark_all_for_test(&mut self, identities: impl IntoIterator<Item = ProfileIdentity>) {
        self.mark_all(identities);
    }

    /// Fixture seam: drop every mark without a command.
    pub fn clear_marks_for_test(&mut self) {
        self.clear_marks();
    }

    /// Fixture seam: set the filter text and commit it without a command.
    pub fn set_filter_for_test(&mut self, text: &str) {
        let staged = self.filter.staged_mut();
        staged.clear();
        staged.push_str(text);
        self.commit_filter();
    }

    /// Fixture seam: set the order without a command.
    pub fn set_order_for_test(&mut self, order: FleetOrder) {
        self.set_order(order);
    }
}
