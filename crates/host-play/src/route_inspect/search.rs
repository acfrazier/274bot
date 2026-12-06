//! Bank and search planning for one route inspection.

use crate::script_runtime::route_inspect::capture::{add_bytes, InspectCapture};
use crate::script_runtime::route_inspect::error::InspectJobError;
use api::snapshot::WorldTile;
use nav_planner::bank_fetch::BankFetchCursor;
use nav_planner::router::{AvoidRect, FindOptions};
use nav_planner::zones::ZoneFilterOwned;

#[derive(Clone, Copy)]
pub(super) enum InspectSearchKind {
    FinalRoute,
    Missing,
    Stand,
    PostRoute,
    Blockers,
}

#[derive(Default)]
pub(super) struct InspectSearchBounds {
    pub(in crate::script_runtime::route_inspect) phase_a_bytes: usize,
    pub(in crate::script_runtime::route_inspect) blocker_search_bytes: usize,
    pub(in crate::script_runtime::route_inspect) blocker_result_bytes: usize,
    pub(in crate::script_runtime::route_inspect) stand_search_bytes: usize,
    pub(in crate::script_runtime::route_inspect) post_search_bytes: usize,
    pub(in crate::script_runtime::route_inspect) missing_result_bytes: usize,
    pub(in crate::script_runtime::route_inspect) final_route_result_bytes: usize,
}

impl InspectSearchBounds {
    pub(in crate::script_runtime::route_inspect) fn include(
        &mut self,
        preflight: &nav_planner::router::SearchPreflight,
        kind: InspectSearchKind,
    ) -> Result<(), InspectJobError> {
        let reservation = preflight.reservation();
        // peak_bytes already includes result_bytes; do not add it again.
        let search_bytes = preflight
            .input_bytes()
            .checked_add(reservation.future_layout_bytes)
            .and_then(|bytes| bytes.checked_add(reservation.peak_bytes))
            .ok_or(InspectJobError::ChargeOverflow)?;
        let result_payload_bytes = search_result_payload_bytes(reservation.result_bytes)?;
        match kind {
            InspectSearchKind::FinalRoute => {
                self.phase_a_bytes = self.phase_a_bytes.max(search_bytes);
                self.final_route_result_bytes =
                    self.final_route_result_bytes.max(result_payload_bytes);
            }
            InspectSearchKind::Missing => {
                self.phase_a_bytes = self.phase_a_bytes.max(search_bytes);
                self.missing_result_bytes = self.missing_result_bytes.max(result_payload_bytes);
            }
            InspectSearchKind::Stand => {
                self.stand_search_bytes = self.stand_search_bytes.max(search_bytes);
            }
            InspectSearchKind::PostRoute => {
                self.post_search_bytes = self.post_search_bytes.max(search_bytes);
                self.final_route_result_bytes =
                    self.final_route_result_bytes.max(result_payload_bytes);
            }
            InspectSearchKind::Blockers => {
                self.blocker_search_bytes = self.blocker_search_bytes.max(search_bytes);
                self.blocker_result_bytes = self.blocker_result_bytes.max(result_payload_bytes);
            }
        }
        Ok(())
    }
}

// Search wrappers are inline during the cursor phase and disappear before
// publication. Their sizes stay in peak_bytes, not in later retained payloads.
pub(in crate::script_runtime::route_inspect) fn search_result_payload_bytes(
    result_bytes: usize,
) -> Result<usize, InspectJobError> {
    let inline_bytes = std::mem::size_of::<nav_planner::router::SearchOutcome>()
        .checked_add(std::mem::size_of::<nav_planner::router::SearchCompletion>())
        .ok_or(InspectJobError::ChargeOverflow)?;
    result_bytes
        .checked_sub(inline_bytes)
        .ok_or(InspectJobError::ChargeOverflow)
}

pub(super) struct InspectBankPlanning {
    pub(in crate::script_runtime::route_inspect) missing: nav_planner::router::MissingRequirements,
    pub(in crate::script_runtime::route_inspect) rows: BankRowsInput,
    pub(in crate::script_runtime::route_inspect) cursor: BankFetchCursor,
}

impl InspectBankPlanning {
    pub(in crate::script_runtime::route_inspect) fn retained_bytes(
        &self,
        missing_result_bytes: usize,
    ) -> Option<usize> {
        let mut bytes = missing_result_bytes;
        if let BankRowsInput::Overlay(rows) = &self.rows {
            add_bytes(
                &mut bytes,
                rows.capacity()
                    .checked_mul(std::mem::size_of::<(i32, i32)>())?,
            )?;
        }
        add_bytes(&mut bytes, self.cursor.retained_bytes())?;
        Some(bytes)
    }
}

pub(super) struct InspectBankAccess {
    pub(in crate::script_runtime::route_inspect) cursor: BankFetchCursor,
}

pub(super) enum InspectSearchPurpose {
    Strict,
    Missing,
    BankAccessFirst {
        planning: InspectBankAccess,
    },
    BankAccessFailure {
        planning: InspectBankAccess,
        access: WorldTile,
    },
    Post {
        bank_planned: bool,
    },
    Blockers {
        bank_planned: bool,
    },
}

pub(super) enum InspectSearchInput {
    Single,
    First(Box<[WorldTile]>),
    Missing,
    Blocking(ZoneFilterOwned),
}

pub(super) struct InspectSearchBuilder {
    pub(in crate::script_runtime::route_inspect) from: WorldTile,
    pub(in crate::script_runtime::route_inspect) to: WorldTile,
    pub(in crate::script_runtime::route_inspect) options: FindOptions,
    pub(in crate::script_runtime::route_inspect) max_settles: usize,
    pub(in crate::script_runtime::route_inspect) input: InspectSearchInput,
    pub(in crate::script_runtime::route_inspect) target: Option<WorldTile>,
    pub(in crate::script_runtime::route_inspect) targets: Vec<WorldTile>,
    pub(in crate::script_runtime::route_inspect) target_at: usize,
    pub(in crate::script_runtime::route_inspect) avoid: Vec<AvoidRect>,
    pub(in crate::script_runtime::route_inspect) avoid_at: usize,
    pub(in crate::script_runtime::route_inspect) reserved: bool,
    pub(in crate::script_runtime::route_inspect) purpose: InspectSearchPurpose,
    pub(in crate::script_runtime::route_inspect) preflight: nav_planner::router::SearchPreflight,
}

impl InspectSearchBuilder {
    /// Missing and blocker requests take `to` as their one target. Single
    /// requests use `to` directly and first-goal requests own their targets.
    pub(in crate::script_runtime::route_inspect) fn new(
        endpoints: (WorldTile, WorldTile),
        options: FindOptions,
        max_settles: usize,
        input: InspectSearchInput,
        purpose: InspectSearchPurpose,
        preflight: nav_planner::router::SearchPreflight,
    ) -> Self {
        let (from, to) = endpoints;
        let target = match input {
            InspectSearchInput::Missing | InspectSearchInput::Blocking(_) => Some(to),
            InspectSearchInput::Single | InspectSearchInput::First(_) => None,
        };
        Self {
            from,
            to,
            options,
            max_settles,
            input,
            target,
            targets: Vec::new(),
            target_at: 0,
            avoid: Vec::new(),
            avoid_at: 0,
            reserved: false,
            purpose,
            preflight,
        }
    }

    pub(in crate::script_runtime::route_inspect) fn retained_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .targets
            .capacity()
            .checked_mul(std::mem::size_of::<WorldTile>())?;
        if let InspectSearchInput::First(targets) = &self.input {
            add_bytes(
                &mut bytes,
                targets
                    .len()
                    .checked_mul(std::mem::size_of::<WorldTile>())?,
            )?;
        }
        add_bytes(
            &mut bytes,
            self.avoid
                .capacity()
                .checked_mul(std::mem::size_of::<AvoidRect>())?,
        )?;
        if let InspectSearchInput::Blocking(filter) = &self.input {
            add_bytes(&mut bytes, filter.retained_bytes()?)?;
        }
        Some(bytes)
    }

    pub(in crate::script_runtime::route_inspect) fn advance(
        &mut self,
        capture: &InspectCapture,
    ) -> Result<bool, InspectJobError> {
        if !self.reserved {
            if self.target.is_some() {
                self.targets.try_reserve_exact(1)?;
            }
            self.avoid.try_reserve_exact(capture.avoid.len())?;
            self.reserved = true;
            return Ok(false);
        }
        if let Some(target) = self.target {
            if self.target_at == 0 {
                self.targets.push(target);
                self.target_at = 1;
                return Ok(false);
            }
        }
        if let Some(rect) = capture.avoid.get(self.avoid_at).copied() {
            self.avoid.push(rect);
            self.avoid_at += 1;
            return Ok(false);
        }
        Ok(true)
    }

    pub(in crate::script_runtime::route_inspect) fn into_request(
        self,
    ) -> (
        nav_planner::router::SearchRequest,
        InspectSearchPurpose,
        nav_planner::router::SearchPreflight,
    ) {
        let Self {
            from,
            to,
            options,
            max_settles,
            input,
            targets,
            avoid,
            purpose,
            preflight,
            ..
        } = self;
        let avoid = avoid.into_boxed_slice();
        let request = match input {
            InspectSearchInput::Single => nav_planner::router::SearchRequest::Single {
                from,
                to,
                options,
                avoid,
                max_settles,
            },
            InspectSearchInput::First(targets) => nav_planner::router::SearchRequest::First {
                from,
                targets,
                fallback: Box::default(),
                options,
                avoid,
                max_settles,
            },
            InspectSearchInput::Missing => nav_planner::router::SearchRequest::MissingItemReqs {
                from,
                targets: targets.into_boxed_slice(),
                fallback: Box::new([]),
                options,
                avoid,
                max_settles,
            },
            InspectSearchInput::Blocking(zone_filter) => {
                nav_planner::router::SearchRequest::BlockingZones {
                    from,
                    targets: targets.into_boxed_slice(),
                    diagnosis: nav_planner::router::BlockerDiagnosis::SingleTarget,
                    options,
                    avoid,
                    max_settles,
                    zone_filter,
                }
            }
        };
        (request, purpose, preflight)
    }
}

pub(super) enum BankRowsInput {
    Captured,
    Overlay(Vec<(i32, i32)>),
}
