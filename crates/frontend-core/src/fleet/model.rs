//! The fleet view model: one row per profile identity, the marks, the
//! filter and order, and the shown rows. [`FleetModel`] holds the universe
//! state and the read accessors the front ends show; the rebuild and the
//! mutators live in [`super::model_refresh`], the fixture seams in
//! [`super::fixtures`].

use crate::command::FleetOrder;
use crate::selection::{MarkedSelection, ProfileIdentity};
use crate::views::FleetRow;

use super::card::{CardLabel, FleetCard};
use super::filter::FleetFilter;
use super::marks::{FleetMarkCounts, ShownMarks};

/// The fleet view model: one row per profile identity, in the saved Load
/// order (loaded and not loaded together; a loaded slot without a vault
/// row last), the marks, the filter and order, and the shown rows. Each front
/// end holds one and lends it to [`crate::OperatorSession::submit`] through
/// [`crate::Models::with_fleet`]; its mutators are crate-private, so marks,
/// filter and order change only through commands.
///
/// [`FleetModel::refresh`] follows the core: it rebuilds the universe only when
/// the projected rows or the vault's profiles moved. The shown rows and the
/// counts are recomputed only when the universe, the filter, the order or
/// the marks changed. [`FleetModel::generation`] moves whenever anything a front
/// end shows from here changed, so a label cache keyed on it rebuilds only
/// then.
///
/// Marks are dropped only when their profile leaves the universe (its
/// vault row was deleted, or an unsaved loaded slot was removed); a filter
/// never drops a mark, and unloading a vault profile keeps it.
#[derive(Debug)]
pub struct FleetModel {
    pub(super) marks: MarkedSelection,
    pub(super) filter: FleetFilter,
    pub(super) rows: Vec<FleetRow>,
    pub(super) ids: Vec<ProfileIdentity>,
    pub(super) shown: Vec<usize>,
    /// Parallel to `rows`: whether the row is shown.
    pub(super) shown_flags: Vec<bool>,
    pub(super) counts: FleetMarkCounts,
    /// The core's rows generation and profiles generation the universe was
    /// built from.
    pub(super) seen: Option<(u64, u64)>,
    pub(super) generation: u64,
    /// Reused sorted identity buffer for de-duplication and mark pruning.
    pub(super) scratch: Vec<ProfileIdentity>,
    /// Reused flags: which projected rows a rebuild has placed.
    pub(super) placed: Vec<bool>,
    /// Moves whenever the universe was rebuilt (row contents may have
    /// changed), never for a filter, order or mark change.
    pub(super) rows_generation: u64,
    /// The card the fleet buttons use, and the one staged for the next
    /// [`crate::command::FleetCommand::SetFleetCard`].
    pub(super) card: FleetCard,
    pub(super) staged_card: Option<FleetCard>,
    /// The card label and the inputs it was built from
    /// ([`FleetModel::sync_card_label`]).
    pub(super) card_label: CardLabel,
}

impl Default for FleetModel {
    fn default() -> Self {
        Self::new()
    }
}

impl FleetModel {
    /// An empty model in load order with no filter and no marks.
    pub fn new() -> Self {
        Self {
            marks: MarkedSelection::default(),
            filter: FleetFilter::new(FleetOrder::LoadOrder),
            rows: Vec::new(),
            ids: Vec::new(),
            shown: Vec::new(),
            shown_flags: Vec::new(),
            counts: FleetMarkCounts::default(),
            seen: None,
            generation: 0,
            scratch: Vec::new(),
            placed: Vec::new(),
            rows_generation: 0,
            card: FleetCard::OWN,
            staged_card: None,
            card_label: CardLabel::default(),
        }
    }

    /// Every profile's row, in the universe's order (see the type docs).
    /// Index it with [`FleetModel::shown`].
    pub fn rows(&self) -> &[FleetRow] {
        &self.rows
    }

    /// The identities parallel to [`FleetModel::rows`].
    pub fn identities(&self) -> &[ProfileIdentity] {
        &self.ids
    }

    /// Row `index`'s identity.
    pub fn identity(&self, index: usize) -> Option<ProfileIdentity> {
        self.ids.get(index).copied()
    }

    /// The row index of `identity`.
    pub fn index_of(&self, identity: ProfileIdentity) -> Option<usize> {
        self.ids.iter().position(|id| *id == identity)
    }

    /// The row index of the profile called `name`.
    pub fn index_of_name(&self, name: &str) -> Option<usize> {
        self.rows.iter().position(|row| row.name() == name)
    }

    /// The indices of the rows the filter shows, in the order.
    pub fn shown(&self) -> &[usize] {
        &self.shown
    }

    /// Whether row `index` is shown.
    pub fn is_shown(&self, index: usize) -> bool {
        self.shown_flags.get(index).copied().unwrap_or(false)
    }

    /// Whether `identity` is in the scope a fleet action covers while
    /// nothing is marked: a loaded, shown row.
    pub fn in_unmarked_scope(&self, identity: ProfileIdentity) -> bool {
        self.index_of(identity)
            .is_some_and(|index| self.is_shown(index) && self.rows[index].loaded())
    }

    /// The shown rows with their indices, in the order.
    pub fn shown_rows(&self) -> impl Iterator<Item = (usize, &FleetRow)> + '_ {
        self.shown.iter().map(|&index| (index, &self.rows[index]))
    }

    /// The identities of the shown rows: the rows "mark all shown" marks.
    pub fn shown_identities(&self) -> impl Iterator<Item = ProfileIdentity> + '_ {
        self.shown.iter().map(|&index| self.ids[index])
    }

    /// The marks.
    pub fn marks(&self) -> &MarkedSelection {
        &self.marks
    }

    /// Whether row `index` is marked.
    pub fn is_marked(&self, index: usize) -> bool {
        self.ids
            .get(index)
            .is_some_and(|identity| self.marks.contains(*identity))
    }

    /// Mark and row counts.
    pub fn counts(&self) -> FleetMarkCounts {
        self.counts
    }

    /// The filter text and order.
    pub fn filter(&self) -> &FleetFilter {
        &self.filter
    }

    /// The staged filter text, for a text field to edit; the shown rows
    /// follow it only when [`crate::command::FleetCommand::SetFleetFilter`]
    /// commits it.
    pub fn staged_filter_mut(&mut self) -> &mut String {
        self.filter.staged_mut()
    }

    /// The row order.
    pub fn order(&self) -> FleetOrder {
        self.filter.order()
    }

    /// Moves whenever the rows, the shown rows, the marks, the filter or
    /// the order changed.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Moves whenever the universe was rebuilt, so a cache of per-row
    /// labels rebuilds only then (not for a filter, order or mark change).
    pub fn rows_generation(&self) -> u64 {
        self.rows_generation
    }

    /// The card the fleet buttons use.
    pub fn card(&self) -> &FleetCard {
        &self.card
    }

    /// Whether every, some or none of the shown rows is marked (the
    /// tri-state box over the shown rows).
    pub fn shown_marks(&self) -> ShownMarks {
        let counts = self.counts;
        if counts.shown_marked == 0 {
            ShownMarks::None
        } else if counts.shown_marked == counts.shown {
            ShownMarks::All
        } else {
            ShownMarks::Some
        }
    }
}
