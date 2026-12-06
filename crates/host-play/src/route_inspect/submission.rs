//! Submission admission for one route inspection: capture, charges and preflights.

use crate::script_runtime::route_inspect::capture::{add_bytes, InspectCapture};
use crate::script_runtime::route_inspect::error::InspectJobError;
use crate::script_runtime::route_inspect::job::{
    post_budget, stand_budget, strict_budget, InspectJob, InspectJobPhase,
};
use crate::script_runtime::route_inspect::search::{InspectSearchBounds, InspectSearchKind};
use crate::script_runtime::route_inspect::{InspectWorkFamily, MAX_INSPECT_CHARGE};
use nav_planner::bank_fetch::{
    verifies_by_trip, BankFetchCursor, BankFetchPlan, PlanningRowsCursor,
};
use nav_planner::router::FindOptions;
use nav_planner::zones::{ZoneExempt, ZoneFilterOwned};

#[derive(Clone, Copy)]
pub(super) struct InspectSubmission {
    pub(in crate::script_runtime::route_inspect) revision: api::work::InputRevision,
    pub(in crate::script_runtime::route_inspect) input_bytes: usize,
    pub(in crate::script_runtime::route_inspect) phase_peak_bytes: usize,
    pub(in crate::script_runtime::route_inspect) result_bytes: usize,
}

#[derive(Default)]
pub(super) struct InspectSearchPreflights {
    pub(in crate::script_runtime::route_inspect) strict:
        Option<nav_planner::router::SearchPreflight>,
    pub(in crate::script_runtime::route_inspect) missing:
        Option<nav_planner::router::SearchPreflight>,
    pub(in crate::script_runtime::route_inspect) stand:
        Option<nav_planner::router::SearchPreflight>,
    pub(in crate::script_runtime::route_inspect) stand_fallback:
        Option<nav_planner::router::SearchPreflight>,
    pub(in crate::script_runtime::route_inspect) post: Option<nav_planner::router::SearchPreflight>,
    pub(in crate::script_runtime::route_inspect) blockers_with_bank:
        Option<nav_planner::router::SearchPreflight>,
    pub(in crate::script_runtime::route_inspect) blockers_without_bank:
        Option<nav_planner::router::SearchPreflight>,
    pub(in crate::script_runtime::route_inspect) max_plan_item_rows: usize,
    pub(in crate::script_runtime::route_inspect) missing_result_bytes: usize,
}

pub(super) fn strict_bank_access_options(options: FindOptions) -> FindOptions {
    FindOptions {
        allow_bank_fetch: false,
        prefer_target_order: true,
        ..options
    }
}

impl InspectSubmission {
    pub(in crate::script_runtime::route_inspect) fn for_capture(
        name: &str,
        capture: &InspectCapture,
    ) -> Result<(Self, InspectSearchPreflights), InspectJobError> {
        let (bounds, mut preflights) = Self::search_preflights(capture)?;
        preflights.missing_result_bytes = bounds.missing_result_bytes;
        let missing_reservation = preflights
            .missing
            .as_ref()
            .map(|preflight| preflight.reservation());
        let max_worn =
            missing_reservation.map_or(0, |reservation| reservation.max_missing_worn_ids);
        let plan_item_rows =
            missing_reservation.map_or(0, |reservation| reservation.max_plan_item_rows);
        preflights.max_plan_item_rows = plan_item_rows;
        let input_bytes = Self::input_charge(capture, name)?;
        let (phase_peak_bytes, final_output_payload_bytes) =
            Self::phase_peak(capture, &bounds, plan_item_rows, max_worn)?;
        // Static failure text is inline in the settlement; only owned detail
        // strings and compact routes contribute retained payload bytes.
        // R is the final retained payload plus the settlement header. The
        // compact route and any owned detail string move into terminal storage.
        let result_bytes = std::mem::size_of::<api::work::JobSettlement<InspectWorkFamily>>()
            .checked_add(final_output_payload_bytes)
            .ok_or(InspectJobError::ChargeOverflow)?;
        // With P as the largest simultaneous phase and R as the final result,
        // scratch=P-R (saturating) makes input+scratch+result=input+max(P,R).
        let total_bytes = input_bytes
            .checked_add(phase_peak_bytes.max(result_bytes))
            .ok_or(InspectJobError::ChargeOverflow)?;
        if total_bytes > MAX_INSPECT_CHARGE {
            return Err(InspectJobError::ChargeLimit);
        }
        Ok((
            Self {
                revision: capture.revision,
                input_bytes,
                phase_peak_bytes,
                result_bytes,
            },
            preflights,
        ))
    }

    /// Runs every search preflight in the order the charge accounting depends on.
    fn search_preflights(
        capture: &InspectCapture,
    ) -> Result<(InspectSearchBounds, InspectSearchPreflights), InspectJobError> {
        let avoid_capacity = capture.avoid.len();
        let mut bounds = InspectSearchBounds::default();
        let mut preflights = InspectSearchPreflights::default();
        let strict = preflight_inspection_search(
            capture,
            nav_planner::router::SearchRequestShape::Single {
                options: capture.opts,
                avoid_capacity,
                max_settles: strict_budget(capture),
            },
        )?;
        bounds.include(&strict, InspectSearchKind::FinalRoute)?;
        preflights.strict = Some(strict);
        if capture.opts.allow_bank_fetch {
            Self::bank_access_preflights(capture, avoid_capacity, &mut bounds, &mut preflights)?;
        }
        Self::blocker_preflights(capture, avoid_capacity, &mut bounds, &mut preflights)?;
        Ok((bounds, preflights))
    }

    fn bank_access_preflights(
        capture: &InspectCapture,
        avoid_capacity: usize,
        bounds: &mut InspectSearchBounds,
        preflights: &mut InspectSearchPreflights,
    ) -> Result<(), InspectJobError> {
        let stand_rows = capture.world.banks().len();
        let missing = preflight_inspection_search(
            capture,
            nav_planner::router::SearchRequestShape::MissingItemReqs {
                target_capacity: 1,
                fallback_capacity: 0,
                options: capture.opts,
                avoid_capacity,
                max_settles: strict_budget(capture),
            },
        )?;
        bounds.include(&missing, InspectSearchKind::Missing)?;
        preflights.missing = Some(missing);

        let options = strict_bank_access_options(capture.opts);
        let stand_target_capacity = stand_rows
            .checked_mul(4)
            .ok_or(InspectJobError::ChargeOverflow)?;
        // Search every access tile in air-distance order. A single query
        // below preserves the first candidate's failure for diagnosis.
        let stand = preflight_inspection_search(
            capture,
            nav_planner::router::SearchRequestShape::First {
                target_capacity: stand_target_capacity,
                fallback_capacity: 0,
                options,
                avoid_capacity,
                max_settles: stand_budget(capture),
            },
        )?;
        bounds.include(&stand, InspectSearchKind::Stand)?;
        preflights.stand = Some(stand);

        let stand_fallback = preflight_inspection_search(
            capture,
            nav_planner::router::SearchRequestShape::Single {
                options,
                avoid_capacity,
                max_settles: stand_budget(capture),
            },
        )?;
        bounds.include(&stand_fallback, InspectSearchKind::Stand)?;
        preflights.stand_fallback = Some(stand_fallback);
        let post = preflight_inspection_search(
            capture,
            nav_planner::router::SearchRequestShape::Single {
                options: FindOptions {
                    allow_bank_fetch: false,
                    ..capture.opts
                },
                avoid_capacity,
                max_settles: post_budget(capture),
            },
        )?;
        bounds.include(&post, InspectSearchKind::PostRoute)?;
        preflights.post = Some(post);
        Ok(())
    }

    fn blocker_preflights(
        capture: &InspectCapture,
        avoid_capacity: usize,
        bounds: &mut InspectSearchBounds,
        preflights: &mut InspectSearchPreflights,
    ) -> Result<(), InspectJobError> {
        if capture.opts.zones.is_all() {
            return Ok(());
        }
        let Some(table) = capture.world.graph.zones.as_ref() else {
            return Ok(());
        };
        let zone_filter_bytes = zone_filter_input_bytes(table.zones().len(), capture.opts.zones)?;
        let blocker_options = if capture.opts.allow_bank_fetch {
            capture.opts
        } else {
            FindOptions {
                allow_bank_fetch: false,
                ..capture.opts
            }
        };
        let blockers_with_bank = preflight_inspection_search(
            capture,
            nav_planner::router::SearchRequestShape::BlockingZones {
                target_capacity: 1,
                diagnosis: nav_planner::router::BlockerDiagnosis::SingleTarget,
                options: blocker_options,
                avoid_capacity,
                zone_filter_bytes,
                max_settles: strict_budget(capture),
            },
        )?;
        bounds.include(&blockers_with_bank, InspectSearchKind::Blockers)?;
        if capture.opts.allow_bank_fetch {
            preflights.blockers_with_bank = Some(blockers_with_bank);
            let blockers_without_bank = preflight_inspection_search(
                capture,
                nav_planner::router::SearchRequestShape::BlockingZones {
                    target_capacity: 1,
                    diagnosis: nav_planner::router::BlockerDiagnosis::SingleTarget,
                    options: FindOptions {
                        allow_bank_fetch: false,
                        ..capture.opts
                    },
                    avoid_capacity,
                    zone_filter_bytes,
                    max_settles: strict_budget(capture),
                },
            )?;
            bounds.include(&blockers_without_bank, InspectSearchKind::Blockers)?;
            preflights.blockers_without_bank = Some(blockers_without_bank);
        } else {
            preflights.blockers_without_bank = Some(blockers_with_bank);
        }
        Ok(())
    }

    /// Input charge: the captured state plus the job, name and phase union.
    fn input_charge(capture: &InspectCapture, name: &str) -> Result<usize, InspectJobError> {
        let mut input_bytes = capture
            .input_bytes()
            .ok_or(InspectJobError::ChargeOverflow)?;
        add_bytes(&mut input_bytes, std::mem::size_of::<InspectJob>())
            .ok_or(InspectJobError::ChargeOverflow)?;
        add_bytes(&mut input_bytes, "nav-inspect-".len())
            .and_then(|()| add_bytes(&mut input_bytes, name.len()))
            .ok_or(InspectJobError::ChargeOverflow)?;
        // InspectJob already charges its phase union. mem::replace also holds
        // the moved phase locally beside the replacement Start variant.
        add_bytes(&mut input_bytes, std::mem::size_of::<InspectJobPhase>())
            .ok_or(InspectJobError::ChargeOverflow)?;
        Ok(input_bytes)
    }

    /// Largest simultaneous phase charge, and the final result's payload bytes.
    fn phase_peak(
        capture: &InspectCapture,
        bounds: &InspectSearchBounds,
        plan_item_rows: usize,
        max_worn: usize,
    ) -> Result<(usize, usize), InspectJobError> {
        let bank = Self::bank_charges(capture, bounds, plan_item_rows, max_worn)?;
        let (phase_a_bytes, detail_bytes) =
            Self::zone_charges(capture, bounds, bank.state_growth_bytes)?;
        let post_phase_bytes = bounds
            .post_search_bytes
            .checked_add(bank.state_growth_bytes)
            .ok_or(InspectJobError::ChargeOverflow)?;
        let phase_c_bytes = bounds
            .stand_search_bytes
            .checked_add(bank.cursor_bytes)
            .ok_or(InspectJobError::ChargeOverflow)?
            .max(post_phase_bytes);
        let phase_peak_bytes = phase_a_bytes.max(bank.phase_b_bytes).max(phase_c_bytes);
        // Production route searches allow 4,000,000 settled transitions.
        // CompactRoute's reservation covers every selected edge ID,
        // checkpoint and walk tile, so this also bounds transport hops.
        // Published hop views borrow that route; the job makes no per-hop
        // strings or copied hop records.
        let final_output_payload_bytes = bounds.final_route_result_bytes.max(detail_bytes);
        Ok((phase_peak_bytes, final_output_payload_bytes))
    }

    /// Charges for the planning and bank-plan phases, and the bank cursor.
    fn bank_charges(
        capture: &InspectCapture,
        bounds: &InspectSearchBounds,
        plan_item_rows: usize,
        max_worn: usize,
    ) -> Result<BankCharges, InspectJobError> {
        let stand_rows = capture.world.banks().len();
        // A `Hint` or `Unknown` bank plans over the verifying overlay.
        let verifying = verifies_by_trip(capture.bank_origin);
        let planning_peak_bytes = if capture.opts.allow_bank_fetch && verifying {
            PlanningRowsCursor::heap_bound(capture.bank.len(), plan_item_rows)
                .ok_or(InspectJobError::ChargeOverflow)?
        } else {
            0
        };
        let planning_rows_bytes = if capture.opts.allow_bank_fetch && verifying {
            PlanningRowsCursor::rows_heap_bound(capture.bank.len(), plan_item_rows)
                .ok_or(InspectJobError::ChargeOverflow)?
        } else {
            0
        };
        let bank_rows = if verifying {
            capture
                .bank
                .len()
                .checked_add(plan_item_rows)
                .ok_or(InspectJobError::ChargeOverflow)?
        } else {
            capture.bank.len()
        };
        let bank_cursor_bytes = if capture.opts.allow_bank_fetch {
            BankFetchCursor::heap_bound(bank_rows, plan_item_rows, stand_rows)
                .ok_or(InspectJobError::ChargeOverflow)?
        } else {
            0
        };
        let bank_plan_bytes = if capture.opts.allow_bank_fetch {
            BankFetchPlan::heap_bound(plan_item_rows).ok_or(InspectJobError::ChargeOverflow)?
        } else {
            0
        };
        // Search peaks include their own terminal payloads. The missing
        // diagnosis is the only search result retained by later planning phases.
        let planning_phase_bytes = planning_peak_bytes
            .checked_add(bounds.missing_result_bytes)
            .ok_or(InspectJobError::ChargeOverflow)?;
        let bank_plan_phase_bytes = planning_rows_bytes
            .checked_add(bank_cursor_bytes)
            .and_then(|bytes| bytes.checked_add(bounds.missing_result_bytes))
            .ok_or(InspectJobError::ChargeOverflow)?;
        let state_growth_bytes = Self::state_growth_charge(capture, plan_item_rows, max_worn)?;
        let mut apply_phase_bytes = bank_plan_bytes;
        if capture.opts.allow_bank_fetch && plan_item_rows != 0 {
            add_bytes(&mut apply_phase_bytes, state_growth_bytes)
                .ok_or(InspectJobError::ChargeOverflow)?;
        }
        let phase_b_bytes = planning_phase_bytes
            .max(bank_plan_phase_bytes)
            .max(apply_phase_bytes);
        Ok(BankCharges {
            cursor_bytes: bank_cursor_bytes,
            state_growth_bytes,
            phase_b_bytes,
        })
    }

    /// Growth of the captured state when a bank plan's deltas are applied.
    fn state_growth_charge(
        capture: &InspectCapture,
        plan_item_rows: usize,
        max_worn: usize,
    ) -> Result<usize, InspectJobError> {
        let mut state_growth_bytes = 0usize;
        if capture.opts.allow_bank_fetch && plan_item_rows != 0 {
            let wear_choices = plan_item_rows.min(max_worn);
            let growth = capture
                .state
                .growth_bound(plan_item_rows, wear_choices)
                .ok_or(InspectJobError::ChargeOverflow)?;
            add_bytes(&mut state_growth_bytes, growth.inventory_new_bytes)
                .ok_or(InspectJobError::ChargeOverflow)?;
            add_bytes(&mut state_growth_bytes, growth.worn_new_bytes)
                .ok_or(InspectJobError::ChargeOverflow)?;
        }
        Ok(state_growth_bytes)
    }

    /// Charges for the blocker phases. Returns the phase A peak and the blocking
    /// detail bytes, which also bound the final result payload.
    fn zone_charges(
        capture: &InspectCapture,
        bounds: &InspectSearchBounds,
        state_growth_bytes: usize,
    ) -> Result<(usize, usize), InspectJobError> {
        let detail_bytes = if bounds.blocker_search_bytes == 0 {
            0
        } else {
            capture
                .world
                .graph
                .zones
                .as_ref()
                .map_or(0, |table| table.blocking_detail_bytes_bound())
        };
        let blocker_search_phase_bytes = if bounds.blocker_search_bytes == 0 {
            0
        } else if capture.opts.allow_bank_fetch {
            bounds
                .blocker_search_bytes
                .checked_add(state_growth_bytes)
                .ok_or(InspectJobError::ChargeOverflow)?
        } else {
            bounds.blocker_search_bytes
        };
        let blocker_detail_phase_bytes = if bounds.blocker_result_bytes == 0 {
            0
        } else {
            let mut bytes = bounds
                .blocker_result_bytes
                .checked_add(detail_bytes)
                .ok_or(InspectJobError::ChargeOverflow)?;
            if capture.opts.allow_bank_fetch {
                add_bytes(&mut bytes, state_growth_bytes).ok_or(InspectJobError::ChargeOverflow)?;
            }
            bytes
        };
        let phase_a_bytes = bounds
            .phase_a_bytes
            .max(blocker_search_phase_bytes)
            .max(blocker_detail_phase_bytes);
        Ok((phase_a_bytes, detail_bytes))
    }
}

/// Bank-phase charges consumed by the phase-peak accounting.
struct BankCharges {
    cursor_bytes: usize,
    state_growth_bytes: usize,
    phase_b_bytes: usize,
}

pub(in crate::script_runtime::route_inspect) fn preflight_inspection_search(
    capture: &InspectCapture,
    shape: nav_planner::router::SearchRequestShape,
) -> Result<nav_planner::router::SearchPreflight, InspectJobError> {
    nav_planner::router::SearchCursor::preflight(shape, &capture.lease, &capture.state)
        .ok_or(InspectJobError::ChargeOverflow)
}

pub(in crate::script_runtime::route_inspect) fn zone_filter_input_bytes(
    zone_count: usize,
    zones: ZoneExempt,
) -> Result<usize, InspectJobError> {
    if zones.is_all() || zones == ZoneExempt::NONE {
        Ok(std::mem::size_of::<ZoneFilterOwned>())
    } else {
        ZoneFilterOwned::worst_case_bytes(zone_count).ok_or(InspectJobError::ChargeOverflow)
    }
}
