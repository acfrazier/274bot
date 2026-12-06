//! Fleet membership: which profiles the operator loaded (in load order) and
//! which of them an explicit logout parked on the title screen. Renderer
//! state (chooser, grid, warnings) stays with each front end.
//!
//! The fleet view model lives here too. [`FleetModel`] is the one profile
//! universe (every vault profile and every loaded slot, one row per
//! identity), the marks, the filter and order, the shown rows and their
//! counts. Each front end holds one and lends it to the command seam; the
//! Fleet table, the MultiBox rail, the Grid and the TUI all read the same
//! rows, order and marks from it. It rebuilds its universe only when the
//! core's rows or the vault's profiles moved, and its shown rows only when
//! the universe, the filter, the order or the marks changed, so a steady
//! frame computes and allocates nothing.

mod card;
mod filter;
#[cfg(any(test, feature = "test-support"))]
mod fixtures;
mod marks;
mod model;
mod model_refresh;

pub(crate) use card::CardChoice;
pub use card::{FleetCard, FOCUSED_CARD_LABEL, OWN_CARD_LABEL};
pub use filter::{
    contains_ci, fill_visible_row_indices, fleet_row_matches, state_label, FleetFilter, NOT_LOADED,
};
pub use marks::{FleetMarkCounts, MarkOp, MarkPredicate, ShownMarks};
pub use model::FleetModel;

use std::collections::HashSet;

/// Ordered membership plus the logout latch. The latch is the set of names
/// an explicit logout placed on the title screen, so the next Login (not a
/// spawn-time auto-login) brings them back.
#[derive(Debug, Default)]
pub struct Fleet {
    members: Vec<String>,
    latch: HashSet<String>,
}

impl Fleet {
    pub fn members(&self) -> &[String] {
        &self.members
    }

    pub fn contains(&self, name: &str) -> bool {
        self.members.iter().any(|m| m == name)
    }

    /// Whether an explicit logout latched `name`.
    pub fn latched(&self, name: &str) -> bool {
        self.latch.contains(name)
    }

    /// Push each running name that is not already a member, preserving the
    /// `running` order.
    pub fn seed_running(&mut self, running: &[String]) {
        for name in running {
            if !self.contains(name) {
                self.members.push(name.clone());
            }
        }
    }

    /// Add a member. Returns false when it is already a member.
    pub fn add(&mut self, name: &str) -> bool {
        if self.contains(name) {
            return false;
        }
        self.members.push(name.to_string());
        true
    }

    /// Order the members by `rank` (the saved Load order), keeping the
    /// relative order of equal ranks; a member without a rank goes after
    /// every ranked one.
    pub(crate) fn sort_by_rank(&mut self, rank: impl Fn(&str) -> Option<usize>) {
        if self
            .members
            .windows(2)
            .all(|pair| rank_key(&rank, &pair[0]) <= rank_key(&rank, &pair[1]))
        {
            return;
        }
        self.members.sort_by_key(|name| rank_key(&rank, name));
    }

    /// Drop a member; the session stops its slot separately.
    pub fn remove(&mut self, name: &str) {
        self.members.retain(|n| n != name);
    }

    /// What the selection should become after `gone` is removed: unchanged
    /// unless `gone` was selected, then the previous member, else the next
    /// member, else none.
    pub fn focus_neighbour(&self, gone: &str, selected: Option<&str>) -> Option<String> {
        if selected != Some(gone) {
            return selected.map(String::from);
        }
        let idx = self.members.iter().position(|m| m == gone)?;
        if idx > 0 {
            Some(self.members[idx - 1].clone())
        } else {
            self.members.get(idx + 1).cloned()
        }
    }

    /// Record an intentional logout so auto-login is blocked until Login
    /// clears the latch.
    pub fn latch_logout(&mut self, name: &str) {
        self.latch.insert(name.to_string());
    }

    pub fn clear_latch(&mut self, name: &str) {
        self.latch.remove(name);
    }

    /// Auto-login only when asked to and the name is not latched by an
    /// explicit logout.
    pub fn should_auto_login(&self, name: &str, auto_login: bool) -> bool {
        auto_login && !self.latch.contains(name)
    }
}

/// The sort key of a member: its rank, unranked last.
fn rank_key(rank: &impl Fn(&str) -> Option<usize>, name: &str) -> usize {
    rank(name).unwrap_or(usize::MAX)
}
