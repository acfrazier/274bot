//! The cached projections owned by the session: [`Views`], the borrowed
//! [`Inputs`] a refresh reads, and the row derivation state.

use std::collections::HashMap;
use std::sync::{Arc, TryLockError};
use std::time::Instant;

use host_play::{Play, SlotStatus, WalkArm};

use crate::login_notice::LoginNotice;
use crate::operations::{OpChange, OperationReport, Outcome};

use super::derive::update_row;
use super::detail::update_detail;
use super::fleet_row::FleetRow;
use super::fleet_row_status::{FleetCounts, FleetView};
use super::ops::{tracked, OpBrief};
use super::phases::{Phase, QueuePlace};
use super::slot_detail::SlotDetail;
use super::text::{capped, set_shared_text};

/// Per-row derivation state that is not part of the projection.
#[derive(Debug, Default)]
pub(crate) struct RowState {
    /// Index of the row's status in the last poll (checked first).
    pub(crate) hint: usize,
    /// [`host_play::SlotArm::lifetime_id`] of the worker the row last saw (0: none).
    pub(crate) lifetime: u64,
    /// The clock of the row's login notice ([`FleetRow::login_notice`]).
    /// Boxed and created by the bot's first failed login: a bot that never
    /// failed one pays one pointer.
    pub(crate) notice: Option<Box<LoginNotice>>,
}

/// The front end's walk arms (routes its WalkTo armed), keyed by slot.
pub(crate) type WalkRoutes = HashMap<String, Arc<host_play::SharedMutex<WalkArm>>>;

/// What a refresh reads, borrowed from the session.
pub(crate) struct Inputs<'a> {
    pub members: &'a [String],
    pub selected: Option<&'a str>,
    pub statuses: &'a [SlotStatus],
    pub play: Option<&'a Play>,
    /// The front end's walk arms, locked for this refresh.
    pub walks: Option<&'a WalkRoutes>,
    /// The selected profile's assignment display name.
    pub card: Option<&'a str>,
    /// Start-all / marked-Start places. Login-queue phases ignore this.
    pub start_places: &'a HashMap<String, QueuePlace>,
    /// The session's poll time: the login notices' clock.
    pub now: Instant,
}

/// The cached projections owned by the session.
#[derive(Debug, Default)]
pub(crate) struct Views {
    pub(crate) generation: u64,
    pub(crate) rows_generation: u64,
    pub(crate) rows: Vec<FleetRow>,
    states: Vec<RowState>,
    pub(crate) counts: FleetCounts,
    pub(crate) detail: Option<SlotDetail>,
    detail_state: RowState,
    /// Reused buffer for detail text built before comparing.
    scratch: String,
}

impl Views {
    pub(crate) fn view<'a>(&'a self, last: Option<&'a OperationReport>) -> FleetView<'a> {
        FleetView { views: self, last }
    }

    /// Bring every projection up to date. `changes` are the operation
    /// outcomes recorded since the last refresh, in order.
    pub(crate) fn refresh(&mut self, input: &Inputs<'_>, changes: &[OpChange]) {
        let mut rows_changed = self.sync_members(input.members);
        for change in changes.iter().filter(|c| tracked(c)) {
            if let Some(row) = self.rows.iter_mut().find(|row| row.name == change.slot) {
                rows_changed |= set_last_op(row, change);
            }
        }
        for (row, state) in self.rows.iter_mut().zip(self.states.iter_mut()) {
            if update_row(row, state, input) {
                row.write_brief();
                rows_changed = true;
            }
        }
        let counts = count(&self.rows);
        if counts != self.counts {
            self.counts = counts;
            rows_changed = true;
        }
        let detail_changed = self.refresh_detail(input, changes);
        if rows_changed {
            self.rows_generation += 1;
        }
        if rows_changed || detail_changed {
            self.generation += 1;
        }
    }

    /// Make the rows exactly the members, in order, keeping each surviving
    /// member's row and derivation state. Returns whether anything moved.
    fn sync_members(&mut self, members: &[String]) -> bool {
        if self.rows.len() == members.len()
            && self.rows.iter().zip(members).all(|(row, m)| row.name == *m)
        {
            return false;
        }
        let mut old_rows = std::mem::take(&mut self.rows);
        let mut old_states = std::mem::take(&mut self.states);
        for member in members {
            match old_rows.iter().position(|row| row.name == *member) {
                Some(i) => {
                    self.rows.push(old_rows.swap_remove(i));
                    self.states.push(old_states.swap_remove(i));
                }
                None => {
                    self.rows.push(FleetRow::named(member));
                    self.states.push(RowState::default());
                }
            }
        }
        true
    }

    fn refresh_detail(&mut self, input: &Inputs<'_>, changes: &[OpChange]) -> bool {
        let Some(selected) = input.selected else {
            return self.detail.take().is_some();
        };
        let mut changed = self.ensure_detail(selected);
        changed |= self.derive_detail_row(selected, input, changes);
        changed |= self.refresh_detail_facts(selected, input);
        changed
    }

    /// Reset the detail to a fresh row when the selection moved to another
    /// slot (or none was materialized).
    fn ensure_detail(&mut self, selected: &str) -> bool {
        let reselected = self
            .detail
            .as_ref()
            .is_none_or(|detail| detail.row.name != selected);
        if !reselected {
            return false;
        }
        self.detail = Some(SlotDetail {
            row: FleetRow::named(selected),
            ..SlotDetail::default()
        });
        self.detail_state = RowState::default();
        true
    }

    /// Share a fleet member's already-derived row, or derive the selected
    /// slot's own row from the host facts.
    fn derive_detail_row(
        &mut self,
        selected: &str,
        input: &Inputs<'_>,
        changes: &[OpChange],
    ) -> bool {
        let Views {
            rows,
            detail,
            detail_state,
            ..
        } = self;
        let detail = detail.as_mut().expect("detail set above");
        let mut changed = false;
        match rows.iter().find(|row| row.name == selected) {
            Some(member) => {
                if detail.row != *member {
                    detail.row.copy_from(member);
                    changed = true;
                }
            }
            None => {
                for change in changes.iter().filter(|c| tracked(c) && c.slot == selected) {
                    changed |= set_last_op(&mut detail.row, change);
                }
                if update_row(&mut detail.row, detail_state, input) {
                    detail.row.write_brief();
                    changed = true;
                }
            }
        }
        changed
    }

    /// The detail's status line, world facts, native status, walk risks and
    /// survival report for the selected slot.
    fn refresh_detail_facts(&mut self, selected: &str, input: &Inputs<'_>) -> bool {
        let Views {
            detail,
            detail_state,
            scratch,
            ..
        } = self;
        let detail = detail.as_mut().expect("detail set above");
        let status = find_status(input.statuses, selected, &mut detail_state.hint);
        let manual_walk_cancelled = input
            .play
            .is_some_and(|play| play.script_walk_cancelled_by_user(selected));
        let mut changed = update_detail(detail, status, manual_walk_cancelled, input.card, scratch);
        let native = input
            .play
            .and_then(|play| play.script_native_status(selected));
        if detail.native_status != native {
            detail.native_status = native;
            changed = true;
        }
        let risk = input.play.and_then(|play| play.script_walk_risk(selected));
        changed |= set_shared_text(&mut detail.walk_risk, risk);
        match input.walks.and_then(|walks| walks.get(selected)) {
            Some(arm) => match arm.try_lock() {
                Ok(arm) => {
                    changed |=
                        set_shared_text(&mut detail.manual_walk_risk, arm.risk_reason().cloned());
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Poisoned(_)) => {
                    changed |= set_shared_text(&mut detail.manual_walk_risk, None);
                }
            },
            None => changed |= set_shared_text(&mut detail.manual_walk_risk, None),
        }
        changed
    }
}

fn set_last_op(row: &mut FleetRow, change: &OpChange) -> bool {
    let outcome = if change.outcome.is_failed() {
        Outcome::failed(capped(change.outcome.reason().unwrap_or("")))
    } else if change.outcome.is_skipped() {
        Outcome::skipped(capped(change.outcome.reason().unwrap_or("")))
    } else {
        change.outcome.duplicate()
    };
    let brief = OpBrief::new(change.id, change.action, outcome);
    if row.last_op.as_ref().is_some_and(|op| op.id() > brief.id()) {
        return false;
    }
    if row.last_op.as_ref() == Some(&brief) {
        return false;
    }
    row.last_op = Some(brief);
    true
}

pub(crate) fn find_status<'a>(
    statuses: &'a [SlotStatus],
    name: &str,
    hint: &mut usize,
) -> Option<&'a SlotStatus> {
    if let Some(status) = statuses.get(*hint).filter(|s| s.username == name) {
        return Some(status);
    }
    let index = statuses.iter().position(|s| s.username == name)?;
    *hint = index;
    Some(&statuses[index])
}

fn count(rows: &[FleetRow]) -> FleetCounts {
    let mut counts = FleetCounts {
        loaded: rows.len(),
        ..FleetCounts::default()
    };
    for row in rows {
        match row.phase {
            Phase::Ready => counts.ready += 1,
            Phase::Queued | Phase::Waiting => counts.queued += 1,
            Phase::LoginError if row.retrying => counts.queued += 1,
            _ => {}
        }
        if row.has_failure() {
            counts.failed += 1;
        }
    }
    counts
}
