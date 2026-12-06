//! Deposit specs, next-deposit scans, and capacity-driven deposits.

use super::*;

// --- deposit identity and settlement ----------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepositKind {
    /// Deposit every candidate; an unavailable side view at its bound is an error.
    UntilEmpty,
    /// The candidates must leave the pack.
    Required,
}

/// Which pack ids a deposit moves. The caller builds the rules once at begin,
/// and the scanner borrows them without copying rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepositSpec<'a> {
    pub kind: DepositKind,
    /// Rule-based keep policy for product deposits.
    pub keep: &'a [KeepRule],
    /// Raw all-copy keep IDs for the until-empty deposit API.
    pub keep_ids: &'a [i32],
    /// When set, only these ids are candidates.
    pub only: Option<&'a [i32]>,
    /// Optional keep-rule bits skipped after a bank-full refusal.
    pub best_effort_skipped: u64,
}

impl DepositSpec<'_> {
    fn keep_count(&self, id: i32) -> Option<i32> {
        self.keep.iter().find_map(|rule| match *rule {
            KeepRule::AtLeast { id: keep_id, count }
            | KeepRule::BestEffortAtLeast { id: keep_id, count }
                if keep_id == id =>
            {
                Some(count)
            }
            _ => None,
        })
    }

    fn candidate<R: BankRow>(&self, id: i32, pack: &[R]) -> bool {
        if best_effort_keep_bit(self.keep, id)
            .is_some_and(|bit| self.best_effort_skipped & bit != 0)
        {
            return false;
        }
        let kept = match self.keep_count(id) {
            Some(count) => count_id(pack, id) <= count,
            None => {
                self.keep_ids.contains(&id)
                    || self
                        .keep
                        .iter()
                        .any(|rule| matches!(rule, KeepRule::All(keep_id) if *keep_id == id))
            }
        };
        !kept && self.only.is_none_or(|only| only.contains(&id))
    }
}

/// A one-row labelled op (`Bank.deposit(name, op)`) or the All sweep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepositRequest<'a> {
    Label(&'a str),
    Sweep,
}

/// One exact bank-side row and its 1-based op. Not a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepositClick {
    pub id: i32,
    pub slot: i32,
    pub component: i32,
    pub operation: i32,
}

pub(super) fn posted_position<R: BankRow>(row: &R) -> Option<(i32, i32)> {
    let slot = row.slot().filter(|slot| *slot >= 0)?;
    let component = row.component_id().filter(|component| *component >= 0)?;
    Some((slot, component))
}

/// The click for `row`. `None` when the row's slot or component is missing
/// or negative, or it has no such op (a missing label is not a sweep).
pub fn deposit_click<R: BankRow>(row: &R, req: DepositRequest<'_>) -> Option<DepositClick> {
    let (slot, component) = posted_position(row)?;
    let operation = match req {
        DepositRequest::Label(label) => action_op(row, label)?,
        DepositRequest::Sweep => sweep_op(row)?,
    };
    Some(DepositClick {
        id: row.id(),
        slot,
        component,
        operation,
    })
}

/// The exact posted label selected by `click`, if its row still appears in
/// `side`. The label is borrowed so callers need not copy it for diagnostics.
pub fn deposit_option<R: BankRow>(side: &[R], click: DepositClick) -> Option<&str> {
    side.iter()
        .find(|row| {
            row.id() == click.id
                && row.slot() == Some(click.slot)
                && row.component_id() == Some(click.component)
        })?
        .op_label(click.operation)
}

/// The host re-resolves this exact row under `generation`; it never re-finds
/// a row by name.
pub fn deposit_req(click: DepositClick, generation: u64) -> InteractReq {
    InteractReq::InvButton {
        id: click.id,
        slot: click.slot,
        component: click.component,
        operation: click.operation,
        bank_generation: generation,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepositScan {
    /// The current main candidates have no usable matching side row yet.
    WaitView,
    /// The until-empty view bound expired before a usable deposit view was available.
    ViewExpired,
    Click(DepositClick),
    Done,
    /// A required candidate has no safe matching bank-side deposit operation.
    MissingRequired,
    /// The bank closed or another session opened: nothing settles.
    SessionGone,
}

/// The side backpack as a deposit observation: `Some` only while the main
/// bank is open and its side root is up. An empty `rows` is then a posted
/// empty side; vector length is never readiness.
pub fn side_observation<R: BankRow>(main_open: bool, side_root: i32, rows: &[R]) -> Option<&[R]> {
    (main_open && side_root >= 0).then_some(rows)
}

/// The per-scan facts a deposit reads beyond its specification and rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepositObservation {
    /// The UntilEmpty view wait has expired.
    pub view_wait_expired: bool,
    /// The poll is still in the bank session the deposit started in.
    pub same_session: bool,
}

/// The next deposit step. `side` / `pack` `None` is not posted; `Some(&[])`
/// is posted. `view_wait_expired` expires only the UntilEmpty view wait;
/// it never turns a deposit with current candidates into success. Like
/// [`withdraw_progress`], nothing clicks or completes outside the request's
/// bank session.
pub fn deposit_next<R: BankRow>(
    spec: &DepositSpec<'_>,
    side: Option<&[R]>,
    pack: Option<&[R]>,
    observed: DepositObservation,
) -> DepositScan {
    let DepositObservation {
        view_wait_expired,
        same_session,
    } = observed;
    if !same_session {
        return DepositScan::SessionGone;
    }
    let view_expired = spec.kind == DepositKind::UntilEmpty && view_wait_expired;
    let Some(pack) = pack else {
        return if view_expired {
            DepositScan::ViewExpired
        } else {
            DepositScan::WaitView
        };
    };
    let has_candidate = pack
        .iter()
        .any(|row| row.count() > 0 && spec.candidate(row.id(), pack));
    if !has_candidate {
        return DepositScan::Done;
    }
    let Some(side) = side else {
        return if view_expired {
            DepositScan::ViewExpired
        } else {
            DepositScan::WaitView
        };
    };
    let mut count_op_missing = false;
    let click = side
        .iter()
        .filter(|row| row.count() > 0 && spec.candidate(row.id(), pack))
        .filter(|side_row| pack_has_current_row(pack, side_row.id(), side_row.slot()))
        .find_map(|row| {
            let counted_keep = spec.keep_count(row.id()).is_some();
            let request = if counted_keep {
                DepositRequest::Label("Deposit-1")
            } else {
                DepositRequest::Sweep
            };
            let click = deposit_click(row, request);
            count_op_missing |= counted_keep && click.is_none();
            click
        });
    match click {
        Some(click) => DepositScan::Click(click),
        None if count_op_missing => DepositScan::MissingRequired,
        None if view_expired => DepositScan::ViewExpired,
        None => DepositScan::WaitView,
    }
}

fn same_item_slot<R: BankRow>(main: &R, side: &R) -> bool {
    match (main.slot(), side.slot()) {
        (Some(main), Some(side)) => main == side,
        _ => true,
    }
}

/// The next safe row deposit for an exact capacity release. Stackables must
/// use Deposit-All; unstackables use Deposit-1 so one inventory row is freed.
pub fn deposit_capacity_next<R: BankRow>(
    keep: &[i32],
    extra_keep: Option<i32>,
    side: Option<&[R]>,
    pack: Option<&[R]>,
    same_session: bool,
) -> DepositScan {
    if !same_session {
        return DepositScan::SessionGone;
    }
    let Some(pack) = pack else {
        return DepositScan::WaitView;
    };
    let Some(side) = side else {
        return DepositScan::WaitView;
    };
    let mut candidate = false;
    let mut matching_side_row = false;
    for item in pack.iter().filter(|item| {
        item.count() > 0 && !keep.contains(&item.id()) && extra_keep != Some(item.id())
    }) {
        candidate = true;
        let has_side_row = side
            .iter()
            .any(|row| row.count() > 0 && row.id() == item.id() && same_item_slot(item, row));
        matching_side_row |= has_side_row;
        let operation = match item.stackable() {
            Some(true) => "Deposit-All",
            Some(false) => "Deposit-1",
            None => continue,
        };
        if let Some(click) = side
            .iter()
            .filter(|row| row.count() > 0 && row.id() == item.id() && same_item_slot(item, row))
            .find_map(|row| deposit_click(row, DepositRequest::Label(operation)))
        {
            return DepositScan::Click(click);
        }
    }
    if candidate && matching_side_row {
        DepositScan::MissingRequired
    } else if candidate {
        DepositScan::WaitView
    } else {
        DepositScan::Done
    }
}
