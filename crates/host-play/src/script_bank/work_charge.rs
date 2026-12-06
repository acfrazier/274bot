//! Bounded work admission for one bank-pick request: the search shape the
//! request preflights and the `WorkCharge` that bounds its retained bytes.

use std::sync::Arc;

use crate::admission;
use api::snapshot::WorldTile;
use api::work::{InputRevision, WorkCharge};
use nav_planner::router::{
    GateRelaxation, SearchCursor, SearchPreflight, SearchRequestShape, BANK_TARGET_BUDGET,
    FIRST_TARGET_BUDGET, NODE_BUDGET,
};
use script::combat::risk::{self, RiskHeapBounds};

use super::request::{BankCandidate, BankPickRequest};
use super::result::assess_bank_route;
use super::spec::{BankPickInput, BankPickPreflights, BankPickSearchKind, BankPickSearchPreflight};
use super::state::{ActivePick, NativePickContext};
use super::worker::AdmittedBankPickJob;

pub(super) const BANK_PICK_JOB_BYTES: usize = 192 * 1024 * 1024;
const BANK_PICK_FAILURE_BYTES: usize =
    2 * std::mem::size_of::<usize>() + "bank selection failed: BudgetExhausted".len();

struct ChargeInputs<'a> {
    base_input_bytes: usize,
    primary: &'a SearchPreflight,
    mage: Option<&'a SearchPreflight>,
    fallback: Option<&'a SearchPreflight>,
    diagnosis: Option<&'a SearchPreflight>,
    journal: Option<&'a SearchPreflight>,
    return_route: Option<&'a SearchPreflight>,
}

impl BankPickRequest {
    fn search_shape(&self, route_only: bool) -> Option<(BankPickSearchKind, SearchRequestShape)> {
        if route_only {
            return Some((BankPickSearchKind::Single, self.single_search_shape()?));
        }
        if let Some(service) = &self.service {
            let mut options = self.opts;
            options.allow_teleports = false;
            options.allow_bank_fetch = false;
            options.prefer_target_order = service.request.prefer_order;
            return Some((
                BankPickSearchKind::First,
                SearchRequestShape::First {
                    target_capacity: self.target_count,
                    fallback_capacity: 0,
                    options,
                    avoid_capacity: self.service_avoid_rects().len(),
                    max_settles: FIRST_TARGET_BUDGET,
                },
            ));
        }
        if self.native.is_some() {
            let mut options = self.opts;
            options.allow_teleports = false;
            if self.return_target().is_some() {
                options.allow_bank_fetch = false;
            }
            return Some((
                BankPickSearchKind::First,
                SearchRequestShape::First {
                    target_capacity: self.target_count,
                    fallback_capacity: 0,
                    options,
                    avoid_capacity: 0,
                    max_settles: self.target_budget(),
                },
            ));
        }
        if self.target_count == 0 {
            return if self.walk_generation.is_some() {
                Some((BankPickSearchKind::Single, self.single_search_shape()?))
            } else {
                None
            };
        }
        Some((
            BankPickSearchKind::Many,
            SearchRequestShape::Many {
                target_capacity: self.target_count,
                options: self.opts,
                avoid_capacity: 0,
                max_settles: BANK_TARGET_BUDGET,
                reconstruct_best: self.walk_generation.is_some(),
            },
        ))
    }

    pub(crate) fn work_input(
        &self,
        revision: u64,
        route_only: bool,
        name: &str,
    ) -> Option<(BankPickInput, BankPickPreflights)> {
        let (kind, shape) = self.search_shape(route_only)?;
        let primary = SearchCursor::preflight(shape, &self.lease, &self.state)?;
        let mage = match kind {
            BankPickSearchKind::First | BankPickSearchKind::Many => self.mage_preflight()?,
            _ => None,
        };
        let fallback = self.fallback_preflight();
        let return_route = self.return_preflight();
        let diagnosis = self.diagnosis_preflight();
        let journal = self.journal_preflight(route_only);
        let base_input_bytes = self.base_input_bytes(name)?;
        let (charge, assessment_scratch_bytes) = self.work_charges(ChargeInputs {
            base_input_bytes,
            primary: &primary,
            mage: mage.as_ref(),
            fallback: fallback.as_ref(),
            diagnosis: diagnosis.as_ref(),
            journal: journal.as_ref(),
            return_route: return_route.as_ref(),
        })?;
        if charge.total_bytes()? > BANK_PICK_JOB_BYTES {
            return None;
        }
        Some((
            BankPickInput {
                revision: InputRevision::new(revision),
                charge,
                base_input_bytes,
                assessment_scratch_bytes,
            },
            BankPickPreflights {
                primary: Some(BankPickSearchPreflight {
                    kind,
                    token: primary,
                }),
                mage,
                fallback,
                diagnosis,
                journal,
                return_route,
            },
        ))
    }

    fn work_charges(&self, inputs: ChargeInputs<'_>) -> Option<(WorkCharge, usize)> {
        // The preflight peak includes the co-live search, backtrace, and
        // result heap. `result_bytes` is an output bound, not another charge.
        let failure_bytes = if self.native.is_some() {
            BANK_PICK_FAILURE_BYTES
        } else {
            0
        };
        let primary_charge =
            phase_charge(inputs.base_input_bytes, failure_bytes, inputs.primary, 0)?;
        let assessment = if self.native.is_some() {
            Some(risk::assessment_heap_bounds()?)
        } else {
            None
        };
        let retained_assessment = assessment.as_ref().map_or(0, |bound| bound.retained_bytes);
        // A raw bank walk keeps the best strict route while ranking Mage.
        let mage_charge = match inputs.mage {
            Some(preflight) => {
                let retained_route = if self.walk_generation.is_some() {
                    inputs.primary.reservation().result_bytes
                } else {
                    retained_assessment
                };
                Some(phase_charge(
                    inputs.base_input_bytes,
                    failure_bytes,
                    preflight,
                    retained_route,
                )?)
            }
            None => None,
        };
        let fallback_charge =
            optional_phase_charge(inputs.base_input_bytes, failure_bytes, inputs.fallback, 0)?;
        let diagnosis_charge =
            optional_phase_charge(inputs.base_input_bytes, failure_bytes, inputs.diagnosis, 0)?;
        let return_charge = optional_phase_charge(
            inputs.base_input_bytes,
            failure_bytes,
            inputs.return_route,
            retained_assessment,
        )?;
        let journal_charge = match inputs.journal {
            Some(preflight) => Some(journal_phase_charge(
                inputs.base_input_bytes,
                failure_bytes,
                preflight,
            )?),
            None => None,
        };
        let mut charge = primary_charge;
        let mut assessment_scratch_bytes = 0;
        if let Some((assessment_charge, scratch)) = self.native_assessment_charge(
            inputs.base_input_bytes,
            inputs.primary,
            inputs.mage,
            self.native.as_ref(),
            assessment,
        )? {
            assessment_scratch_bytes = scratch;
            if assessment_charge.total_bytes()? > charge.total_bytes()? {
                charge = assessment_charge;
            }
        }
        for additional in [
            mage_charge,
            fallback_charge,
            diagnosis_charge,
            journal_charge,
            return_charge,
        ]
        .into_iter()
        .flatten()
        {
            if additional.total_bytes()? > charge.total_bytes()? {
                charge = additional;
            }
        }
        Some((charge, assessment_scratch_bytes))
    }

    fn mage_preflight(&self) -> Option<Option<SearchPreflight>> {
        let Some(shape) = self.mage_search_shape() else {
            return Some(None);
        };
        SearchCursor::preflight(shape, &self.lease, &self.state).map(Some)
    }

    fn fallback_preflight(&self) -> Option<SearchPreflight> {
        self.walk_generation?;
        let fallback_shape = self.single_search_shape()?;
        SearchCursor::preflight(fallback_shape, &self.lease, &self.state)
    }

    fn return_preflight(&self) -> Option<SearchPreflight> {
        self.return_target()?;
        SearchCursor::preflight(
            SearchRequestShape::Single {
                options: self.return_options(),
                avoid_capacity: 0,
                max_settles: NODE_BUDGET,
            },
            &self.lease,
            &self.state,
        )
    }

    fn diagnosis_preflight(&self) -> Option<SearchPreflight> {
        self.service.as_ref()?;
        let mut options = self.opts;
        options.allow_teleports = false;
        options.allow_bank_fetch = false;
        SearchCursor::preflight(
            SearchRequestShape::UnresolvedQuestGates {
                target_capacity: self.target_count,
                options,
                avoid_capacity: self.service_avoid_rects().len(),
                max_settles: NODE_BUDGET,
            },
            &self.lease,
            &self.state,
        )
    }

    fn journal_preflight(&self, route_only: bool) -> Option<SearchPreflight> {
        if !(self.native.is_some()
            && !route_only
            && self.return_target().is_none()
            && self
                .state
                .establishable
                .as_ref()
                .is_some_and(|windows| !windows.is_empty()))
        {
            return None;
        }
        let mut options = self.opts;
        options.allow_teleports = false;
        SearchCursor::preflight(
            SearchRequestShape::ActionableQuestGates {
                target_capacity: self.target_count,
                options,
                avoid_capacity: 0,
                max_settles: self.target_budget(),
                relaxation: GateRelaxation::UnknownOnly,
            },
            &self.lease,
            &self.state,
        )
    }

    fn base_input_bytes(&self, name: &str) -> Option<usize> {
        let mut base_input_bytes = self.fixed_base_bytes(name)?;
        for candidate in &self.order {
            if let Some((tiles, access)) = &candidate.access {
                base_input_bytes = base_input_bytes
                    .checked_add(
                        tiles
                            .capacity()
                            .checked_mul(std::mem::size_of::<WorldTile>())?,
                    )?
                    .checked_add(access.name.as_ref().map_or(0, |name| {
                        name.len().saturating_add(2 * std::mem::size_of::<usize>())
                    }))?
                    .checked_add(access.choose.as_ref().map_or(0, |choose| {
                        choose
                            .len()
                            .saturating_add(2 * std::mem::size_of::<usize>())
                    }))?;
            }
        }
        Some(base_input_bytes)
    }

    fn fixed_base_bytes(&self, name: &str) -> Option<usize> {
        let mut base_input_bytes = std::mem::size_of::<Self>()
            .checked_add(std::mem::size_of::<ActivePick>())?
            .checked_add(std::mem::size_of::<AdmittedBankPickJob>())?
            .checked_add("bank-pick-".len().checked_add(name.len())?)?
            .checked_add(2 * std::mem::size_of::<usize>())?
            .checked_add(
                self.order
                    .capacity()
                    .checked_mul(std::mem::size_of::<BankCandidate>())?,
            )?
            .checked_add(self.state.try_shared_retained_bytes()?)?;
        if let Some(service) = &self.service {
            base_input_bytes = base_input_bytes.checked_add(
                service
                    .request
                    .eligible
                    .len()
                    .checked_mul(std::mem::size_of::<u16>())?,
            )?;
        }
        Some(base_input_bytes)
    }

    fn native_assessment_charge(
        &self,
        base_input_bytes: usize,
        primary: &SearchPreflight,
        mage: Option<&SearchPreflight>,
        native: Option<&NativePickContext>,
        assessment: Option<RiskHeapBounds>,
    ) -> Option<Option<(WorkCharge, usize)>> {
        let Some((native, risk)) = native.zip(assessment) else {
            return Some(None);
        };
        let assessment_scratch_bytes =
            admission::risk_tables_build_peak_bytes(&native.world)?.checked_add(risk.peak_bytes)?;
        let future = assess_bank_route(
            Arc::clone(&native.world),
            self.lease.clone(),
            native.admission,
            None,
        );
        let route_bytes = primary
            .reservation()
            .result_bytes
            .max(mage.map_or(0, |preflight| preflight.reservation().result_bytes));
        let peak = route_bytes
            .checked_add(std::mem::size_of_val(&future))?
            .checked_add(assessment_scratch_bytes)?
            .checked_add(if mage.is_some() {
                risk.retained_bytes
            } else {
                0
            })?;
        Some(Some((
            WorkCharge::new(base_input_bytes, peak, 0, 0),
            assessment_scratch_bytes,
        )))
    }
}

fn phase_charge(
    base_input_bytes: usize,
    failure_bytes: usize,
    preflight: &SearchPreflight,
    retained_route: usize,
) -> Option<WorkCharge> {
    let reservation = preflight.reservation();
    let input_bytes = base_input_bytes
        .checked_add(preflight.input_bytes())?
        .checked_add(reservation.future_layout_bytes)?;
    Some(WorkCharge::new(
        input_bytes,
        reservation
            .peak_bytes
            .checked_add(failure_bytes)?
            .checked_add(retained_route)?,
        0,
        0,
    ))
}

fn optional_phase_charge(
    base_input_bytes: usize,
    failure_bytes: usize,
    preflight: Option<&SearchPreflight>,
    retained_route: usize,
) -> Option<Option<WorkCharge>> {
    let Some(preflight) = preflight else {
        return Some(None);
    };
    Some(Some(phase_charge(
        base_input_bytes,
        failure_bytes,
        preflight,
        retained_route,
    )?))
}

fn journal_phase_charge(
    base_input_bytes: usize,
    failure_bytes: usize,
    preflight: &SearchPreflight,
) -> Option<WorkCharge> {
    let reservation = preflight.reservation();
    // The strict failure stays live during diagnosis. Box-to-Arc
    // conversion also briefly retains both gate result allocations.
    let conversion_bytes = reservation
        .result_bytes
        .checked_mul(2)?
        .checked_add(2 * std::mem::size_of::<usize>())?;
    Some(WorkCharge::new(
        base_input_bytes
            .checked_add(preflight.input_bytes())?
            .checked_add(reservation.future_layout_bytes)?,
        reservation
            .peak_bytes
            .max(conversion_bytes)
            .checked_add(failure_bytes)?,
        0,
        0,
    ))
}
