//! The fleet view's filter and row order: the staged filter text, the
//! applied filter, the row order, and the match and ordering helpers the
//! shown rows and the front ends' row lists share.

use crate::command::FleetOrder;
use crate::views::{FleetRow, Phase};

/// ASCII case-insensitive substring test without allocating.
pub fn contains_ci(hay: &str, needle: &str) -> bool {
    let (hay, needle) = (hay.as_bytes(), needle.as_bytes());
    needle.is_empty()
        || hay
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// The status label of a profile that is not loaded: distinct from a
/// loaded bot's `offline`.
pub const NOT_LOADED: &str = "not loaded";

/// The row's status label; a member not projected yet is offline, and a
/// profile that is not loaded is [`NOT_LOADED`].
pub fn state_label(row: Option<&FleetRow>) -> &str {
    match row {
        Some(row) if !row.loaded() => NOT_LOADED,
        Some(row) => row.brief(),
        None => Phase::Offline.label(),
    }
}

/// The label the Status order sorts by: the phase, or [`NOT_LOADED`].
pub(super) fn status_key(row: Option<&FleetRow>) -> &str {
    match row {
        Some(row) if !row.loaded() => NOT_LOADED,
        Some(row) => row.phase().label(),
        None => Phase::Offline.label(),
    }
}

/// Whether one filter term matches: a name substring, `wN` / `world:N`,
/// or a status substring: the phase (`ready`, `queued`, `login error`, …)
/// or the row's brief (`running`, `idle`, `blocked`, …). A member the core
/// has not projected yet counts as offline. A profile that is not loaded
/// matches only its [`NOT_LOADED`] status.
pub(super) fn term_matches(name: &str, row: Option<&FleetRow>, term: &str) -> bool {
    if contains_ci(name, term)
        || contains_ci(status_key(row), term)
        || contains_ci(state_label(row), term)
    {
        return true;
    }
    let Some(number) = world_term(term) else {
        return false;
    };
    number
        .parse::<u16>()
        .is_ok_and(|world| row_world(row) == Some(world))
}

/// The `wN` / `world:N` term's number part, when the term is one.
fn world_term(term: &str) -> Option<&str> {
    let bytes = term.as_bytes();
    if bytes.len() > 6 && bytes[..6].eq_ignore_ascii_case(b"world:") {
        Some(&term[6..])
    } else if bytes.len() > 1 && bytes[0].eq_ignore_ascii_case(&b'w') {
        Some(&term[1..])
    } else {
        None
    }
}

/// The row's world number, when the row is projected.
fn row_world(row: Option<&FleetRow>) -> Option<u16> {
    row.and_then(|row| row.world())
}

/// The one fleet filter match: every whitespace-separated term of the
/// staged filter text must match (see `term_matches`); an empty filter
/// matches everything.
pub fn fleet_row_matches(name: &str, row: Option<&FleetRow>, filter: &str) -> bool {
    filter
        .split_whitespace()
        .all(|term| term_matches(name, row, term))
}

pub(super) fn order_indices<'a>(
    out: &mut [usize],
    order: FleetOrder,
    name_of: impl Fn(usize) -> &'a str,
    status_of: impl Fn(usize) -> &'a str,
) {
    match order {
        FleetOrder::LoadOrder => {}
        FleetOrder::Name => out.sort_by(|&a, &b| name_of(a).cmp(name_of(b))),
        FleetOrder::Status => out.sort_by(|&a, &b| status_then_name(a, b, &name_of, &status_of)),
    }
}

/// The Status order's comparison: the status label, then the name.
fn status_then_name<'a>(
    a: usize,
    b: usize,
    name_of: &impl Fn(usize) -> &'a str,
    status_of: &impl Fn(usize) -> &'a str,
) -> std::cmp::Ordering {
    status_of(a)
        .cmp(status_of(b))
        .then_with(|| name_of(a).cmp(name_of(b)))
}

/// Fill `out` with the indices of `rows` that pass `filter`, in `order`,
/// for a surface whose universe is already row-shaped. The buffer is
/// cleared and reused.
pub fn fill_visible_row_indices(
    rows: &[FleetRow],
    filter: &str,
    order: FleetOrder,
    out: &mut Vec<usize>,
) {
    out.clear();
    out.extend(rows.iter().enumerate().filter_map(|(index, row)| {
        fleet_row_matches(row.name(), Some(row), filter).then_some(index)
    }));
    order_indices(
        out,
        order,
        |index| rows[index].name(),
        |index| status_key(Some(&rows[index])),
    );
}

/// The fleet view's filter and row order, as the operator set them. The
/// filter text is a staged input: a front end's text field edits
/// [`Self::staged_mut`] and [`crate::OperatorCommand::SetFleetFilter`]
/// commits it to the filter the rows are shown with ([`Self::text`]);
/// [`crate::OperatorCommand::SetFleetSort`] sets the order. Both buffers
/// keep their capacity, so a commit per keystroke allocates nothing once
/// warm.
#[derive(Debug)]
pub struct FleetFilter {
    staged: String,
    applied: String,
    order: FleetOrder,
}

impl FleetFilter {
    /// An empty filter with `order`.
    pub fn new(order: FleetOrder) -> Self {
        Self {
            staged: String::new(),
            applied: String::new(),
            order,
        }
    }

    /// The staged filter text, for a text field to edit.
    pub fn staged_mut(&mut self) -> &mut String {
        &mut self.staged
    }

    /// The staged filter text.
    pub fn staged(&self) -> &str {
        &self.staged
    }

    /// The filter the rows are shown with.
    pub fn text(&self) -> &str {
        &self.applied
    }

    /// The row order.
    pub fn order(&self) -> FleetOrder {
        self.order
    }

    /// Commit the staged text: `false` when it was already the filter.
    pub(crate) fn commit(&mut self) -> bool {
        if self.applied == self.staged {
            return false;
        }
        self.applied.clear();
        self.applied.push_str(&self.staged);
        true
    }

    pub(crate) fn set_order(&mut self, order: FleetOrder) -> bool {
        std::mem::replace(&mut self.order, order) != order
    }
}
