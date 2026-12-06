use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::hostlog::Level;
use api::identity::{Cancellation, DurableTimestamp, RequestId, Settlement};
use api::local_state::{
    CommitAction, DomainEdit, DomainIdentity, ErrorCode, FailureReason, LeaseSnapshot,
    StoreVersion, WriteSettlement,
};

use super::bank::BankWatermark;
use super::files::{self, ContentDigest, Rewrite, StoreKey};
use super::frontend::PreferencePatch;
use super::knowledge;
use super::operator_settings::{OperatorJob, OperatorState};
use super::profiles;
use super::root_use::RootUse;
use super::servers;
use super::sql::{self, Frontend};
#[cfg(any(test, feature = "test-support"))]
use super::{AuditHook, ReadStall, WriteFault, WriteStall, WriteUnknown};
#[cfg(test)]
use super::{BankWriteHook, JobHook, NoticeHook, TerminalHook};
use super::{PREFERENCE_DEADLINE, RETRY_FIRST, RETRY_MAX};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PreferenceWatchPoll {
    Pending,
    Settled {
        settlement: WriteSettlement,
        detail: Option<Arc<str>>,
        /// The save's COMMIT may have reached the disk and the database could
        /// not settle it.
        outcome_unknown: bool,
    },
    Missing,
}

pub(crate) struct PreferenceWatch {
    pub(super) settlement: Option<WriteSettlement>,
    pub(super) queued_bytes: usize,
    /// The bounded cause a failed request carries beyond its neutral code
    /// (a deadline reached while waiting for the WAL, a refused database).
    pub(super) detail: Option<Arc<str>>,
    /// The failed save's COMMIT ended in a disk error that could not be
    /// settled: whether it reached the disk is unknown.
    pub(super) outcome_unknown: bool,
}

impl PreferenceWatch {
    pub(super) fn settled(&self) -> Option<PreferenceWatchPoll> {
        self.settlement
            .clone()
            .map(|settlement| PreferenceWatchPoll::Settled {
                settlement,
                detail: self.detail.clone(),
                outcome_unknown: self.outcome_unknown,
            })
    }
}

/// The idle TRUNCATE checkpoint the writer owes the preferences WAL.
#[derive(Default)]
pub(crate) struct Truncate {
    /// A commit left `F >= W / 2`, or a save waits for room in the WAL.
    pub(super) due: bool,
    pub(super) retry_at: Option<Instant>,
    pub(super) backoff: Duration,
    /// Completed resets and busy attempts, for tests and measurements.
    pub(super) resets: u64,
    pub(super) busy: u64,
}

#[derive(Default)]
pub(crate) struct DbSeed {
    pub(super) frontend: Frontend,
    pub(super) root_use: Option<RootUse>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) stores: HashMap<StoreKey, Store>,
    /// Keep live bank chronology even when the cached store is evicted.
    pub(super) bank_watermarks: HashMap<StoreKey, BankWatermark>,
    /// Accepted requests not yet forgotten, and their stores.
    pub(super) requests: HashMap<RequestId, StoreKey>,
    /// At most nine live requests or terminals, retained until frontend projection.
    pub(super) preference_watches: HashMap<RequestId, PreferenceWatch>,
    pub(super) preference_queue_bytes: usize,
    pub(super) operator_settings: OperatorState,
    pub(super) servers: servers::ServerState,
    pub(super) knowledge: knowledge::KnowledgeState,
    /// Profile row operations waiting for the writer, FIFO.
    pub(super) profile_jobs: VecDeque<profiles::ProfileJob>,
    /// The default document/view is prepared before the writer starts.
    pub(super) preference_default: files::PreferenceProjection,
    pub(super) preference_wait: Option<sql::WaitCause>,
    /// Only the single preferences readback can ask for a SQL retry.
    /// Account hint stores never carry this process-owned state.
    pub(super) preference_readback_retry: Retry,
    /// The one retry state of the bank hints' readbacks: every hint shares
    /// the process's connection, so one delay serves them all.
    pub(super) bank_readback_retry: Retry,
    /// Only scopes waiting on SQL need an independent hydration retry.
    pub(super) runtime_readback_retries: HashMap<StoreKey, Retry>,
    /// How many file-store and bank jobs ran in a row while a preference job
    /// was due: at [`FILE_JOB_BURST`] the next job is the preference one.
    pub(super) file_job_streak: u32,
    pub(super) truncate: Truncate,
    pub(super) db_seed: Option<DbSeed>,
    /// A test's database seams, copied to the writer's database before each
    /// job.
    #[cfg(test)]
    pub(super) sql_seams: sql::Seams,
    pub(super) clock: Option<StoreVersion>,
    /// Orders readbacks and writes (FIFO across stores) and stamps store
    /// use (least recently used eviction).
    pub(super) seq: u64,
    pub(super) writer: WriterPhase,
    pub(super) shutdown: bool,
    /// The shutdown bound passed: every accepted write not yet being
    /// published was cancelled, and the writer publishes nothing more.
    pub(super) abandoned: bool,
    /// How long dropping the service waits ([`SHUTDOWN_TIMEOUT`] unless a
    /// test shortens it).
    #[cfg(test)]
    pub(super) shutdown_timeout: Option<Duration>,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) hooks: Hooks,
    /// A front end's test stall at the start of each file write, run on the
    /// writer thread with no lock held.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) write_stall: Option<WriteStall>,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) write_fault: Option<WriteFault>,
    /// A test's disk whose COMMIT cannot be settled.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) write_unknown: Option<WriteUnknown>,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) read_stall: Option<ReadStall>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Default, Clone)]
pub(super) struct Hooks {
    pub(super) audit: Option<AuditHook>,
    #[cfg(test)]
    pub(super) terminal: Option<TerminalHook>,
    #[cfg(test)]
    pub(super) notice: Option<NoticeHook>,
    #[cfg(test)]
    pub(super) read_refusal: Option<NoticeHook>,
    #[cfg(test)]
    pub(super) job: Option<JobHook>,
    #[cfg(test)]
    pub(super) bank_write: Option<BankWriteHook>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WriterPhase {
    #[default]
    NotStarted,
    Running,
    Exited,
}

#[derive(Default)]
pub(crate) struct Store {
    /// Identity of this residence in the cache, not a readback counter.
    pub(super) resident: u64,
    pub(super) file: FileState,
    /// A readback is queued or in flight.
    pub(super) readback: Readback,
    /// When the queued readback was asked for (FIFO order).
    pub(super) readback_seq: u64,
    /// How many readbacks have completed: a bounded wait follows it.
    pub(super) readbacks: u64,
    /// Accepted edits not yet taken by the writer thread.
    pub(super) queue: VecDeque<Queued>,
    /// The writer thread holds this store's edit.
    pub(super) in_flight: Option<InFlight>,
    /// The last few settlements, for observers.
    pub(super) settled: VecDeque<Settled>,
    /// How many changes made outside this service have been observed: an
    /// edit accepted before one of them conflicts.
    pub(super) external: u64,
    /// When the store was last used (least recently used eviction).
    pub(super) used: u64,
}

impl Store {
    pub(super) fn idle(&self) -> bool {
        self.queue.is_empty() && self.in_flight.is_none() && self.readback == Readback::Idle
    }
}

#[derive(Default)]
pub(crate) enum FileState {
    /// Never read.
    #[default]
    Cold,
    /// What the service last read or wrote.
    Read(Cached),
    /// The file was refused: no lease, no write, until it reads cleanly.
    Rejected(Rejection),
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Readback {
    #[default]
    Idle,
    Queued,
    /// A bank read needs a SQL retry and another read was requested during it.
    QueuedAgain,
    InFlight,
    /// In flight, and asked for again after it started: another follows,
    /// so a caller that asked after the read began sees a later read.
    InFlightAgain,
}

#[derive(Clone)]
pub(crate) struct Cached {
    pub(super) version: StoreVersion,
    pub(super) at: DurableTimestamp,
    pub(super) snapshot: LeaseSnapshot,
    /// The worker-parsed preference document and typed walk view.
    pub(super) preferences: Option<files::PreferenceProjection>,
    /// When this snapshot was last checked on the writer.
    pub(super) refreshed_at: Instant,
    /// The canonical content digest, or `None` for a confirmed absent source.
    pub(super) digest: Option<ContentDigest>,
    /// Whether this content is already committed in the state database.
    pub(super) durable: bool,
    /// How many bytes the rows take as the service writes them.
    pub(super) written_len: usize,
    /// Whether an edit may replace the imported projection.
    pub(super) rewrite: Rewrite,
}

#[derive(Clone)]
pub(crate) struct PendingRuntimeSetting {
    pub(super) namespace: String,
    pub(super) key: String,
    pub(super) value: Option<Arc<str>>,
}
/// The edit the writer thread holds for one store.
#[derive(Clone)]
pub(crate) struct InFlight {
    pub(super) terminal: Terminal,
    pub(super) setting: Option<PendingRuntimeSetting>,
    /// The writer passed its last check and is renaming into place, or its
    /// SQL transaction has begun: past the shutdown bound it is left to its
    /// own outcome.
    pub(super) publishing: bool,
}

/// What a `terminal` line names for one accepted write: the write's
/// identity, operation and request, never its payload.
#[derive(Clone)]
pub(crate) struct Terminal {
    pub(super) identity: DomainIdentity,
    pub(super) action: CommitAction,
    pub(super) request: RequestId,
}

impl Terminal {
    /// The write's terminal line when it is not a durable commit (that one is
    /// the [`AuditCommit`] line); a write that changed nothing is a debug line.
    pub(super) fn line(
        &self,
        settlement: &WriteSettlement,
        successor: Option<RequestId>,
    ) -> (Level, String) {
        let (level, outcome) = match settlement {
            Settlement::Completed(receipt) => (
                Level::Debug,
                format!("completed-unchanged {}", receipt.version()),
            ),
            Settlement::Failed(ErrorCode::Conflict { expected, found }) => (
                Level::Warn,
                format!("conflict expected={expected} found={found}"),
            ),
            Settlement::Failed(code) => (Level::Warn, format!("failed ({code})")),
            Settlement::Cancelled(Cancellation::Superseded) => (
                Level::Info,
                match successor {
                    Some(next) => format!("cancelled-superseded by={}", next.get()),
                    None => "cancelled-superseded".into(),
                },
            ),
            Settlement::Cancelled(Cancellation::Shutdown) => {
                (Level::Warn, "cancelled-shutdown".into())
            }
            Settlement::Cancelled(other) => (Level::Info, format!("cancelled ({other:?})")),
        };
        (
            level,
            format!(
                "terminal domain={} profile={} account={} action={} request={} settlement={outcome}",
                self.identity.domain().code(),
                self.identity.account().profile(),
                self.identity.account().account(),
                self.action,
                self.request.get()
            ),
        )
    }
}

pub(crate) struct Rejection {
    pub(super) reason: FailureReason,
    pub(super) detail: Arc<str>,
}

pub(crate) enum WriteIntent {
    Port(DomainEdit),
    Preference {
        identity: DomainIdentity,
        patch: PreferencePatch,
    },
}

impl WriteIntent {
    pub(super) fn identity(&self) -> &DomainIdentity {
        match self {
            Self::Port(edit) => edit.identity(),
            Self::Preference { identity, .. } => identity,
        }
    }

    pub(super) fn action(&self) -> CommitAction {
        match self {
            Self::Port(DomainEdit::Preferences(_)) | Self::Preference { .. } => {
                CommitAction::PreferencesWrite
            }
            Self::Port(DomainEdit::Loadout(_)) => CommitAction::LoadoutWrite,
            Self::Port(DomainEdit::Bank(_)) => CommitAction::BankHintWrite,
            Self::Port(DomainEdit::Knowledge(_)) => CommitAction::KnowledgeWrite,
            Self::Port(DomainEdit::ScriptRuntimeSettings(_)) => {
                CommitAction::ScriptRuntimeSettingsWrite
            }
        }
    }

    pub(super) fn expected(&self) -> Option<StoreVersion> {
        match self {
            Self::Port(edit) => edit.expected(),
            Self::Preference { .. } => None,
        }
    }
}

pub(crate) struct Queued {
    pub(super) request: RequestId,
    pub(super) intent: WriteIntent,
    /// Acceptance order, for FIFO across stores.
    pub(super) seq: u64,
    /// The store's version when the edit was accepted.
    pub(super) accepted_at: StoreVersion,
    /// The store's external-change count when the edit was accepted.
    pub(super) external: u64,
    /// The observation order for a slot bank save, zero for other writes.
    pub(super) bank_observation: u64,
    /// What the edit may add to the file, for the budget.
    pub(super) growth: Growth,
    /// The retry state of a preference save the database asked to wait:
    /// first attempt, next attempt, and the next delay.
    pub(super) retry: Retry,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Retry {
    pub(super) first: Option<Instant>,
    pub(super) at: Option<Instant>,
    pub(super) backoff: Duration,
}

impl Retry {
    /// Schedule the next attempt after `now`: 1 ms, doubling, at most 50 ms.
    pub(super) fn delay(&mut self, now: Instant) {
        self.backoff = if self.backoff.is_zero() {
            RETRY_FIRST
        } else {
            (self.backoff * 2).min(RETRY_MAX)
        };
        self.at = Some(now + self.backoff);
    }

    pub(super) fn due(&self, now: Instant) -> bool {
        self.at.is_none_or(|at| at <= now)
    }

    pub(super) fn expired(&self, now: Instant) -> bool {
        self.first
            .is_some_and(|first| now.saturating_duration_since(first) >= PREFERENCE_DEADLINE)
    }
}

impl Queued {
    pub(super) fn terminal(&self) -> Terminal {
        Terminal {
            identity: self.intent.identity().clone(),
            action: self.intent.action(),
            request: self.request,
        }
    }
}

/// An upper bound of what one queued edit adds to the loadouts file.
#[derive(Default, Clone, Copy)]
pub(crate) struct Growth {
    pub(super) rows: usize,
    pub(super) row_bytes: usize,
    pub(super) bytes: usize,
}

pub(crate) struct Settled {
    pub(super) request: RequestId,
    pub(super) settlement: WriteSettlement,
    /// The request that superseded this one, when it was replaced.
    pub(super) successor: Option<RequestId>,
}

/// One unit of writer-thread work, taken one at a time.
pub(crate) enum Job {
    Readback(StoreKey),
    Write(StoreKey, Box<Queued>),
    Servers,
    ServerEdit(servers::ServerEditJob),
    OperatorSettings(OperatorJob),
    Knowledge(knowledge::KnowledgeJob),
    /// One profile row operation with its caller's reply.
    Profiles(profiles::ProfileJob),
    /// The idle TRUNCATE of the preferences WAL.
    Checkpoint,
}
