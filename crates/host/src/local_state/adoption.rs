use api::identity::DurableTimestamp;
use api::local_state::{CommitAction, LeaseSnapshot, StoreVersion};

use super::files::{self, ContentDigest};
use super::sql;

/// A durable preference version the writer read, prepared for the store:
/// parsed and projected outside every service mutex, so the swap under the
/// lock only moves values. The costly lease rows are built here, before it.
pub(crate) enum Adoption {
    /// The store already holds this version: only its freshness moves.
    Same(StoreVersion),
    /// A version the store does not hold, with its lease rows built.
    New {
        durable: sql::Durable,
        snapshot: LeaseSnapshot,
    },
}

/// What the writer staged for one edit, decided outside the service lock.
pub(crate) struct Staged {
    pub(super) bytes: Vec<u8>,
    pub(super) written_len: usize,
    pub(super) digest: ContentDigest,
    pub(super) snapshot: LeaseSnapshot,
    pub(super) at: DurableTimestamp,
    pub(super) action: CommitAction,
    /// A worker-parsed preference projection, when this write changed that file.
    pub(super) preferences: Option<files::PreferenceProjection>,
    /// The version the edit applies to, and the one it commits.
    pub(super) previous: StoreVersion,
    pub(super) version: StoreVersion,
    /// Whether these bytes are already durable as the file's content.
    pub(super) unchanged: bool,
}
