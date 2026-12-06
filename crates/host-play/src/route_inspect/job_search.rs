//! Search-phase step of the inspection job.

use crate::script_runtime::route_inspect::error::InspectJobError;
use crate::script_runtime::route_inspect::job::{InspectJob, InspectJobPhase};
use crate::script_runtime::route_inspect::search::{
    BankRowsInput, InspectBankAccess, InspectBankPlanning, InspectSearchPurpose,
};
use crate::script_runtime::route_inspect::step::BlockingDetailCursor;
use api::snapshot::WorldTile;
use nav_planner::bank_fetch::{verifies_by_trip, BankFetchCursor, PlanningRowsCursor};
use nav_planner::router::FindOptions;
use nav_planner::router::{RouteError, SearchOutcome};

impl InspectJob {
    pub(in crate::script_runtime::route_inspect) fn handle_search(
        &mut self,
        purpose: InspectSearchPurpose,
        outcome: SearchOutcome,
    ) -> Result<(), InspectJobError> {
        match purpose {
            InspectSearchPurpose::Strict => self.handle_strict_outcome(outcome),
            InspectSearchPurpose::Missing => self.handle_missing_outcome(outcome),
            InspectSearchPurpose::BankAccessFirst { planning } => {
                self.handle_bank_access_first_outcome(planning, outcome)
            }
            InspectSearchPurpose::BankAccessFailure { planning, access } => {
                self.handle_bank_access_failure_outcome(planning, access, outcome)
            }
            InspectSearchPurpose::Post { bank_planned } => {
                self.handle_post_outcome(bank_planned, outcome)
            }
            InspectSearchPurpose::Blockers { bank_planned } => {
                self.handle_blockers_outcome(bank_planned, outcome)
            }
        }
    }

    fn handle_strict_outcome(&mut self, outcome: SearchOutcome) -> Result<(), InspectJobError> {
        match outcome {
            SearchOutcome::Single { route: Ok(route) } => {
                self.set_route(route, false);
                Ok(())
            }
            SearchOutcome::Single {
                route: Err(RouteError::BudgetExhausted),
            } => {
                self.set_failure("BudgetExhausted", false);
                Ok(())
            }
            SearchOutcome::Single {
                route: Err(RouteError::NoPath),
            } => {
                let capture = self.capture_ref();
                if capture.opts.allow_bank_fetch {
                    self.start_missing()
                } else {
                    self.start_blockers(capture.from, capture.to, capture.opts, false)
                }
            }
            _ => Err(InspectJobError::WrongOutcome),
        }
    }

    fn handle_missing_outcome(&mut self, outcome: SearchOutcome) -> Result<(), InspectJobError> {
        match outcome {
            SearchOutcome::MissingItemReqs(Some(missing)) => {
                let (verifying, bank_rows, stand_rows) = {
                    let capture = self.capture_ref();
                    (
                        verifies_by_trip(capture.bank_origin),
                        capture.bank.len(),
                        capture.world.banks().len(),
                    )
                };
                let plan_item_rows = self.preflights.max_plan_item_rows;
                if verifying {
                    let cursor = PlanningRowsCursor::with_limits(bank_rows, plan_item_rows)
                        .ok_or(InspectJobError::ChargeOverflow)?;
                    self.phase = InspectJobPhase::PlanningRows { missing, cursor };
                } else {
                    let cursor =
                        BankFetchCursor::with_limits(bank_rows, plan_item_rows, stand_rows)
                            .ok_or(InspectJobError::ChargeOverflow)?;
                    self.phase = InspectJobPhase::BankPlan(InspectBankPlanning {
                        missing,
                        rows: BankRowsInput::Captured,
                        cursor,
                    });
                }
                Ok(())
            }
            SearchOutcome::MissingItemReqs(None) => {
                let capture = self.capture_ref();
                self.start_blockers(capture.from, capture.to, capture.opts, false)
            }
            _ => Err(InspectJobError::WrongOutcome),
        }
    }

    fn handle_bank_access_first_outcome(
        &mut self,
        planning: InspectBankAccess,
        outcome: SearchOutcome,
    ) -> Result<(), InspectJobError> {
        match outcome {
            SearchOutcome::First { search } => {
                let (route, _) = search.into_routes();
                match route {
                    Ok(route) => self.finish_bank_access(planning, route),
                    Err(_) => {
                        let access = planning
                            .cursor
                            .planned_access()
                            .ok_or(InspectJobError::SearchCursor)?;
                        self.start_bank_access_failure(planning, access)
                    }
                }
            }
            _ => Err(InspectJobError::WrongOutcome),
        }
    }

    fn handle_bank_access_failure_outcome(
        &mut self,
        planning: InspectBankAccess,
        access: WorldTile,
        outcome: SearchOutcome,
    ) -> Result<(), InspectJobError> {
        match outcome {
            SearchOutcome::Single { route: Ok(route) } => self.finish_bank_access(planning, route),
            SearchOutcome::Single {
                route: Err(RouteError::NoPath),
            } => {
                let capture = self.capture_ref();
                self.start_blockers(
                    capture.from,
                    access,
                    FindOptions {
                        allow_bank_fetch: false,
                        ..capture.opts
                    },
                    false,
                )
            }
            SearchOutcome::Single {
                route: Err(RouteError::BudgetExhausted),
            } => {
                self.set_failure("BudgetExhausted", false);
                Ok(())
            }
            _ => Err(InspectJobError::WrongOutcome),
        }
    }

    fn handle_post_outcome(
        &mut self,
        bank_planned: bool,
        outcome: SearchOutcome,
    ) -> Result<(), InspectJobError> {
        match outcome {
            SearchOutcome::Single { route: Ok(route) } => {
                self.set_route(route, bank_planned);
                Ok(())
            }
            SearchOutcome::Single {
                route: Err(RouteError::BudgetExhausted),
            } => {
                self.set_failure("BudgetExhausted", bank_planned);
                Ok(())
            }
            SearchOutcome::Single {
                route: Err(RouteError::NoPath),
            } => {
                let capture = self.capture_ref();
                let options = FindOptions {
                    allow_bank_fetch: false,
                    ..capture.opts
                };
                self.start_blockers(capture.from, capture.to, options, bank_planned)
            }
            _ => Err(InspectJobError::WrongOutcome),
        }
    }

    fn handle_blockers_outcome(
        &mut self,
        bank_planned: bool,
        outcome: SearchOutcome,
    ) -> Result<(), InspectJobError> {
        match outcome {
            SearchOutcome::BlockingZones(cause) => {
                // The single-target diagnosis only returns a proven cause.
                match cause {
                    Some(nav_planner::router::ZoneCause::Proven(keys)) if !keys.is_empty() => {
                        self.phase = InspectJobPhase::BlockerDetail {
                            cursor: BlockingDetailCursor::new(keys),
                            bank_planned,
                        };
                    }
                    _ => self.set_failure("NoPath", bank_planned),
                }
                Ok(())
            }
            _ => Err(InspectJobError::WrongOutcome),
        }
    }
}
