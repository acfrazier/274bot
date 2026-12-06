//! The bank-pick work family: its bounded input, ticket identity and the
//! search stages and preflight slots one admitted pick steps through.

use super::result::PickResult;
use api::identity::{Cancellation, WorkIdentity};
use api::work::{BankPickPhase, InputRevision, WorkCharge, WorkFamily, WorkFamilySpec, WorkTicket};
use nav_planner::router::SearchPreflight;
use script::work_admission::cancellation::WorkCancellation;

#[derive(Clone, Copy)]
pub(crate) struct BankPickInput {
    pub(crate) revision: InputRevision,
    pub(crate) charge: WorkCharge,
    pub(crate) base_input_bytes: usize,
    pub(crate) assessment_scratch_bytes: usize,
}

pub(crate) struct BankPickSpec;

const _: () = {
    fn assert_send_sync<T: Send + Sync>() {}
    let _ = assert_send_sync::<BankPickSpec>;
    let _ = assert_send_sync::<WorkCancellation<BankPickSpec>>;
};

impl WorkFamilySpec for BankPickSpec {
    const FAMILY: WorkFamily = WorkFamily::BankPick;
    type Input = BankPickInput;
    type Output = PickResult;
    type Error = std::convert::Infallible;
    type Phase = BankPickPhase;

    fn revision(input: &Self::Input) -> InputRevision {
        input.revision
    }

    fn charge(input: &Self::Input) -> WorkCharge {
        input.charge
    }

    fn map_cancellation(reason: Cancellation) -> Cancellation {
        reason
    }
}

// Keep only scalar ticket data in seam state. The WorkTicket marker contains
// a function pointer, so reconstruct its exact type for each service operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BankPickTicketRef {
    pub(crate) identity: WorkIdentity,
    pub(crate) revision: InputRevision,
}

impl BankPickTicketRef {
    pub(crate) fn from_ticket(ticket: WorkTicket<BankPickSpec>) -> Self {
        Self {
            identity: ticket.identity(),
            revision: ticket.revision(),
        }
    }

    pub(crate) fn ticket(self) -> WorkTicket<BankPickSpec> {
        WorkTicket::new(self.identity, self.revision)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BankPickStage {
    StartSearch,
    MaterializeTargets,
    Search,
    ResolveFirst,
    Assess,
    ResolveManyBest,
    ResolveMany,
    AfterRanking,
    Finish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BankPickSearchKind {
    Single,
    Many,
    First,
    Mage,
    UnresolvedQuestGates,
    Journal,
    Return,
}

pub(crate) type BankPickTargetResult =
    Result<nav_planner::router::TargetCost, nav_planner::router::TargetError>;

pub(crate) struct BankPickSearchPreflight {
    pub(crate) kind: BankPickSearchKind,
    pub(crate) token: SearchPreflight,
}

pub(crate) struct BankPickPreflights {
    pub(crate) primary: Option<BankPickSearchPreflight>,
    pub(crate) mage: Option<SearchPreflight>,
    pub(crate) fallback: Option<SearchPreflight>,
    pub(crate) diagnosis: Option<SearchPreflight>,
    pub(crate) journal: Option<SearchPreflight>,
    pub(crate) return_route: Option<SearchPreflight>,
}
