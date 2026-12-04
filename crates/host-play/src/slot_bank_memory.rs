//! The slot thread's hand on its account's bank memory (design-bank-snapshot
//! §1.2–§1.4).
//!
//! Play shares one memory per login identity in its bound content scope.
//! The slot resolves the persistent identity before spawning. The state
//! service owns all hint I/O. Observe only queues work and polls results.
//! A hydration applies to an unknown memory only if the session and bank
//! observation generations still match.
//!
//! The slot stamps rows when it observes them. Saves and retries carry that
//! order to the service, which retains at most one queued save per key.
//! Only a durable receipt for the current attempt and memory generation
//! marks the rows saved. Exit can wait for its own request or its successor.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use api::bank_memory::{BankMemory, FrameEvent};
use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{Cancellation, DurableTimestamp, RequestId, Settlement};
use api::local_state::{BankHint, DomainIdentity, ErrorCode, SubmitReceipt, WriteSettlement};
use api::snapshot::GameSnapshot;
use parking_lot::{Mutex, RwLock};
use script::bank_hints::account_component;

use super::local_state::{
    BankHintBinding, BankHydration, Durability, LocalStateService, RequestState,
};

/// Shared by the slots and UI of a bound account. The bank lock also
/// guards changes to the session generation and observation order.
#[derive(Default)]
pub(crate) struct BankMemoryCell {
    pub(crate) bank: RwLock<BankMemory>,
    session: AtomicU64,
    observation: AtomicU64,
}

pub(crate) type SharedBankMemory = Arc<BankMemoryCell>;

/// The key `Play.bank_memories` holds an account's memory under: the
/// login identity the client decodes the typed name to
/// ([`account_component`]), the identity the hint identity carries, so
/// `Alice Smith` and `alice_smith` — one account to the server and one
/// file to the service — are one memory with one generation counter, and
/// the service's per-account chronology is the memory's own. A name that is
/// not a login name (refused by the decoder: no hint, no file) is keyed
/// by its typed spelling, which no identity can equal — an identity is at
/// most twelve lowercase letters, digits and underscores starting and
/// ending with a letter or digit, and a refused name is longer, carries
/// another byte, or has no letter or digit — so that memory is the slot's
/// alone and lives for the process.
pub(crate) fn memory_key(username: &str) -> Cow<'_, str> {
    match account_component(username) {
        Ok(identity) => Cow::Owned(identity),
        Err(_) => Cow::Borrowed(username),
    }
}

/// One copy of an account's memory for a walk arm's BankBudget planner
/// (design-bank-snapshot §4 F6): its rows with their origin, taken under a
/// read guard that ends here. `None` (no memory attached) is the
/// never-observed `Unknown` bank. Called once per arm, never per tick.
pub(crate) fn planner_rows(
    memory: Option<&RwLock<BankMemory>>,
) -> nav_planner::bank_fetch::BankRows {
    memory.map_or_else(nav_planner::bank_fetch::BankRows::default, |memory| {
        nav_planner::bank_fetch::BankRows::of(&memory.read())
    })
}

/// How long a leaving slot waits for the service to settle what it queued
/// (§1.4: slot exit is a save point, and `Play` joins the slot thread
/// before the process exits). Past it the slot leaves with one hostlog
/// line; the document stays queued and the service finishes on its own
/// unless the process exits first.
const EXIT_SAVE_TIMEOUT: Duration = Duration::from_secs(5);

/// The account's hint identity on the process state service: what the
/// spawning thread resolves and the slot thread loads and saves through.
pub(crate) struct SlotHintPort {
    service: Arc<LocalStateService>,
    binding: Arc<BankHintBinding>,
}

impl SlotHintPort {
    pub(crate) fn new(service: Arc<LocalStateService>, identity: DomainIdentity) -> Self {
        Self {
            service,
            binding: Arc::new(BankHintBinding::new(identity)),
        }
    }

    /// The database file the hint lives in, for log lines.
    fn path(&self) -> PathBuf {
        self.service.root().database_file()
    }
}

pub(crate) struct SlotBankMemory {
    memory: SharedBankMemory,
    /// `None` when the account name is not a login name or the connection
    /// has no launch profile: the memory then lives for the process only.
    hint: Option<SlotHint>,
}

/// The slot's side of hint publication: its port, and the requests it
/// submitted and has not yet applied. The slot thread, the memory's only
/// writer, applies each settlement ([`BankMemory::mark_saved`]) and logs it.
struct SlotHint {
    port: SlotHintPort,
    path: PathBuf,
    hydration: Mutex<Option<BankHydration>>,
    /// Submitted, unsettled requests: at most one in flight and one queued
    /// per account at the service, so this stays tiny.
    pending: Mutex<Vec<Pending>>,
}

/// What a save point handed the service: the request the slot's exit wait
/// follows, and the generation its settlement is read against.
#[derive(Clone, Copy)]
struct Pending {
    request: RequestId,
    generation: u64,
    rows: usize,
    why: &'static str,
}

/// What a save point did.
enum Saved {
    /// Nothing unsaved (or no hint port to save through).
    Clean,
    /// Submitted; the settlement is applied on a later frame.
    Submitted(Pending),
    /// Refused by the service (one line already logged); the rows stay
    /// pending.
    Refused(ErrorCode),
}

impl SlotHint {
    fn new(port: SlotHintPort) -> Self {
        let path = port.path();
        Self {
            port,
            path,
            hydration: Mutex::new(None),
            pending: Mutex::new(Vec::new()),
        }
    }

    /// Submit the memory's rows to the service under the caller's read
    /// guard (so submissions follow generation order), answered through
    /// the service's per-account settlements. The pending list is held
    /// across the submission, so an accepted request is listed before
    /// anyone can look. A refusal is logged here.
    fn submit(&self, memory: &BankMemory, observation: u64, why: &'static str) -> Saved {
        let observed_at = memory.observed_at().map_or(0, |at| at.unix_secs);
        let hint = match BankHint::try_new(
            self.port.binding.identity().clone(),
            None,
            memory.rows().to_vec(),
            DurableTimestamp::from_unix_seconds(observed_at),
        ) {
            Ok(hint) => hint,
            Err(code) => {
                self.refused(why, code);
                return Saved::Refused(code);
            }
        };
        let mut pending = self.pending.lock();
        match self
            .port
            .service
            .submit_bank(&self.port.binding, hint, observation)
        {
            SubmitReceipt::Accepted { request } => {
                let submitted = Pending {
                    request,
                    generation: memory.generation(),
                    rows: memory.rows().len(),
                    why,
                };
                pending.push(submitted);
                Saved::Submitted(submitted)
            }
            SubmitReceipt::Refused(code) => {
                drop(pending);
                self.refused(why, code);
                Saved::Refused(code)
            }
        }
    }

    fn refused(&self, why: &'static str, code: ErrorCode) {
        host_log!(
            Category::BankOp,
            Level::Warn,
            "bank hints: save refused why={why} path={}: {code}",
            self.path.display()
        );
    }

    fn load_refused(&self, code: ErrorCode) {
        host_log!(
            Category::BankOp,
            Level::Warn,
            "bank hints: load rejected path={}: {code}",
            self.path.display()
        );
    }
}

impl SlotBankMemory {
    pub(crate) fn new(memory: SharedBankMemory, hint: Option<SlotHintPort>) -> Self {
        Self {
            memory,
            hint: hint.map(SlotHint::new),
        }
    }

    /// The shared memory: the observer takes its read guard for the
    /// compiled tick alone; `Play::bank_rows` reads through its own `Arc`.
    pub(crate) fn memory(&self) -> &RwLock<BankMemory> {
        &self.memory.bank
    }

    /// After `publish_snapshot`, every frame (§1.3): apply what the service
    /// settled since the last frame, mirror a loaded bank whose packets
    /// moved, and queue the hint on the close edge.
    pub(crate) fn observe_frame(&self, snapshot: &GameSnapshot) {
        self.apply_published();
        if !self.memory().read().frame_due(snapshot) {
            self.apply_hydrated();
            return;
        }
        let event = {
            let mut memory = self.memory().write();
            let event = memory.track(snapshot, unix_now());
            if matches!(event, FrameEvent::Opened | FrameEvent::Observed) {
                if let Some(hint) = &self.hint {
                    let order = hint.port.service.stamp_bank_observation(&hint.port.binding);
                    self.memory.observation.store(order, Relaxed);
                }
            }
            event
        };
        match event {
            FrameEvent::Opened => {
                let (rows, generation) = {
                    let memory = self.memory().read();
                    (memory.rows().len(), memory.generation())
                };
                host_log!(
                    Category::BankOp,
                    Level::Info,
                    "bank memory observed rows={rows} size={} generation={generation}",
                    snapshot.bank_size()
                );
            }
            FrameEvent::Observed | FrameEvent::Unchanged => {}
            FrameEvent::Closed => {
                self.save("close");
            }
        }
        self.apply_hydrated();
    }

    /// Start a new session without waiting for the hint. Keep known rows
    /// in memory, with `Hint` origin, until this session observes the bank.
    pub(crate) fn session_started(&self) {
        let (session, observation, known) = {
            let mut memory = self.memory().write();
            let session = self.memory.session.fetch_add(1, Relaxed) + 1;
            memory.relogged();
            (
                session,
                memory.generation(),
                memory
                    .known()
                    .then(|| (memory.origin(), memory.rows().len())),
            )
        };
        if let Some((origin, rows)) = known {
            if let Some(hint) = &self.hint {
                *hint.hydration.lock() = None;
            }
            host_log!(
                Category::BankOp,
                Level::Info,
                "bank memory relog origin={origin:?} rows={rows}"
            );
            return;
        }
        let Some(hint) = &self.hint else {
            return;
        };
        let result =
            hint.port
                .service
                .start_bank_hydration(&hint.port.binding, session, observation);
        *hint.hydration.lock() = match result {
            Ok(request) => Some(request),
            Err(code) => {
                hint.load_refused(code);
                None
            }
        };
    }

    fn apply_hydrated(&self) {
        let Some(hint) = &self.hint else {
            return;
        };
        let (request, result) = {
            let mut pending = hint.hydration.lock();
            let Some(result) = pending
                .as_ref()
                .and_then(|request| hint.port.service.poll_bank_hydration(request))
            else {
                return;
            };
            (pending.take().expect("polled a pending bank read"), result)
        };
        let mut memory = self.memory().write();
        if memory.known()
            || !request.matches(
                &hint.port.binding,
                self.memory.session.load(Relaxed),
                memory.generation(),
            )
        {
            return;
        }
        let lease = match result {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(code) => {
                drop(memory);
                hint.load_refused(code);
                return;
            }
        };
        let rows = lease
            .snapshot()
            .as_bank_hints()
            .expect("a bank read delivers bank rows")
            .to_vec();
        let observed_at_unix = lease.at().unix_seconds();
        let applied = memory
            .load_hint(rows, observed_at_unix)
            .map(|()| memory.rows().len());
        drop(memory);
        match applied {
            Ok(rows) => host_log!(
                Category::BankOp,
                Level::Info,
                "bank hints: loaded rows={rows} observed_at_unix={observed_at_unix} path={}",
                hint.path.display()
            ),
            Err(error) => host_log!(
                Category::BankOp,
                Level::Warn,
                "bank hints: load rejected path={}: rows: {error}",
                hint.path.display()
            ),
        }
    }

    /// The session ended (a logout, a drop, or the slot thread leaving):
    /// queue what the session observed, if anything is pending. The slot
    /// thread's exit ([`ExitSave`]) waits for it to reach the disk.
    pub(crate) fn session_ended(&self) {
        if let Some(hint) = &self.hint {
            *hint.hydration.lock() = None;
        }
        self.save("session end");
    }

    /// Apply every settlement the service reached since the last frame.
    /// One lookup per unsettled request; nothing is allocated when nothing
    /// was submitted.
    fn apply_published(&self) {
        let Some(hint) = &self.hint else {
            return;
        };
        // The settled requests are taken out under the pending lock and
        // applied after it is released: the memory's write guard is never
        // taken under it.
        let settled = {
            let mut pending = hint.pending.lock();
            if pending.is_empty() {
                return;
            }
            let mut settled = Vec::new();
            let mut index = 0;
            while index < pending.len() {
                match hint.port.service.request_state(pending[index].request) {
                    RequestState::Pending => index += 1,
                    RequestState::Settled(settlement) => {
                        settled.push((pending.swap_remove(index), Some(settlement)));
                    }
                    RequestState::Forgotten => settled.push((pending.swap_remove(index), None)),
                }
            }
            settled
        };
        for (done, settlement) in settled {
            match settlement {
                Some(settlement) => self.apply(hint, done, settlement),
                None => host_log!(
                    Category::BankOp,
                    Level::Warn,
                    "bank hints: the service no longer holds the outcome of the save why={} \
                     generation={}; the rows stay pending for the next save point path={}",
                    done.why,
                    done.generation,
                    hint.path.display()
                ),
            }
        }
    }

    /// Apply one settlement: only a durable write marks its generation
    /// saved, under a short write guard (an observation newer than the
    /// document stays pending). A superseded request marks nothing: the
    /// request that replaced it settles the generation, whichever slot sent
    /// it, and a failure leaves the memory dirty for the next save point.
    fn apply(&self, hint: &SlotHint, pending: Pending, settlement: WriteSettlement) {
        match settlement {
            Settlement::Completed(receipt) => {
                let mut memory = self.memory().write();
                if memory.generation() == pending.generation
                    && hint
                        .port
                        .service
                        .is_bank_attempt(&hint.port.binding, pending.request)
                {
                    memory.mark_saved(pending.generation);
                }
                drop(memory);
                host_log!(
                    Category::BankOp,
                    Level::Info,
                    "bank hints: saved rows={} why={} version={} path={}",
                    pending.rows,
                    pending.why,
                    receipt.version(),
                    hint.path.display()
                );
            }
            Settlement::Cancelled(Cancellation::Superseded) => host_log!(
                Category::BankOp,
                Level::Info,
                "bank hints: superseded generation={} why={}; the newer request settles it path={}",
                pending.generation,
                pending.why,
                hint.path.display()
            ),
            Settlement::Cancelled(reason) => host_log!(
                Category::BankOp,
                Level::Warn,
                "bank hints: save cancelled ({reason:?}) why={} path={}",
                pending.why,
                hint.path.display()
            ),
            Settlement::Failed(code) => host_log!(
                Category::BankOp,
                Level::Warn,
                "bank hints: save failed why={} path={}: {code}",
                pending.why,
                hint.path.display()
            ),
        }
    }

    /// A save point: submit the memory's unsaved rows, if any.
    fn save(&self, why: &'static str) -> Saved {
        let Some(hint) = &self.hint else {
            return Saved::Clean;
        };
        // A settlement that already landed is applied first, so a clean
        // memory is not queued again.
        self.apply_published();
        // The rows are taken and submitted under one read guard (a UI read
        // runs beside it): the submission is nonblocking, and holding the
        // guard across it keeps submissions in generation order when two
        // slots share the account.
        let memory = self.memory().read();
        if !memory.dirty() {
            return Saved::Clean;
        }
        hint.submit(&memory, self.memory.observation.load(Relaxed), why)
    }

    /// The slot thread is leaving: submit what is pending and wait until
    /// that request — or, when a newer document of the account replaced
    /// it, the request that did, whichever slot sent it — is durable,
    /// bounded by `timeout`. A store the service had to read again (cold)
    /// is read within the same bound and the rows submitted once more.
    /// `true` when the rows the slot last observed, or newer ones, were
    /// durable before it left.
    fn finish_within(&self, timeout: Duration) -> bool {
        let Some(hint) = &self.hint else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        let mut hydrated = false;
        let pending = loop {
            match self.save("slot exit") {
                Saved::Clean => return true,
                Saved::Submitted(pending) => break pending,
                Saved::Refused(ErrorCode::NotReady { .. }) if !hydrated => {
                    hydrated = true;
                    let left = deadline.saturating_duration_since(Instant::now());
                    if hint
                        .port
                        .service
                        .readback_lease(hint.port.binding.identity(), left)
                        .is_err()
                    {
                        return false;
                    }
                }
                Saved::Refused(_) => return false,
            }
        };
        let left = deadline.saturating_duration_since(Instant::now());
        let durable = hint.port.service.wait_durable(pending.request, left);
        self.apply_published();
        match durable {
            Durability::Durable(_) => true,
            Durability::Pending => {
                host_log!(
                    Category::BankOp,
                    Level::Warn,
                    "bank hints: slot exit left a save in flight after {}s path={}",
                    timeout.as_secs(),
                    hint.path.display()
                );
                false
            }
            Durability::NotDurable(settlement) => {
                host_log!(
                    Category::BankOp,
                    Level::Warn,
                    "bank hints: slot exit save did not reach the disk ({settlement:?}) path={}",
                    hint.path.display()
                );
                false
            }
            Durability::Forgotten => {
                host_log!(
                    Category::BankOp,
                    Level::Warn,
                    "bank hints: slot exit save outcome is no longer held path={}",
                    hint.path.display()
                );
                false
            }
        }
    }
}

/// Saves the slot's pending observations when the slot thread leaves,
/// however it leaves (a Stop while parked at the title never reaches the
/// session boundary), and waits for the service, bounded by
/// [`EXIT_SAVE_TIMEOUT`].
pub(crate) struct ExitSave<'a>(pub(crate) &'a SlotBankMemory);

impl Drop for ExitSave<'_> {
    fn drop(&mut self) {
        self.0.finish_within(EXIT_SAVE_TIMEOUT);
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

