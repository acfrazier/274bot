//! The process local-state service and its nonblocking [`LocalStatePort`].
//!
//! One writer thread owns the state's SQLite connection and checkpoints;
//! callers queue bounded work and read immutable snapshots. Submissions are
//! not durability receipts: conflicting edits do not write, and every
//! terminal outcome emits its own log line. Frame and slot callers must use
//! the nonblocking start/poll APIs.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{Cancellation, DurableTimestamp, RequestId, Settlement};
use api::loadout::Loadout;
use api::local_state::{
    AuditCommit, AuditOrigin, CommitAction, DomainIdentity, DomainLease, DurableReceipt, ErrorCode,
    FailureReason, LeaseSnapshot, LoadoutOp, LocalStateDomain, StoreVersion, SubmitReceipt,
    ValidationReason, WriteSettlement,
};
use parking_lot::{Condvar, Mutex};
use script::local_state::{KnowledgeTicket, StoredKnowledge};

mod adoption;
mod bank;
mod catalogue;
mod composition;
mod decision;
mod files;
mod frontend;
mod gate;
mod knowledge;
mod loadouts;
mod maintenance;
mod operator_settings;
mod profiles;
mod requests;
mod runtime_settings;
mod schedule;
mod servers;
mod service;
mod sql;
mod staging;
#[cfg(test)]
mod state_root_tests;
mod store;
mod store_ops;
mod writer;
mod writer_jobs;
mod writer_pref;

pub(crate) use adoption::Staged;
pub use api::local_state::{MAX_KNOWLEDGE_RECORDS, MAX_KNOWLEDGE_STORES};
#[cfg(any(test, feature = "test-support"))]
pub use bank::StoredBankHint;
pub(crate) use bank::{BankHintBinding, BankHydration};
pub use composition::StateComposition;
pub(crate) use decision::CachedDecision;
use files::{ContentDigest, Rewrite, StoreKey};
pub use files::{StateRoot, HINT_SCHEMA_VERSION, MAX_LOADOUTS_BYTES, MAX_PREFERENCES_BYTES};
#[cfg(any(test, feature = "test-support"))]
pub use frontend::{transient_wait, wait_outcome, WaitOutcome};
pub use frontend::{
    PreferenceError, PreferencePatch, PreferenceSnapshot, Preferences, QueuedUpdate,
    ServiceLoadouts, Update,
};
pub use knowledge::{KnowledgeFact, KnowledgeSnapshot};
pub use loadouts::LoadoutSnapshot;
pub use maintenance::{
    maintenance_command, maintenance_help, parse_maintenance, run_maintenance,
    run_preferences_maintenance, MaintenanceAction, MaintenanceError, ServerEditPatch,
};
pub use operator_settings::{
    OperatorScriptSettings, OperatorScriptSettingsEdit, ScriptSettingsError,
};
pub use profiles::{binding_mismatch, component_taken, ProfileSqlError};
pub(crate) use profiles::{ProfileRowChange, ProfileState, StoredProfile, WriteImage};
pub use servers::{
    ServerRoster, ServerRosterEdit, ServerRosterError, ServerRosterMutation,
    ServerRosterMutationError,
};
pub use service::LocalStateService;
pub use sql::{check_state_root_format, Frontend, StateRootFormatError};
pub(crate) use store::{
    Cached, FileState, PreferenceWatchPoll, Queued, Readback, Rejection, Retry, Settled, State,
    Terminal, WriteIntent,
};
pub(crate) use writer::{dirty, io_failure, Shared};

/// How long one preference save retries a contended guard, `SQLITE_BUSY` or a
/// full WAL before settling `Busy` with its cause.
const PREFERENCE_DEADLINE: Duration = Duration::from_secs(5);
/// The first and the largest delay between two attempts of a requeued
/// preference job: the old file lock's retry intervals, without sleeping.
const RETRY_FIRST: Duration = Duration::from_millis(1);
const RETRY_MAX: Duration = Duration::from_millis(50);
/// The most file-store and bank jobs the writer runs in a row while a
/// preference job is due, so a save cannot starve behind the file queue.
const FILE_JOB_BURST: u32 = OPERATOR_QUEUE_CAP as u32;

/// How many edits of one operator store (loadouts, preferences) may wait
/// behind the one in flight.
const OPERATOR_QUEUE_CAP: usize = 8;
/// Live preference requests and unprojected results, separate from neutral history.
const PREFERENCE_WATCH_CAP: usize = OPERATOR_QUEUE_CAP + 1;
/// How many bank-hint identities the service holds; a new one evicts the
/// least recently used idle store, or is refused `Busy`.
pub const MAX_BANK_STORES: usize = 256;
/// How many script runtime settings identities the service holds at once.
pub const MAX_SCRIPT_RUNTIME_SETTINGS_STORES: usize = 256;
/// A test's witness of how many provisional services
/// [`StateComposition::for_play`] opened.
#[cfg(test)]
pub(crate) static PROVISIONAL_OPENED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// How many settlements each store keeps for its observers.
const SETTLED_PER_STORE: usize = 8;

/// How long dropping the service waits for the writer to finish accepted
/// writes and any readback in progress; losing a save is worse than a slower
/// exit.
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(60);

/// A front-end test's stall at the start of each file write
/// ([`LocalStateService::set_write_stall_for_test`]).
#[cfg(any(test, feature = "test-support"))]
pub type WriteStall = Arc<dyn Fn() + Send + Sync>;
/// A test's decision, at the start of each file write, to fail it
/// ([`LocalStateService::set_write_fault_for_test`]).
#[cfg(any(test, feature = "test-support"))]
pub type WriteFault = Arc<dyn Fn() -> bool + Send + Sync>;
/// A test's decision, at the start of each preference save, to settle it as
/// one whose outcome is unknown.
#[cfg(any(test, feature = "test-support"))]
pub type WriteUnknown = Arc<dyn Fn() -> bool + Send + Sync>;
/// A test's stall before the writer starts a store hydration or readback.
#[cfg(any(test, feature = "test-support"))]
pub type ReadStall = Arc<dyn Fn() + Send + Sync>;

/// A test's witness of each audit line, called where the line is logged.
#[cfg(any(test, feature = "test-support"))]
pub type AuditHook = Arc<dyn Fn(&AuditCommit) + Send + Sync>;

/// A test's witness of each terminal line, called where the line is logged.
#[cfg(test)]
pub(crate) type TerminalHook = Arc<dyn Fn(&str) + Send + Sync>;

/// A test's witness of each line the service logs for file recovery or
/// refusal: the operator's notice, audit line, or why recovery could not be made.
#[cfg(test)]
pub(crate) type NoticeHook = Arc<dyn Fn(Level, &str) + Send + Sync>;

fn emit_local_notice(
    level: Level,
    line: std::fmt::Arguments<'_>,
    #[cfg(test)] hook: Option<&NoticeHook>,
) {
    host_log!(Category::Lifecycle, level, "{line}");
    #[cfg(test)]
    if let Some(hook) = hook {
        hook(level, &line.to_string());
    }
}
/// A test's witness of each complete writer job: its class and elapsed time.
#[cfg(test)]
pub(crate) type JobHook = Arc<dyn Fn(&'static str, Duration) + Send + Sync>;

/// A test's witness of each bank save, called inside the save's open
/// transaction with the rows it commits.
#[cfg(test)]
pub(crate) type BankWriteHook = Arc<dyn Fn(&[(i32, i32)]) + Send + Sync>;
/// Where an accepted request stands, for host-side observers that must
/// tell "still pending" from "no longer held".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestState {
    /// Queued or in flight.
    Pending,
    /// Its terminal.
    Settled(WriteSettlement),
    /// The service no longer holds the settlement (its store was evicted, or
    /// newer settlements displaced it), or never accepted it: the outcome is
    /// unknown, so treat the work as not saved.
    Forgotten,
}

/// A queued durable readback. Pass it back to the start API's matching poll
/// or wait method. The private resident stamp rejects an evicted store's ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadbackTicket {
    resident: u64,
    target: u64,
}

/// Whether an accepted request's rows reached the disk, following the
/// requests that superseded it: a replaced hint is durable only when its
/// replacement is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Durability {
    /// The request, or the newest request that replaced it, is durable.
    Durable(DurableReceipt),
    /// It, or its replacement, settled without becoming durable.
    NotDurable(WriteSettlement),
    /// Still queued or in flight when the wait ended.
    Pending,
    Forgotten,
}
