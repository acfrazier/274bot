//! The slot's bank-pick state: retained pick state, admitted-job records and
//! the native pick inputs a slot hands to the queue.

use std::sync::Arc;
use std::time::Instant;

use crate::admission::Admission;
#[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
use api::identity::WorkIdentity;
use api::identity::{Cancellation, PublishSequence, Scope};
#[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
use api::named_banks::NamedBankFacts;
use api::quest_progress::EvidenceStamp;
use api::snapshot::WorldTile;
#[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
use api::work::SubmissionRefusal;
#[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
use api::work::{InputRevision, WorkCharge};
use nav_planner::world::NavWorld;
use script::combat::risk::RouteAssessment;
use script::native::snapshot_source::BankSelectionInput;
use script::native::{HostAuthority, WalkDenial};
use script::native_bank::{
    BankPickOutcome, BankPickReceipt as NativeBankPickReceipt,
    BankPickRequest as NativeBankPickRequest, SelectedBank, ServicePickOutcome, ServicePickReceipt,
    ServicePickRequest,
};
use script::work_admission::cancellation::WorkCancellation;

use super::queue::service_pick_receipt;
use super::request::BankPickRequest;
use super::result::{BankWalkGrant, PickKind, PickResult};
use super::spec::{BankPickSpec, BankPickTicketRef};
use super::worker::AdmittedBankPickJob;

pub(crate) struct NativeBankPickInput {
    pub(crate) request: NativeBankPickRequest,
    pub(crate) authority: HostAuthority,
    pub(crate) evidence: EvidenceStamp,
}

pub(crate) struct NativeServicePickInput {
    pub(crate) request: ServicePickRequest,
    pub(crate) authority: HostAuthority,
    pub(crate) evidence: EvidenceStamp,
    /// The slot's session walk permissions, admitted with the request.
    pub(crate) session_permissions: Option<script::native::WalkPermissions>,
}

#[derive(Default)]
pub(crate) enum HostPickReceipt {
    #[default]
    None,
    Bank(HostAuthority, NativeBankPickReceipt),
    Service(HostAuthority, EvidenceStamp, ServicePickOutcome),
}
/// Selection completion is independent of movement. Each slot retains only
/// its latest bounded owner demand while shared WorkAdmission is full.
#[derive(Default)]
pub(crate) struct BankPickState {
    pub(crate) generation: u64,
    pub(crate) last_id: u64,
    pub(crate) current: Option<ActivePick>,
    pub(crate) pending_cancel: Option<(WorkCancellation<BankPickSpec>, Cancellation)>,
    // Owner-result pressure retains one payload only while publication waits.
    pub(crate) pending_inline: Option<Box<PendingInlinePick>>,
    pub(crate) owner_result: Option<Arc<nav_planner::producer::OwnerResult<PickResult>>>,
    pub(crate) retired_owner: Option<Arc<nav_planner::producer::OwnerResult<PickResult>>>,
    pub(crate) posted: BankSelectionInput,
    pub(crate) pick_receipt: HostPickReceipt,
    #[cfg(test)]
    pub(crate) facts: Option<Arc<NamedBankFacts>>,
}

impl BankPickState {
    pub(crate) fn walk_grant(
        &self,
        assessment: &Arc<RouteAssessment>,
        run: api::selected::RunKey,
        nav: nav_planner::contract::NavIdentity,
        target: WorldTile,
    ) -> Option<BankWalkGrant> {
        let result = self.owner_result.as_ref()?.value();
        let grant = result.grant?;
        (grant.run == run
            && grant.nav == nav
            && result.access_tile == Some(target)
            && result
                .assessment
                .as_ref()
                .is_some_and(|saved| Arc::ptr_eq(saved, assessment)))
        .then_some(grant)
    }

    /// A `walk-nearest-bank` pick for the route of `route_generation` is
    /// still being resolved (its walk not armed yet).
    pub(crate) fn walking(&self, route_generation: u64) -> bool {
        self.current
            .as_ref()
            .is_some_and(|active| active.job.request.walk_generation == Some(route_generation))
    }

    pub(crate) fn take_service_receipt(&mut self) -> Option<(HostAuthority, ServicePickReceipt)> {
        match std::mem::replace(&mut self.pick_receipt, HostPickReceipt::None) {
            HostPickReceipt::Service(authority, evidence, outcome) => {
                let request_id = authority.request_id().get();
                authority.live().then_some((
                    authority,
                    ServicePickReceipt {
                        request_id,
                        evidence,
                        outcome,
                    },
                ))
            }
            other => {
                self.pick_receipt = other;
                None
            }
        }
    }
    pub(crate) fn take_native_receipt(&mut self) -> Option<(HostAuthority, NativeBankPickReceipt)> {
        match std::mem::replace(&mut self.pick_receipt, HostPickReceipt::None) {
            HostPickReceipt::Bank(authority, receipt) => Some((authority, receipt)),
            other => {
                self.pick_receipt = other;
                None
            }
        }
    }

    #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
    pub(crate) fn work_observation_for_test(&self) -> Option<BankPickWorkObservation> {
        let active = self.current.as_ref()?;
        if let Some(ticket) = active.ticket {
            return Some(BankPickWorkObservation::Accepted {
                identity: ticket.identity,
                revision: ticket.revision,
            });
        }
        let pending = active.pending_job.as_ref()?;
        if active.submitting || active.last_submission_refusal != Some(SubmissionRefusal::Full) {
            return None;
        }
        Some(BankPickWorkObservation::Full {
            revision: pending.inner.input.revision,
            capacity_sequence: active.capacity_sequence?,
            charge: pending.inner.input.charge,
        })
    }

    #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
    pub(crate) fn query_inputs_match_for_test(&self, other: &Self) -> bool {
        let (Some(left), Some(right)) = (&self.current, &other.current) else {
            return false;
        };
        let left = &left.job.request;
        let right = &right.job.request;
        left.lease.identity() == right.lease.identity()
            && left.facts.as_deref().map(NamedBankFacts::banks)
                == right.facts.as_deref().map(NamedBankFacts::banks)
            && left.from == right.from
            && left.opts == right.opts
            && left.state == right.state
            && left.target_count == right.target_count
            && left.walk_generation.is_some() == right.walk_generation.is_some()
            && left.native.is_some() == right.native.is_some()
            && left.native.as_ref().map(|native| native.prereq_allow)
                == right.native.as_ref().map(|native| native.prereq_allow)
            && left.allow_air_fallback() == right.allow_air_fallback()
            && left.order.len() == right.order.len()
            && left
                .order
                .iter()
                .zip(&right.order)
                .all(|(left, right)| left.index == right.index && left.access == right.access)
    }
}

#[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BankPickWorkObservation {
    Accepted {
        identity: WorkIdentity,
        revision: InputRevision,
    },
    Full {
        revision: InputRevision,
        capacity_sequence: PublishSequence,
        charge: WorkCharge,
    },
}

pub(crate) struct ActivePick {
    pub(crate) job: BankPickJob,
    pub(crate) scope: Scope,
    pub(crate) deadline: Option<Instant>,
    pub(crate) ticket: Option<BankPickTicketRef>,
    pub(crate) cancellation: Option<WorkCancellation<BankPickSpec>>,
    pub(crate) pending_job: Option<Box<AdmittedBankPickJob>>,
    pub(crate) submitting: bool,
    pub(crate) capacity_sequence: Option<PublishSequence>,
    pub(crate) owner_result_full: bool,
    #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
    pub(crate) last_submission_refusal: Option<SubmissionRefusal>,
}

#[derive(Clone)]
pub(crate) struct BankPickJob {
    pub(crate) generation: u64,
    pub(crate) request: Arc<BankPickRequest>,
    pub(crate) deadline: Option<Instant>,
}

pub(crate) struct PendingInlinePick {
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) scope: Scope,
    pub(crate) job: Option<BankPickJob>,
    pub(crate) ticket: Option<BankPickTicketRef>,
    pub(crate) result: PickResult,
    pub(crate) posted: Option<BankSelectionInput>,
    pub(crate) pick_receipt: Option<HostPickReceipt>,
}
pub(crate) struct PickCommit {
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) scope: Scope,
    pub(crate) job: Option<BankPickJob>,
    pub(crate) ticket: Option<BankPickTicketRef>,
    pub(crate) posted: Option<BankSelectionInput>,
    pub(crate) pick_receipt: Option<HostPickReceipt>,
}

impl BankPickState {
    pub(crate) fn advance_generation(&mut self) -> Option<u64> {
        self.generation = self.generation.checked_add(1)?;
        Some(self.generation)
    }

    pub(crate) fn reset(&mut self) {
        let _ = self.advance_generation();
        self.cancel_active(Cancellation::ScopeInvalidated);
        self.clear_selection();
    }

    pub(crate) fn reset_for_route_replacement(&mut self) {
        let _ = self.advance_generation();
        self.cancel_active(Cancellation::Superseded);
        if let Some((mut cancellation, _)) = self.pending_cancel.take() {
            let _ = cancellation.abandon(Cancellation::Superseded);
        }
        self.clear_selection();
    }

    pub(crate) fn clear_selection(&mut self) {
        self.pending_inline = None;
        self.last_id = 0;
        if let Some(owner) = self.owner_result.take() {
            debug_assert!(self.retired_owner.is_none());
            self.retired_owner = Some(owner);
        }
        self.posted = BankSelectionInput::default();
        self.pick_receipt = HostPickReceipt::None;
    }

    pub(crate) fn cancel_active(&mut self, reason: Cancellation) {
        if let Some(mut active) = self.current.take() {
            if let Some(cancellation) = active.cancellation.take() {
                debug_assert!(self.pending_cancel.is_none());
                self.pending_cancel = Some((cancellation, reason));
            } else {
                debug_assert!(active.ticket.is_none());
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct NativePickContext {
    pub(crate) authority: HostAuthority,
    pub(crate) evidence: EvidenceStamp,
    pub(crate) allow_air_fallback: bool,
    pub(crate) return_to: Option<WorldTile>,
    pub(crate) prereq_allow: script::native::PrereqAllow,
    pub(crate) admission: Admission,
    pub(crate) world: Arc<NavWorld>,
}

pub(crate) struct NativeServicePickContext {
    pub(crate) request: ServicePickRequest,
    pub(crate) authority: HostAuthority,
    pub(crate) evidence: EvidenceStamp,
}

impl BankPickJob {
    fn result(&self, index: Option<usize>, kind: PickKind) -> BankSelectionInput {
        BankSelectionInput {
            generation: self.generation,
            request_id: self.request.request_id,
            bank_index: index.map_or(-1, |i| i as i32),
            kind: kind as u8,
        }
    }
}

impl BankPickJob {
    pub(crate) fn pending_inline(self, scope: Scope, mut result: PickResult) -> PendingInlinePick {
        let selected = self
            .request
            .native
            .as_ref()
            .and_then(|_| self.request.selected(&result));
        if self.request.native.is_some()
            && selected.is_none()
            && result.refusal.is_none()
            && result.failure_detail.is_none()
        {
            result.failure_detail = Some(Arc::from("bank selection found no candidate"));
        }
        let posted = (self.request.walk_generation.is_none()
            && self.request.native.is_none()
            && self.request.service.is_none())
        .then(|| self.result(result.index, result.kind));
        let pick_receipt = match &self.request.native {
            Some(native) if native.authority.live() => {
                Some(native_pending_receipt(native, selected, &result))
            }
            Some(_) => None,
            None => self
                .request
                .service
                .as_ref()
                .and_then(|service| service_pick_receipt(service, &result)),
        };
        PendingInlinePick {
            generation: self.generation,
            request_id: self.request.request_id,
            scope,
            job: Some(self),
            ticket: None,
            result,
            posted,
            pick_receipt,
        }
    }
}

fn refusal_detail(result: &PickResult) -> Option<Arc<str>> {
    result
        .assessment
        .as_ref()
        .map(|assessment| Arc::clone(&assessment.reason))
        .or_else(|| result.failure_detail.clone())
}

fn native_pending_receipt(
    native: &NativePickContext,
    selected: Option<SelectedBank>,
    result: &PickResult,
) -> HostPickReceipt {
    HostPickReceipt::Bank(
        native.authority.clone(),
        NativeBankPickReceipt {
            request_id: native.authority.request_id().get(),
            evidence: native.evidence,
            outcome: if let Some(gates) = &result.prereq_gates {
                BankPickOutcome::NeedsStep {
                    gates: Arc::clone(gates),
                    allow: native.prereq_allow,
                }
            } else if let Some(selected) = selected {
                BankPickOutcome::Selected(selected)
            } else if let Some(reason) = &result.refusal {
                BankPickOutcome::Refused {
                    denial: WalkDenial {
                        reason: reason.clone(),
                        detail: refusal_detail(result),
                    },
                    assessment: result.assessment.clone(),
                }
            } else {
                BankPickOutcome::NoCandidate {
                    detail: Arc::clone(
                        result
                            .failure_detail
                            .as_ref()
                            .expect("native no-candidate outcome retains its failure detail"),
                    ),
                }
            },
        },
    )
}
