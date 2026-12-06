//! Bank-pick request construction: builds the bounded `BankPickRequest` for one
//! frame's bank pick from the resolved frame, the admitted candidate order and
//! the native/service origin pieces, and derives the named-bank facts and the
//! per-pick request bookkeeping. Split from `queue_admission.rs` (which keeps
//! the admission pipeline) so request building stays reviewable.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use api::identity::Scope;
use api::named_banks::NamedBankFacts;
use api::snapshot::WorldTile;
use nav_planner::contract::NavLease;
use nav_planner::router::FindOptions;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use script::combat::risk::UnknownWhy;
use script::native::snapshot_source::BankSelectionInput;
use script::native::{WalkDenial, WalkRefusal};
use script::native_bank::{
    BankPickOutcome, BankPickReceipt as NativeBankPickReceipt, ServiceFacts, ServicePickOutcome,
};

use super::queue::service_pick_receipt;
use super::request::{
    BankCandidate, BankCandidates, BankPickOrigin, BankPickRequest, PickFrame, ServicePickParts,
    ServiceRows,
};
use super::result::{PickKind, PickResult};
use super::state::{
    BankPickState, HostPickReceipt, NativeBankPickInput, NativePickContext,
    NativeServicePickContext, NativeServicePickInput, PendingInlinePick,
};
use api::identity::Cancellation;

pub(crate) fn service_pick_context(input: NativeServicePickInput) -> NativeServicePickContext {
    NativeServicePickContext {
        request: input.request,
        authority: input.authority,
        evidence: input.evidence,
    }
}

pub(crate) fn pending_service_pick(
    generation: u64,
    request_id: u64,
    scope: Scope,
    service: NativeServicePickContext,
    outcome: ServicePickOutcome,
) -> PendingInlinePick {
    let result = PickResult::service(outcome);
    let pick_receipt = service_pick_receipt(&service, &result);
    PendingInlinePick {
        generation,
        request_id,
        scope,
        job: None,
        ticket: None,
        result,
        posted: None,
        pick_receipt,
    }
}

fn mage_order_for_request(
    allow_mage_wilderness: bool,
    opts: &FindOptions,
    native: &Option<NativePickContext>,
    order: &[BankCandidate],
    facts: &Arc<NamedBankFacts>,
) -> Option<usize> {
    if !(allow_mage_wilderness && !opts.allow_wilderness) {
        return None;
    }
    if !native
        .as_ref()
        .is_none_or(|native| native.return_to.is_none())
    {
        return None;
    }
    order
        .iter()
        .position(|candidate| candidate_uses_mage_bank(facts, candidate))
}

fn candidate_uses_mage_bank(facts: &NamedBankFacts, candidate: &BankCandidate) -> bool {
    facts.banks()[candidate.index]
        .definition
        .is_some_and(|definition| definition.setting == Some("useMageBank"))
}

pub(crate) fn make_bank_pick_request(
    request_id: u64,
    lease: NavLease,
    facts: Arc<NamedBankFacts>,
    frame: PickFrame,
    candidates: BankCandidates,
    origin: BankPickOrigin,
) -> Arc<BankPickRequest> {
    let PickFrame { from, opts, state } = frame;
    let BankCandidates {
        order,
        target_count,
    } = candidates;
    let BankPickOrigin {
        walk_generation,
        native,
        allow_mage_wilderness,
    } = origin;
    let mage_order = mage_order_for_request(allow_mage_wilderness, &opts, &native, &order, &facts);
    Arc::new(BankPickRequest {
        request_id,
        lease,
        facts: Some(facts),
        from,
        opts,
        state,
        timeout_fallback: AtomicBool::new(false),
        order,
        target_count,
        mage_order,
        walk_generation,
        native,
        service: None,
        exclusions: None,
        service_rows: ServiceRows::default(),
    })
}

fn make_service_pick_request(
    request_id: u64,
    lease: NavLease,
    facts: Option<Arc<NamedBankFacts>>,
    frame: PickFrame,
    candidates: BankCandidates,
    parts: ServicePickParts,
) -> Arc<BankPickRequest> {
    let PickFrame { from, opts, state } = frame;
    let BankCandidates {
        order,
        target_count,
    } = candidates;
    let ServicePickParts {
        service_rows,
        service,
        exclusions,
    } = parts;
    Arc::new(BankPickRequest {
        request_id,
        lease,
        facts,
        from,
        opts,
        state,
        timeout_fallback: AtomicBool::new(false),
        order,
        target_count,
        mage_order: None,
        walk_generation: None,
        native: None,
        service: Some(service),
        exclusions,
        service_rows,
    })
}

pub(crate) fn begin_pick_request(
    pick: &mut BankPickState,
    request_id: u64,
    walking: bool,
    native: &Option<NativeBankPickInput>,
) {
    pick.cancel_active(Cancellation::Superseded);
    pick.pending_inline = None;
    if let Some(owner) = pick.owner_result.take() {
        debug_assert!(pick.retired_owner.is_none());
        pick.retired_owner = Some(owner);
    }
    if !walking && native.is_none() {
        pick.last_id = request_id;
    }
    pick.pick_receipt = HostPickReceipt::None;
}

pub(crate) fn pick_facts(
    native: &Option<NativeBankPickInput>,
    service: &Option<NativeServicePickInput>,
    world: &Option<Arc<NavWorld>>,
) -> Option<Arc<NamedBankFacts>> {
    if let Some(native) = native {
        return Some(Arc::clone(&native.request.facts));
    }
    if let Some(service) = service {
        return match &service.request.facts {
            ServiceFacts::Bank(facts) => Some(Arc::clone(facts)),
            ServiceFacts::ShopKeeper(_) | ServiceFacts::GroundSpawn(_) => None,
        };
    }
    world
        .as_ref()
        .and_then(|world| world.named_bank_facts().cloned())
}

/// Settles the pick inline when the frame carries no named-bank facts: a
/// refused-result receipt for a live native authority and a bank-selection
/// post when the pick is neither native nor a walk.
pub(crate) fn admit_without_facts(
    pick: &mut BankPickState,
    generation: u64,
    request_id: u64,
    scope: Scope,
    native: &Option<NativeBankPickInput>,
    walking: bool,
) {
    let detail: Option<Arc<str>> = native
        .as_ref()
        .map(|_| Arc::from("bank selection input unavailable"));
    let mut result = PickResult::plain(None, None, PickKind::NoCandidate);
    result.failure_detail.clone_from(&detail);
    let reason = WalkRefusal::Unknown(UnknownWhy::MissingFacts);
    result.refusal = native.as_ref().map(|_| reason.clone());
    let pick_receipt = native.as_ref().and_then(|native| {
        if !native.authority.live() {
            return None;
        }
        Some(HostPickReceipt::Bank(
            native.authority.clone(),
            NativeBankPickReceipt {
                request_id,
                evidence: native.evidence,
                outcome: BankPickOutcome::Refused {
                    denial: WalkDenial {
                        reason: reason.clone(),
                        detail: detail.clone(),
                    },
                    assessment: None,
                },
            },
        ))
    });
    let posted = (native.is_none() && !walking).then_some(BankSelectionInput {
        request_id,
        generation,
        kind: PickKind::NoCandidate as u8,
        ..Default::default()
    });
    pick.pending_inline = Some(Box::new(PendingInlinePick {
        generation,
        request_id,
        scope,
        job: None,
        ticket: None,
        result,
        posted,
        pick_receipt,
    }));
}

/// Everything `queue_bank` computes before it can build the request: the
/// resolved frame, the admitted candidate order and the native/service origin
/// pieces. Grouping them keeps `build_request`'s argument list bounded.
pub(crate) struct RequestBuild {
    pub(crate) request_id: u64,
    pub(crate) lease: NavLease,
    pub(crate) facts: Option<Arc<NamedBankFacts>>,
    pub(crate) from: WorldTile,
    pub(crate) opts: FindOptions,
    pub(crate) state: Arc<WorldState>,
    pub(crate) order: Vec<BankCandidate>,
    pub(crate) target_count: usize,
    pub(crate) service_rows: ServiceRows,
    pub(crate) service_exclusions: Option<Arc<super::script_nav::ScriptRouteExclusions>>,
    pub(crate) walk_generation: Option<u64>,
    pub(crate) native_context: Option<NativePickContext>,
    pub(crate) allow_mage_wilderness: bool,
    pub(crate) service: Option<NativeServicePickInput>,
}

/// Builds the bounded pick request from the admission state. Service requests
/// force off teleports, bank fetch and target reordering; native requests
/// carry the walk generation and mage-bank origin.
pub(crate) fn build_request(build: RequestBuild) -> Arc<BankPickRequest> {
    let RequestBuild {
        request_id,
        lease,
        facts,
        from,
        mut opts,
        state,
        order,
        target_count,
        service_rows,
        service_exclusions,
        walk_generation,
        native_context,
        allow_mage_wilderness,
        service,
    } = build;
    if let Some(input) = service {
        opts.allow_teleports = false;
        opts.allow_bank_fetch = false;
        opts.prefer_target_order = input.request.prefer_order;
        make_service_pick_request(
            request_id,
            lease,
            facts,
            PickFrame { from, opts, state },
            BankCandidates {
                order,
                target_count,
            },
            ServicePickParts {
                service_rows,
                service: service_pick_context(input),
                exclusions: service_exclusions,
            },
        )
    } else {
        make_bank_pick_request(
            request_id,
            lease,
            facts.expect("bank requests retain named-bank facts"),
            PickFrame { from, opts, state },
            BankCandidates {
                order,
                target_count,
            },
            BankPickOrigin {
                walk_generation,
                native: native_context,
                allow_mage_wilderness,
            },
        )
    }
}
