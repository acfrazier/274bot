//! The inspection job: phases, readiness and bookkeeping.

use crate::script_runtime::route_inspect::capture::{add_bytes, InspectCapture};
use crate::script_runtime::route_inspect::error::InspectJobError;
use crate::script_runtime::route_inspect::search::{
    InspectBankAccess, InspectBankPlanning, InspectSearchBuilder, InspectSearchInput,
    InspectSearchPurpose,
};
use crate::script_runtime::route_inspect::step::BlockingDetailCursor;
use crate::script_runtime::route_inspect::submission::{
    strict_bank_access_options, InspectSearchPreflights, InspectSubmission,
};
use crate::script_runtime::route_inspect::{InspectJobOutput, InspectMessage, InspectWorkFamily};
use api::snapshot::WorldTile;
use api::work::{Checkpoint, StepContext, StepOutcome};
use nav_planner::bank_fetch::{BankFetchPlan, PlanningRowsCursor};
use nav_planner::router::FindOptions;
use nav_planner::zones::ZoneFilterOwned;
use std::sync::Arc;

impl api::work::WorkFamilySpec for InspectWorkFamily {
    const FAMILY: api::work::WorkFamily = api::work::WorkFamily::Inspection;
    type Input = InspectSubmission;
    type Output = InspectJobOutput;
    type Error = InspectJobError;
    type Phase = api::work::InspectionPhase;

    fn revision(input: &Self::Input) -> api::work::InputRevision {
        input.revision
    }

    fn charge(input: &Self::Input) -> api::work::WorkCharge {
        api::work::WorkCharge::new(
            input.input_bytes,
            input.phase_peak_bytes.saturating_sub(input.result_bytes),
            input.result_bytes,
            0,
        )
    }

    fn map_cancellation(reason: api::identity::Cancellation) -> api::identity::Cancellation {
        reason
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "The admitted job charges the inline phase union and moves cursors without a per-phase allocation."
)]
pub(super) enum InspectJobPhase {
    Start,
    BuildSearch {
        builder: InspectSearchBuilder,
    },
    Search {
        cursor: nav_planner::router::SearchCursor,
        purpose: InspectSearchPurpose,
    },
    PlanningRows {
        missing: nav_planner::router::MissingRequirements,
        cursor: PlanningRowsCursor,
    },
    BankPlan(InspectBankPlanning),
    ApplyBank {
        plan: BankFetchPlan,
    },
    BuildZoneFilter {
        filter: ZoneFilterOwned,
        from: WorldTile,
        to: WorldTile,
        options: FindOptions,
        bank_planned: bool,
        preflight: nav_planner::router::SearchPreflight,
    },
    BlockerDetail {
        cursor: BlockingDetailCursor,
        bank_planned: bool,
    },
    Ready(InspectJobOutput),
}

pub(super) struct InspectJob {
    pub(in crate::script_runtime::route_inspect) thread_name: String,
    pub(in crate::script_runtime::route_inspect) capture: Option<InspectCapture>,
    pub(in crate::script_runtime::route_inspect) phase: InspectJobPhase,
    pub(in crate::script_runtime::route_inspect) preflights: InspectSearchPreflights,
}

impl InspectJob {
    pub(in crate::script_runtime::route_inspect) fn new(
        name: &str,
        capture: InspectCapture,
        preflights: InspectSearchPreflights,
    ) -> Self {
        let mut thread_name = String::with_capacity("nav-inspect-".len() + name.len());
        thread_name.push_str("nav-inspect-");
        thread_name.push_str(name);
        Self {
            thread_name,
            capture: Some(capture),
            phase: InspectJobPhase::Start,
            preflights,
        }
    }

    pub(in crate::script_runtime::route_inspect) fn retained_bytes(&self) -> Option<usize> {
        let mut bytes = std::mem::size_of::<Self>();
        add_bytes(&mut bytes, self.thread_name.capacity())?;
        if let Some(capture) = &self.capture {
            add_bytes(&mut bytes, capture.input_bytes()?)?;
        }
        self.phase_retained_bytes(&mut bytes)?;
        Some(bytes)
    }

    fn phase_retained_bytes(&self, bytes: &mut usize) -> Option<()> {
        match &self.phase {
            InspectJobPhase::Start => {}
            InspectJobPhase::BuildSearch { builder } => {
                add_bytes(bytes, builder.retained_bytes()?)?;
                Self::add_purpose_planning(bytes, &builder.purpose)?;
            }
            InspectJobPhase::Search { cursor, purpose } => {
                add_bytes(bytes, cursor.input_bytes())?;
                add_bytes(bytes, cursor.future_layout_bytes())?;
                add_bytes(bytes, cursor.retained_bytes())?;
                Self::add_purpose_planning(bytes, purpose)?;
            }
            InspectJobPhase::PlanningRows { cursor, .. } => {
                add_bytes(bytes, self.preflights.missing_result_bytes)?;
                add_bytes(bytes, cursor.retained_bytes())?;
            }
            InspectJobPhase::BankPlan(planning) => {
                add_bytes(
                    bytes,
                    planning.retained_bytes(self.preflights.missing_result_bytes)?,
                )?;
            }
            InspectJobPhase::ApplyBank { plan } => add_bytes(bytes, plan.retained_bytes())?,
            InspectJobPhase::BuildZoneFilter { filter, .. } => {
                add_bytes(bytes, filter.retained_bytes()?)?
            }
            InspectJobPhase::BlockerDetail { cursor, .. } => {
                add_bytes(bytes, cursor.retained_heap_bytes()?)?
            }
            InspectJobPhase::Ready(output) => add_bytes(bytes, output.retained_heap_bytes()?)?,
        }
        Some(())
    }

    fn add_purpose_planning(bytes: &mut usize, purpose: &InspectSearchPurpose) -> Option<()> {
        if let InspectSearchPurpose::BankAccessFirst { planning }
        | InspectSearchPurpose::BankAccessFailure { planning, .. } = purpose
        {
            add_bytes(bytes, planning.cursor.retained_bytes())?;
        }
        Some(())
    }
}
impl InspectJob {
    pub(in crate::script_runtime::route_inspect) fn capture_ref(&self) -> &InspectCapture {
        self.capture
            .as_ref()
            .expect("inspection state remains owned until the terminal")
    }

    pub(in crate::script_runtime::route_inspect) fn set_ready(
        &mut self,
        reason: InspectMessage,
        bank_planned: bool,
        route: Option<nav_planner::router::CompactRoute>,
    ) {
        let capture = self
            .capture
            .take()
            .expect("inspection result consumes its captured state once");
        let InspectCapture {
            request_id,
            generation,
            revision,
            lease,
            state,
            cache,
            obj_names,
            ..
        } = capture;
        let ticks = route.as_ref().map_or(0.0, |route| route.ticks());
        let ok = route.is_some();
        let (lease, cache, obj_names) = if route.is_some() {
            (Some(lease), cache, obj_names)
        } else {
            drop(lease);
            drop(cache);
            drop(obj_names);
            (None, None, None)
        };
        drop(state);
        self.preflights = InspectSearchPreflights::default();
        self.phase = InspectJobPhase::Ready(InspectJobOutput {
            request_id,
            generation,
            revision,
            ok,
            reason,
            bank_planned,
            ticks,
            route,
            lease,
            cache,
            obj_names,
        });
    }

    pub(in crate::script_runtime::route_inspect) fn set_failure(
        &mut self,
        reason: &'static str,
        bank_planned: bool,
    ) {
        self.set_ready(InspectMessage::Static(reason), bank_planned, None);
    }

    pub(in crate::script_runtime::route_inspect) fn set_route(
        &mut self,
        route: nav_planner::router::CompactRoute,
        bank_planned: bool,
    ) {
        self.set_ready(InspectMessage::Static(""), bank_planned, Some(route));
    }

    pub(in crate::script_runtime::route_inspect) fn cancelled_output(
        &mut self,
    ) -> InspectJobOutput {
        let metadata = self
            .capture
            .as_ref()
            .map(|capture| (capture.request_id, capture.generation, capture.revision));
        let previous = std::mem::replace(&mut self.phase, InspectJobPhase::Start);
        let output = match (metadata, previous) {
            (Some((request_id, generation, revision)), _) => {
                InspectJobOutput::cancelled(request_id, generation, revision)
            }
            (None, InspectJobPhase::Ready(output)) => {
                InspectJobOutput::cancelled(output.request_id, output.generation, output.revision)
            }
            (None, _) => unreachable!("inspection job has captured or terminal metadata"),
        };
        self.capture = None;
        self.preflights = InspectSearchPreflights::default();
        output
    }

    pub(in crate::script_runtime::route_inspect) fn start_search(
        &mut self,
        request: nav_planner::router::SearchRequest,
        purpose: InspectSearchPurpose,
        preflight: nav_planner::router::SearchPreflight,
    ) -> Result<(), InspectJobError> {
        let (lease, state) = {
            let capture = self.capture_ref();
            (capture.lease.clone(), Arc::clone(&capture.state))
        };
        let cursor =
            nav_planner::router::SearchCursor::new_preflighted(request, lease, state, preflight)
                .map_err(|_| InspectJobError::SearchCursor)?;
        self.phase = InspectJobPhase::Search { cursor, purpose };
        Ok(())
    }

    pub(in crate::script_runtime::route_inspect) fn start_single(
        &mut self,
        from: WorldTile,
        to: WorldTile,
        options: FindOptions,
        max_settles: usize,
        purpose: InspectSearchPurpose,
        preflight: nav_planner::router::SearchPreflight,
    ) {
        self.phase = InspectJobPhase::BuildSearch {
            builder: InspectSearchBuilder::new(
                (from, to),
                options,
                max_settles,
                InspectSearchInput::Single,
                purpose,
                preflight,
            ),
        };
    }

    pub(in crate::script_runtime::route_inspect) fn start_first(
        &mut self,
        from: WorldTile,
        targets: Box<[WorldTile]>,
        options: FindOptions,
        max_settles: usize,
        purpose: InspectSearchPurpose,
        preflight: nav_planner::router::SearchPreflight,
    ) -> Result<(), InspectJobError> {
        let to = targets
            .first()
            .copied()
            .ok_or(InspectJobError::SearchCursor)?;
        self.phase = InspectJobPhase::BuildSearch {
            builder: InspectSearchBuilder::new(
                (from, to),
                options,
                max_settles,
                InspectSearchInput::First(targets),
                purpose,
                preflight,
            ),
        };
        Ok(())
    }

    pub(in crate::script_runtime::route_inspect) fn start_bank_access(
        &mut self,
        mut planning: InspectBankAccess,
    ) -> Result<(), InspectJobError> {
        let (from, options, budget) = {
            let capture = self.capture_ref();
            (
                capture.from,
                strict_bank_access_options(capture.opts),
                stand_budget(capture),
            )
        };
        let preflight = self
            .preflights
            .stand
            .take()
            .ok_or(InspectJobError::SearchCursor)?;
        let targets = planning.cursor.take_access_targets();
        self.start_first(
            from,
            targets,
            options,
            budget,
            InspectSearchPurpose::BankAccessFirst { planning },
            preflight,
        )
    }

    pub(in crate::script_runtime::route_inspect) fn start_bank_access_failure(
        &mut self,
        planning: InspectBankAccess,
        access: WorldTile,
    ) -> Result<(), InspectJobError> {
        let (from, options, budget) = {
            let capture = self.capture_ref();
            (
                capture.from,
                strict_bank_access_options(capture.opts),
                stand_budget(capture),
            )
        };
        let preflight = self
            .preflights
            .stand_fallback
            .take()
            .ok_or(InspectJobError::SearchCursor)?;
        self.start_single(
            from,
            access,
            options,
            budget,
            InspectSearchPurpose::BankAccessFailure { planning, access },
            preflight,
        );
        Ok(())
    }

    pub(in crate::script_runtime::route_inspect) fn finish_bank_access(
        &mut self,
        mut planning: InspectBankAccess,
        route: nav_planner::router::CompactRoute,
    ) -> Result<(), InspectJobError> {
        if !planning.cursor.select_access(route.destination()) {
            return Err(InspectJobError::SearchCursor);
        }
        let plan = planning
            .cursor
            .take_plan()
            .ok_or(InspectJobError::SearchCursor)?;
        self.phase = InspectJobPhase::ApplyBank { plan };
        Ok(())
    }

    pub(in crate::script_runtime::route_inspect) fn start_missing(
        &mut self,
    ) -> Result<(), InspectJobError> {
        let preflight = self
            .preflights
            .missing
            .take()
            .ok_or(InspectJobError::SearchCursor)?;
        let capture = self.capture_ref();
        self.phase = InspectJobPhase::BuildSearch {
            builder: InspectSearchBuilder::new(
                (capture.from, capture.to),
                capture.opts,
                strict_budget(capture),
                InspectSearchInput::Missing,
                InspectSearchPurpose::Missing,
                preflight,
            ),
        };
        Ok(())
    }

    pub(in crate::script_runtime::route_inspect) fn start_blockers(
        &mut self,
        from: WorldTile,
        to: WorldTile,
        options: FindOptions,
        bank_planned: bool,
    ) -> Result<(), InspectJobError> {
        if options.zones.is_all() {
            self.set_failure("NoPath", bank_planned);
            return Ok(());
        }
        let zone_parameters = {
            let capture = self.capture_ref();
            capture
                .world
                .graph
                .zones
                .as_ref()
                .map(|table| (table.zones().len(), capture.state.combat_level))
        };
        let Some((zone_count, combat_level)) = zone_parameters else {
            self.set_failure("NoPath", bank_planned);
            return Ok(());
        };
        let preflight = if options.allow_bank_fetch {
            self.preflights.blockers_with_bank.take()
        } else {
            self.preflights.blockers_without_bank.take()
        }
        .ok_or(InspectJobError::SearchCursor)?;
        let endpoints = [from, to];
        let filter = ZoneFilterOwned::new(zone_count, combat_level, &endpoints, options.zones)?;
        self.phase = InspectJobPhase::BuildZoneFilter {
            filter,
            from,
            to,
            options,
            bank_planned,
            preflight,
        };
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn strict_budget(capture: &InspectCapture) -> usize {
    capture
        .search_budget_strict
        .unwrap_or(capture.max_expansions)
}

#[cfg(not(test))]
pub(super) fn strict_budget(capture: &InspectCapture) -> usize {
    capture.max_expansions
}

#[cfg(test)]
pub(super) fn stand_budget(capture: &InspectCapture) -> usize {
    capture
        .search_budget_stand
        .unwrap_or(capture.max_expansions)
}

#[cfg(not(test))]
pub(super) fn stand_budget(capture: &InspectCapture) -> usize {
    capture.max_expansions
}

#[cfg(test)]
pub(super) fn post_budget(capture: &InspectCapture) -> usize {
    capture.search_budget_post.unwrap_or(capture.max_expansions)
}

#[cfg(not(test))]
pub(super) fn post_budget(capture: &InspectCapture) -> usize {
    capture.max_expansions
}
impl InspectJob {
    pub(in crate::script_runtime::route_inspect) fn after_unit(
        &mut self,
        context: &mut StepContext<'_, api::work::InspectionPhase>,
    ) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        match context.consume_unit() {
            Checkpoint::Continue => None,
            Checkpoint::Yield => Some(StepOutcome::Yielded),
            Checkpoint::Cancel(_) => Some(StepOutcome::Completed(self.cancelled_output())),
        }
    }
}
