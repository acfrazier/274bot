//! Pick channels, receipts, approach and walk progress records.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickChannel {
    Bank,
    Service,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PendingPick {
    pub request: NonZeroU64,
    pub channel: PickChannel,
}

#[derive(Debug, Clone)]
pub(crate) enum PickReceipt {
    Bank(BankPickReceipt),
    Service(ServicePickReceipt),
}

impl PickReceipt {
    pub(super) fn channel(&self) -> PickChannel {
        match self {
            Self::Bank(_) => PickChannel::Bank,
            Self::Service(_) => PickChannel::Service,
        }
    }

    pub fn request_id(&self) -> u64 {
        match self {
            Self::Bank(receipt) => receipt.request_id,
            Self::Service(receipt) => receipt.request_id,
        }
    }

    pub fn evidence(&self) -> api::quest_progress::EvidenceStamp {
        match self {
            Self::Bank(receipt) => receipt.evidence,
            Self::Service(receipt) => receipt.evidence,
        }
    }
}

/// One interaction's approach: the watch of an accepted operation that must
/// walk to its target, and the typed end the owner reads.
pub(crate) struct ApproachState {
    pub(crate) watch: Option<(NonZeroU64, api::interact::ApproachWatch)>,
    pub(crate) end: Option<crate::native::ApproachReceipt>,
}

/// Progress of the route follower for one walk request: it started a new
/// enforced clock, the longest one in force lasts `clock` observed ticks, and
/// the owner's eligible-tick count was `baseline` at the host's post. The
/// follower ends its own follow within `clock + 1` ticks of the post unless it
/// posts again; `seq` tells the owner which post it has read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WalkProgress {
    pub(crate) request: NonZeroU64,
    pub(crate) baseline: u64,
    pub(crate) seq: u32,
    pub(crate) clock: u32,
}

