use super::*;
use api::work::InputRevision;
use nav_planner::bank_fetch::BankFetchCursor;
use nav_planner::bank_fetch::BankFetchPlan;
use nav_planner::bank_fetch::FetchableEdgeCursor;
use nav_planner::bank_fetch::FetchableStateCursor;
use nav_planner::bank_fetch::PlanningRowsCursor;
use nav_planner::contract::NavLease;
use nav_planner::router::AvoidRect;
use nav_planner::router::BlockerDiagnosis;
use nav_planner::router::SearchCursor;
use nav_planner::router::SearchRequestShape;
use nav_planner::router::NODE_BUDGET;
use nav_planner::zones::ZoneFilterOwned;

/// The request-derived sizes a route search is budgeted against.
struct RouteBudget {
    candidate_capacity: usize,
    avoid_capacity: usize,
    stand_rows: usize,
    maximum_goals: usize,
    bank_access_target_capacity: usize,
    zone_filter_bytes: usize,
    route_bytes: usize,
    edge_capacity: usize,
    options: FindOptions,
    post_bank_options: FindOptions,
    bank_access_options: FindOptions,
    diagnosis: BlockerDiagnosis,
}

impl RouteBudget {
    fn measure(request: &ScriptRouteRequest, lease: &NavLease) -> Result<Self, RouteJobError> {
        let candidate_capacity = RouteTargetCursor::capacity(request)?;
        let avoid_capacity = request
            .exclusions
            .as_ref()
            .map_or(0, |exclusions| exclusions.avoid.len());
        let options = route_search_options(request);
        let stand_rows = request.world.banks().len();
        let bank_access_target_capacity = stand_rows.checked_mul(4).ok_or(RouteJobError::Budget)?;
        let bank_access_options = strict_bank_access_options(options);
        let diagnosis = route_blocker_diagnosis(request);
        let mut post_bank_options = options;
        post_bank_options.allow_bank_fetch = false;
        let maximum_goals = candidate_capacity.max(4);
        let zone_count = request
            .world
            .graph
            .zones
            .as_ref()
            .map_or(0, |zones| zones.zones().len());
        let zone_filter_bytes =
            ZoneFilterOwned::worst_case_bytes(zone_count).ok_or(RouteJobError::Budget)?;
        let route_bytes = nav_planner::producer::compact_route_upper_bound(lease, NODE_BUDGET)
            .ok_or(RouteJobError::Budget)?;
        let edge_capacity = request
            .world
            .graph
            .edge_count()
            .checked_add(request.world.graph.teleport_count())
            .ok_or(RouteJobError::Budget)?;
        Ok(Self {
            candidate_capacity,
            avoid_capacity,
            stand_rows,
            maximum_goals,
            bank_access_target_capacity,
            zone_filter_bytes,
            route_bytes,
            edge_capacity,
            options,
            post_bank_options,
            bank_access_options,
            diagnosis,
        })
    }

    fn search_preflights(
        &self,
        state: &Arc<WorldState>,
        lease: &NavLease,
    ) -> Result<RoutePreflights, RouteJobError> {
        let max_settles = NODE_BUDGET;
        let options = self.options;
        let avoid_capacity = self.avoid_capacity;
        let candidate_capacity = self.candidate_capacity;
        let maximum_goals = self.maximum_goals;
        let preflight =
            |sizes| SearchCursor::preflight(sizes, lease, state).ok_or(RouteJobError::Budget);
        Ok(RoutePreflights {
            single: preflight(SearchRequestShape::Single {
                options,
                avoid_capacity,
                max_settles,
            })?,
            post_bank_single: preflight(SearchRequestShape::Single {
                options: self.post_bank_options,
                avoid_capacity,
                max_settles,
            })?,
            bank_access_first: preflight(SearchRequestShape::First {
                target_capacity: self.bank_access_target_capacity,
                fallback_capacity: 0,
                options: self.bank_access_options,
                avoid_capacity,
                max_settles,
            })?,
            first: preflight(SearchRequestShape::First {
                target_capacity: maximum_goals,
                fallback_capacity: candidate_capacity,
                options,
                avoid_capacity,
                max_settles,
            })?,
            missing: preflight(SearchRequestShape::MissingItemReqs {
                target_capacity: maximum_goals,
                fallback_capacity: candidate_capacity,
                options,
                avoid_capacity,
                max_settles,
            })?,
            missing_route: preflight(SearchRequestShape::MissingItemReqsForRoute {
                route_bytes: self.route_bytes,
                edge_capacity: self.edge_capacity,
                route_pack: lease.identity().pack(),
            })?,
            blocking: preflight(SearchRequestShape::BlockingZones {
                target_capacity: candidate_capacity,
                diagnosis: self.diagnosis,
                options,
                avoid_capacity,
                zone_filter_bytes: self.zone_filter_bytes,
                max_settles,
            })?,
            unresolved: preflight(SearchRequestShape::UnresolvedQuestGates {
                target_capacity: candidate_capacity,
                options,
                avoid_capacity,
                max_settles,
            })?,
            actionable: state
                .establishable
                .as_ref()
                .is_some_and(|windows| !windows.is_empty())
                .then(|| {
                    preflight(SearchRequestShape::ActionableQuestGates {
                        target_capacity: candidate_capacity,
                        options,
                        avoid_capacity,
                        max_settles,
                        relaxation: nav_planner::router::GateRelaxation::EstablishableFalse,
                    })
                })
                .transpose()?,
            entrance: preflight(SearchRequestShape::EntranceRequirements {
                target_capacity: candidate_capacity,
                options,
                avoid_capacity,
                max_settles,
            })?,
        })
    }
}

/// The plan-row, carry and result terms the two missing-item searches reserve.
fn missing_search_terms(
    preflights: &RoutePreflights,
    required_plan_rows: usize,
) -> (usize, usize, usize) {
    let missing = preflights.missing.reservation();
    let missing_route = preflights.missing_route.reservation();
    // New diagnoses end the current search job before either row cursor can
    // advance; retain the largest admitted one, since Hint overlay rows can
    // survive a later, smaller diagnosis.
    let plan_item_rows = required_plan_rows.min(
        missing
            .max_plan_item_rows
            .max(missing_route.max_plan_item_rows),
    );
    let carry_capacity = missing
        .max_missing_carry_ids
        .max(missing_route.max_missing_carry_ids);
    let missing_result_bytes = missing.result_bytes.max(missing_route.result_bytes);
    (plan_item_rows, carry_capacity, missing_result_bytes)
}

/// The bank-fetch planning owners' heap bounds. They exist only after the
/// bank-fetch transitions in `handle_search` or `begin_fetchable_first`; the
/// diagnostic searches stay reachable with bank fetch disabled and are charged
/// separately, so every term is zero without bank fetch.
#[derive(Default)]
struct BankPhase {
    bank_plan_bytes: usize,
    planner_bytes: usize,
    planned_rows_bytes: usize,
    bank_direct_bytes: usize,
    bank_planned_bytes: usize,
    fetchable_state_bytes: usize,
    fetchable_edge_bytes: usize,
    post_bank_state_bytes: usize,
    bank_undo_bytes: usize,
}

impl BankPhase {
    fn measure(
        request: &ScriptRouteRequest,
        state: &Arc<WorldState>,
        options: FindOptions,
        plan_item_rows: usize,
        bank_rows: usize,
        stand_rows: usize,
    ) -> Result<Self, RouteJobError> {
        if !options.allow_bank_fetch {
            return Ok(Self::default());
        }
        let bank_plan_bytes =
            BankFetchPlan::heap_bound(plan_item_rows).ok_or(RouteJobError::Budget)?;
        let planner_bytes = PlanningRowsCursor::heap_bound(bank_rows, plan_item_rows)
            .ok_or(RouteJobError::Budget)?;
        let planned_rows_bytes = PlanningRowsCursor::rows_heap_bound(bank_rows, plan_item_rows)
            .ok_or(RouteJobError::Budget)?;
        let planned_rows = bank_rows
            .checked_add(plan_item_rows)
            .ok_or(RouteJobError::Budget)?;
        let bank_direct_bytes = BankFetchCursor::heap_bound(bank_rows, plan_item_rows, stand_rows)
            .ok_or(RouteJobError::Budget)?;
        let bank_planned_bytes =
            BankFetchCursor::heap_bound(planned_rows, plan_item_rows, stand_rows)
                .ok_or(RouteJobError::Budget)?;
        let fetchable_state_bytes = FetchableStateCursor::heap_bound(
            state,
            planned_rows,
            !request.world.banks().is_empty(),
        )
        .ok_or(RouteJobError::Budget)?;
        let fetchable_edge_bytes =
            FetchableEdgeCursor::heap_bound(&request.world.graph, options.allow_teleports)
                .ok_or(RouteJobError::Budget)?;
        let state_growth = state
            .growth_bound(plan_item_rows, plan_item_rows)
            .ok_or(RouteJobError::Budget)?;
        let post_bank_state_bytes = state_growth
            .inventory_new_bytes
            .checked_add(state_growth.worn_new_bytes)
            .ok_or(RouteJobError::Budget)?;
        let bank_undo_bytes = plan_item_rows
            .checked_mul(2)
            .and_then(|rows| rows.checked_mul(std::mem::size_of::<RouteBankUndo>()))
            .ok_or(RouteJobError::Budget)?;
        Ok(Self {
            bank_plan_bytes,
            planner_bytes,
            planned_rows_bytes,
            bank_direct_bytes,
            bank_planned_bytes,
            fetchable_state_bytes,
            fetchable_edge_bytes,
            post_bank_state_bytes,
            bank_undo_bytes,
        })
    }
}

/// The combat-risk and arrival heap terms a route budget includes.
struct RiskBytes {
    retained_bytes: usize,
    peak_bytes: usize,
    admission_bytes: usize,
    assessment_future_bytes: usize,
    tables_bytes: usize,
    arrival_heap_bytes: usize,
    arrival_future_bytes: usize,
}

impl RiskBytes {
    fn measure(
        request: &ScriptRouteRequest,
        lease: &NavLease,
        candidate_capacity: usize,
    ) -> Result<Self, RouteJobError> {
        let risk = script::combat::risk::assessment_heap_bounds().ok_or(RouteJobError::Budget)?;
        let admission_bytes =
            script::combat::risk::admission_peak_heap_bytes().ok_or(RouteJobError::Budget)?;
        let assessment_future_bytes =
            route_assessment_future_layout_bytes(&request.world, lease, request.admission)
                .ok_or(RouteJobError::Budget)?;
        let tables_bytes = crate::admission::risk_tables_build_peak_bytes(&request.world)
            .ok_or(RouteJobError::Budget)?;
        let (arrival_heap_bytes, arrival_future_bytes) =
            arrival_filter_charge(request, candidate_capacity)?;
        Ok(Self {
            retained_bytes: risk.retained_bytes,
            peak_bytes: risk.peak_bytes,
            admission_bytes,
            assessment_future_bytes,
            tables_bytes,
            arrival_heap_bytes,
            arrival_future_bytes,
        })
    }
}

/// Every term a route's budget sums: the searches, banks, risk and result.
struct PrepareBudget<'a> {
    request: &'a ScriptRouteRequest,
    state: &'a Arc<WorldState>,
    budget: RouteBudget,
    preflights: RoutePreflights,
    bank: BankPhase,
    risk: RiskBytes,
    carry_capacity: usize,
    missing_result_bytes: usize,
    basis_avoid_bytes: usize,
    input_bytes: usize,
}

impl PrepareBudget<'_> {
    /// The retained result terms, at least each settled search's result bytes.
    fn result_bytes(&self) -> Result<usize, RouteJobError> {
        let mut result_bytes = checked_total([
            Some(std::mem::size_of::<RouteJobOutput>()),
            self.budget.route_bytes.checked_mul(2),
            Some(self.bank.bank_plan_bytes),
            Some(self.risk.retained_bytes),
            self.carry_capacity
                .checked_mul(std::mem::size_of::<MissingCarry>()),
            Some(self.preflights.blocking.reservation().result_bytes),
            route_output_detail_bound(self.request, self.carry_capacity),
            self.basis_avoid_bytes.checked_mul(2),
        ])
        .ok_or(RouteJobError::Budget)?;
        result_bytes = result_bytes.max(self.preflights.unresolved.reservation().result_bytes);
        if let Some(actionable) = &self.preflights.actionable {
            result_bytes = result_bytes.max(actionable.reservation().result_bytes);
        }
        result_bytes = result_bytes.max(self.preflights.entrance.reservation().result_bytes);
        result_bytes
            .checked_add(self.state.quest_evidence.as_ref().map_or(
                0,
                nav_planner::quest_gates::QuestEvidence::owned_provider_bytes,
            ))
            .ok_or(RouteJobError::Budget)
    }

    /// The bank-owned working bytes every search shares.
    fn search_working_bytes(&self) -> Result<usize, RouteJobError> {
        checked_total([
            Some(self.bank.bank_plan_bytes),
            Some(self.bank.planned_rows_bytes),
            Some(self.bank.fetchable_state_bytes),
            Some(self.bank.fetchable_edge_bytes),
            Some(self.bank.post_bank_state_bytes),
            Some(self.bank.bank_undo_bytes),
        ])
        .ok_or(RouteJobError::Budget)
    }

    /// The largest live total over every phase, starting from input plus result.
    fn peak_bytes(&self, result_bytes: usize) -> Result<usize, RouteJobError> {
        let mut peak = checked_total([Some(self.input_bytes), Some(result_bytes)])
            .ok_or(RouteJobError::Budget)?;
        let working = self.search_working_bytes()?;
        include_peak_terms(
            &mut peak,
            self.input_bytes,
            [
                Some(self.risk.arrival_heap_bytes),
                Some(self.risk.arrival_future_bytes),
            ],
        )?;
        self.include_search_peaks(&mut peak, working)?;
        if self.budget.options.allow_bank_fetch {
            self.include_bank_access_peaks(&mut peak, working)?;
            self.include_bank_flow_peaks(&mut peak)?;
        }
        self.include_risk_peaks(&mut peak)?;
        Ok(peak)
    }

    fn include_search_peaks(&self, peak: &mut usize, working: usize) -> Result<(), RouteJobError> {
        let preflights = &self.preflights;
        let post_bank = self
            .budget
            .options
            .allow_bank_fetch
            .then_some(&preflights.post_bank_single);
        for search in [
            Some(&preflights.single),
            post_bank,
            Some(&preflights.first),
            Some(&preflights.missing),
            Some(&preflights.missing_route),
            Some(&preflights.blocking),
            Some(&preflights.unresolved),
            Some(&preflights.entrance),
        ]
        .into_iter()
        .flatten()
        .chain(preflights.actionable.as_ref())
        {
            include_peak_terms(
                peak,
                self.input_bytes,
                [
                    Some(search.input_bytes()),
                    Some(search.reservation().peak_bytes),
                    Some(search.reservation().future_layout_bytes),
                    Some(working),
                ],
            )?;
        }
        Ok(())
    }

    fn include_bank_access_peaks(
        &self,
        peak: &mut usize,
        working: usize,
    ) -> Result<(), RouteJobError> {
        let access = &self.preflights.bank_access_first;
        include_peak_terms(
            peak,
            self.input_bytes,
            [
                Some(access.input_bytes()),
                Some(access.reservation().peak_bytes),
                Some(access.reservation().future_layout_bytes),
                Some(working),
                Some(
                    self.bank
                        .bank_direct_bytes
                        .max(self.bank.bank_planned_bytes),
                ),
            ],
        )?;
        include_peak_terms(
            peak,
            self.input_bytes,
            [
                Some(self.missing_result_bytes),
                Some(self.bank.planner_bytes),
            ],
        )?;
        include_peak_terms(
            peak,
            self.input_bytes,
            [
                Some(self.missing_result_bytes),
                Some(self.bank.planned_rows_bytes),
                Some(self.bank.bank_planned_bytes),
            ],
        )?;
        include_peak_terms(
            peak,
            self.input_bytes,
            [
                Some(self.missing_result_bytes),
                Some(self.bank.bank_direct_bytes),
            ],
        )
    }

    fn include_bank_flow_peaks(&self, peak: &mut usize) -> Result<(), RouteJobError> {
        let first = &self.preflights.first;
        let post_bank = &self.preflights.post_bank_single;
        include_peak_terms(
            peak,
            self.input_bytes,
            [
                Some(self.bank.planned_rows_bytes),
                Some(self.bank.fetchable_state_bytes),
                Some(self.bank.fetchable_edge_bytes),
            ],
        )?;
        include_peak_terms(
            peak,
            self.input_bytes,
            [
                Some(self.bank.planned_rows_bytes),
                Some(self.bank.fetchable_state_bytes),
                Some(first.input_bytes()),
                Some(first.reservation().peak_bytes),
                Some(first.reservation().future_layout_bytes),
            ],
        )?;
        include_peak_terms(
            peak,
            self.input_bytes,
            [
                Some(self.bank.bank_plan_bytes),
                Some(self.bank.post_bank_state_bytes),
                Some(self.bank.bank_undo_bytes),
                Some(post_bank.input_bytes()),
                Some(post_bank.reservation().peak_bytes),
                Some(post_bank.reservation().future_layout_bytes),
            ],
        )
    }

    fn include_risk_peaks(&self, peak: &mut usize) -> Result<(), RouteJobError> {
        let route_and_banks = [
            Some(self.budget.route_bytes),
            Some(self.bank.bank_plan_bytes),
        ];
        include_peak_terms(
            peak,
            self.input_bytes,
            [
                route_and_banks[0],
                route_and_banks[1],
                Some(self.risk.tables_bytes),
                Some(self.risk.peak_bytes),
                Some(self.risk.assessment_future_bytes),
            ],
        )?;
        include_peak_terms(
            peak,
            self.input_bytes,
            [
                route_and_banks[0],
                route_and_banks[1],
                Some(self.risk.tables_bytes),
                Some(self.risk.admission_bytes),
                Some(self.risk.assessment_future_bytes),
            ],
        )
    }
}

/// The sum of every term, or `None` when a term is missing or the sum overflows.
fn checked_total<const N: usize>(terms: [Option<usize>; N]) -> Option<usize> {
    terms
        .into_iter()
        .try_fold(0usize, |total, term| total.checked_add(term?))
}

/// Raise `peak` to `input_bytes` plus the checked sum of `terms`.
fn include_peak_terms<const N: usize>(
    peak: &mut usize,
    input_bytes: usize,
    terms: [Option<usize>; N],
) -> Result<(), RouteJobError> {
    let extra = checked_total(terms).ok_or(RouteJobError::Budget)?;
    let total = input_bytes
        .checked_add(extra)
        .ok_or(RouteJobError::Budget)?;
    *peak = (*peak).max(total);
    Ok(())
}

impl RouteSubmission {
    pub(in crate::script_runtime::script_nav) fn prepare(
        request: &ScriptRouteRequest,
        state: &Arc<WorldState>,
        lease: &NavLease,
        bank_rows: usize,
        required_plan_rows: usize,
        thread_name_bytes: usize,
    ) -> Result<(Self, RoutePreflights), RouteJobError> {
        let budget = RouteBudget::measure(request, lease)?;
        let preflights = budget.search_preflights(state, lease)?;
        let (plan_item_rows, carry_capacity, missing_result_bytes) =
            missing_search_terms(&preflights, required_plan_rows);
        let bank = BankPhase::measure(
            request,
            state,
            budget.options,
            plan_item_rows,
            bank_rows,
            budget.stand_rows,
        )?;
        let risk = RiskBytes::measure(request, lease, budget.candidate_capacity)?;
        let basis_avoid_bytes = arc_slice_heap_bytes::<AvoidRect>(budget.avoid_capacity)
            .ok_or(RouteJobError::Budget)?;
        // Candidate storage is retained across stages. Reserve it once as
        // input rather than again beside each search's scratch.
        let candidate_bytes = budget
            .candidate_capacity
            .checked_mul(std::mem::size_of::<WorldTile>());
        let input_bytes = checked_total([
            route_capture_bytes(request, state, thread_name_bytes),
            candidate_bytes,
        ])
        .ok_or(RouteJobError::Budget)?;
        let ctx = PrepareBudget {
            request,
            state,
            budget,
            preflights,
            bank,
            risk,
            carry_capacity,
            missing_result_bytes,
            basis_avoid_bytes,
            input_bytes,
        };
        let result_bytes = ctx.result_bytes()?;
        let peak = ctx.peak_bytes(result_bytes)?;
        let available = peak.checked_sub(input_bytes).ok_or(RouteJobError::Budget)?;
        if peak > ROUTE_WORK_LIMIT_BYTES || result_bytes > available {
            return Err(RouteJobError::Budget);
        }
        let scratch_bytes = peak
            .checked_sub(input_bytes)
            .and_then(|bytes| bytes.checked_sub(result_bytes))
            .ok_or(RouteJobError::Budget)?;
        let assessment_future_bytes = ctx.risk.assessment_future_bytes;
        Ok((
            Self {
                revision: InputRevision::FIRST,
                input_bytes,
                scratch_bytes,
                result_bytes,
                assessment_future_bytes,
                plan_item_rows,
            },
            ctx.preflights,
        ))
    }
}

/// An upper bound on the diagnostic detail a failed route can publish.
fn route_output_detail_bound(
    request: &ScriptRouteRequest,
    missing_capacity: usize,
) -> Option<usize> {
    let context_bytes = native_walk_context_bytes(request)?;
    let blocked_with_context = blocked_zones_bytes(request)?
        .checked_add(2)?
        .checked_add(context_bytes)?;
    let supply_bytes = supply_rows_bytes(request, missing_capacity)?;
    let diagnostic_limit = diagnostic_cutoff_bytes()?;
    let detail_len = blocked_with_context
        .checked_add(2)?
        .checked_add(diagnostic_limit)?
        .checked_add(if supply_bytes == 0 {
            0
        } else {
            supply_bytes.checked_add(2)?
        })?;
    let search_result_bytes = "search_result="
        .len()
        .checked_add("BudgetExhausted nodes_settled=".len())?
        .checked_add(usize::MAX.ilog10() as usize + 1)?
        .checked_add(" (incomplete search)".len())?;
    let detail_len = detail_len
        .max("candidate_goal_tier=preferred".len())
        .checked_add(search_result_bytes.checked_add(2)?)?;
    detail_len.checked_add(arc_slice_heap_bytes::<u8>(detail_len)?)
}

/// The bytes of the native walk's failure context, which leads the detail.
fn native_walk_context_bytes(request: &ScriptRouteRequest) -> Option<usize> {
    use std::fmt::Write as _;

    let mut context = TextByteCounter(0);
    write!(
        &mut context,
        "native walk route failed: {:?} arrival from ({}, {}, {}) to ({}, {}, {}) within radius {}",
        request.arrival,
        request.from.x,
        request.from.z,
        request.from.level,
        request.to.x,
        request.to.z,
        request.to.level,
        request.radius
    )
    .ok()?;
    Some(context.0)
}

/// The bytes of the blocked-zones detail, or the legacy text without zones.
fn blocked_zones_bytes(request: &ScriptRouteRequest) -> Option<usize> {
    let hint_extra = ZONE_HINT_PREFIX
        .len()
        .saturating_sub(BLOCKED_ZONES_PREFIX.len());
    if let Some(table) = request.world.graph.zones.as_ref() {
        table
            .blocking_detail_bytes_bound()
            .checked_add(hint_extra)?
            .checked_add(SCRIPT_DANGER_HINT.len())?
            .checked_add(2)
    } else {
        Some(crate::walk_map::LEGACY_ZONES_DETAIL.len())
    }
}

/// The bytes of the supply rows for `missing_capacity` missing items.
fn supply_rows_bytes(request: &ScriptRouteRequest, missing_capacity: usize) -> Option<usize> {
    let item_name_bytes = request
        .world
        .transport_item_name_bytes_bound()
        .max("item #".len() + 11);
    let supply_row_bytes = 58usize.checked_add(item_name_bytes)?;
    missing_capacity
        .checked_mul(supply_row_bytes)?
        .checked_add(missing_capacity.saturating_sub(1).checked_mul(2)?)
}

/// The longest diagnostic cutoff text, checked with no checks and with all.
fn diagnostic_cutoff_bytes() -> Option<usize> {
    let mut diagnostic_limit = TextByteCounter(0);
    write_diagnostic_cutoff_detail(
        &mut diagnostic_limit,
        usize::MAX,
        DiagnosisChecks::default(),
    )
    .ok()?;
    let mut all_checked = TextByteCounter(0);
    write_diagnostic_cutoff_detail(&mut all_checked, usize::MAX, DiagnosisChecks(u8::MAX)).ok()?;
    Some(diagnostic_limit.0.max(all_checked.0))
}
