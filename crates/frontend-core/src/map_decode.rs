//! Revision-fenced WalkTo tile decode requests over the shared WorkAdmission worker.

use std::fmt;
use std::sync::Arc;

use api::identity::{
    Cancellation, IdentityError, PublishSequence, Scope, Settlement, WorkIdentity,
};
use api::process_condition::{ProcessConditions, UnavailableTerminal};
use api::work::{
    CooperativeViolation, InputRevision, JobError, JobSettlement, LedgerError, SubmissionRefusal,
    WorkAdmission, WorkCharge, WorkFamily, WorkFamilySpec, WorkTicket,
};
use host_play::map_bind::{
    WalkMapDecodeFailure, WalkMapDecodeJob, WALK_MAP_DECODE_INPUT_OVERHEAD,
    WALK_MAP_DECODE_PNG_LIMIT, WALK_MAP_DECODE_SCRATCH_LIMIT,
};
use nav_planner::map::identity::ImageIdentity;
use nav_planner::map::spatial::{TileKey, TILE_RGBA_BYTES};
use script::work_admission::{WorkService, WorkStartError};

struct DecodeDemand {
    generation: u64,
    revision: InputRevision,
    image: ImageIdentity,
    key: TileKey,
    png: Arc<[u8]>,
}

struct DecodeSpec;

impl WorkFamilySpec for DecodeSpec {
    const FAMILY: WorkFamily = WorkFamily::WalkMapDecode;
    type Input = DecodeDemand;
    type Output = Vec<u8>;
    type Error = WalkMapDecodeFailure;
    type Phase = api::work::WalkMapDecodePhase;

    fn revision(input: &Self::Input) -> InputRevision {
        input.revision
    }

    fn charge(input: &Self::Input) -> WorkCharge {
        let input_bytes = input
            .png
            .len()
            .saturating_add(WALK_MAP_DECODE_INPUT_OVERHEAD);
        // This charge bounds each accepted decode job's PNG input, scratch, and RGBA result.
        WorkCharge::new(
            input_bytes,
            WALK_MAP_DECODE_SCRATCH_LIMIT,
            TILE_RGBA_BYTES,
            0,
        )
    }

    fn map_cancellation(reason: Cancellation) -> Cancellation {
        reason
    }
}

struct ActiveDecode {
    // WorkTicket has a function-pointer marker, so store its identity and
    // revision. Rebuild the exact typed ticket for each service call.
    identity: WorkIdentity,
    generation: u64,
    revision: InputRevision,
    image: ImageIdentity,
    key: TileKey,
    png_bytes: usize,
    stale: bool,
}

/// Typed decode refusal. Every variant carries only a Copy protocol value or
/// scalar code, so callers can match it without retaining an error source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WalkMapDecodeError {
    #[error("{0}")]
    ServiceStart(WorkStartError),
    #[error("{0}")]
    Identity(IdentityError),
    #[error("{0}")]
    Admission(SubmissionRefusal),
    #[error("{0}")]
    Ledger(LedgerError),
    #[error("{}", .0.operator_text())]
    Unavailable(UnavailableTerminal),
    #[error("walk map decode cancelled: {0:?}")]
    Cancelled(Cancellation),
    #[error("{0}")]
    Cooperation(CooperativeViolation),
    #[error("{0}")]
    Decode(WalkMapDecodeFailure),
    #[error("background work job failed internally")]
    FailedInternally,
    #[error("walk map decode revision exhausted")]
    RevisionExhausted,
}

/// One successfully consumed decode result. The pixel buffer is transferred
/// to its upload owner and is never cloned.
pub struct WalkMapDecodeResult {
    generation: u64,
    image: ImageIdentity,
    key: TileKey,
    rgba: Vec<u8>,
}

impl WalkMapDecodeResult {
    /// Renderer generation that requested these pixels.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Exact cache identity that supplied the PNG.
    pub const fn image_identity(&self) -> ImageIdentity {
        self.image
    }

    /// Tile key associated with the decoded pixels.
    pub const fn key(&self) -> TileKey {
        self.key
    }

    /// Move the sole RGBA allocation to the panel upload owner.
    pub fn into_rgba(self) -> Vec<u8> {
        self.rgba
    }
}

impl fmt::Debug for WalkMapDecodeResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WalkMapDecodeResult")
            .field("generation", &self.generation)
            .field("image", &self.image)
            .field("key", &self.key)
            .field("rgba_bytes", &self.rgba.len())
            .finish()
    }
}

/// One renderer's bounded WorkAdmission request state: at most one accepted
/// ticket and one replaceable caller-owned pending PNG.
pub struct WalkMapDecodeController {
    context: Option<(u64, ImageIdentity)>,
    active: Option<ActiveDecode>,
    pending: Option<DecodeDemand>,
    latest: Option<(u64, InputRevision, ImageIdentity, TileKey)>,
    next_revision: u64,
    full_capacity: Option<PublishSequence>,
    #[cfg(feature = "test-support")]
    held_ticket_count: usize,
}

/// The outcome of [`WalkMapDecodeController::pending_submission`]: `Ok(None)`
/// when nothing should be submitted, `Err` when the identity could not be
/// minted, or the `(sequence, submission)` pair to settle.
type PendingSubmission = Result<
    Option<(
        PublishSequence,
        Result<WorkTicket<DecodeSpec>, api::work::Refused<WalkMapDecodeJob>>,
    )>,
    WalkMapDecodeError,
>;

impl WalkMapDecodeController {
    /// Empty controller. It starts no worker until an explicit tile demand.
    pub const fn new() -> Self {
        Self {
            context: None,
            active: None,
            pending: None,
            latest: None,
            next_revision: 1,
            full_capacity: None,
            #[cfg(feature = "test-support")]
            held_ticket_count: 0,
        }
    }

    /// Queue or submit one immutable PNG. A new tile replaces the sole pending
    /// demand and cancels a different accepted tile without waiting for it.
    pub fn request(
        &mut self,
        generation: u64,
        image: ImageIdentity,
        key: TileKey,
        png: Arc<[u8]>,
    ) -> Result<(), WalkMapDecodeError> {
        self.set_context(generation, image);
        if self.is_requested(generation, image, key) {
            return Ok(());
        }
        if png.len() > WALK_MAP_DECODE_PNG_LIMIT {
            self.cancel_active();
            self.pending = None;
            self.latest = None;
            self.full_capacity = None;
            return Err(WalkMapDecodeError::Decode(
                WalkMapDecodeFailure::PngBytesLimit,
            ));
        }
        let Some(next_revision) = self.next_revision.checked_add(1) else {
            self.cancel_active();
            self.pending = None;
            self.latest = None;
            self.full_capacity = None;
            return Err(WalkMapDecodeError::RevisionExhausted);
        };
        let revision = InputRevision::new(self.next_revision);
        self.next_revision = next_revision;
        if self.active.as_ref().is_some_and(|active| !active.stale) {
            self.cancel_active();
        }
        self.latest = Some((generation, revision, image, key));
        self.pending = Some(DecodeDemand {
            generation,
            revision,
            image,
            key,
            png,
        });
        self.full_capacity = None;
        if self.active.is_none() {
            if let Err(error) = self.try_submit_pending() {
                self.pending = None;
                self.latest = None;
                self.full_capacity = None;
                return Err(error);
            }
        }
        Ok(())
    }

    /// Retry a Full demand only after a capacity publication changes.
    pub fn retry_pending(&mut self) -> Result<(), WalkMapDecodeError> {
        self.try_submit_pending()
    }

    /// Poll without waiting. A completed current result is consumed exactly
    /// once; stale terminals are consumed and dropped before pending work is
    /// submitted.
    pub fn poll(&mut self) -> Option<Result<WalkMapDecodeResult, WalkMapDecodeError>> {
        if self.active.is_none() {
            if let Err(error) = self.try_submit_pending() {
                self.clear_demand();
                return Some(Err(error));
            }
        }
        let active = self.active.as_ref()?;
        let ticket = WorkTicket::<DecodeSpec>::new(active.identity, active.revision);
        let shared = match WorkService::shared() {
            Ok(shared) => shared,
            Err(error) => return Some(Err(WalkMapDecodeError::ServiceStart(error))),
        };
        let settlement = match consume_published_terminal(&shared, &ticket) {
            Ok(Some(settlement)) => settlement,
            Ok(None) => return None,
            Err(error) => return self.finish_ledger_error(error),
        };
        let active = self.active.take()?;
        #[cfg(feature = "test-support")]
        self.release_ticket_for_test();
        self.full_capacity = None;
        let current = !active.stale
            && self.context == Some((active.generation, active.image))
            && self.latest == Some((active.generation, active.revision, active.image, active.key));
        if !current {
            drop(settlement);
            return self.retry_after_stale_terminal();
        }
        Some(decode_settlement(active, settlement))
    }

    /// Active request envelope, including a stale ticket that is still
    /// settling in WorkAdmission.
    pub fn active_request(&self) -> Option<(u64, ImageIdentity, TileKey)> {
        self.active
            .as_ref()
            .map(|active| (active.generation, active.image, active.key))
    }

    /// The sole retained Full demand, if any.
    pub fn pending_request(&self) -> Option<(u64, ImageIdentity, TileKey)> {
        self.pending
            .as_ref()
            .map(|pending| (pending.generation, pending.image, pending.key))
    }

    /// Whether this exact tile is already active or retained as demand.
    pub fn is_requested(&self, generation: u64, image: ImageIdentity, key: TileKey) -> bool {
        self.active.as_ref().is_some_and(|active| {
            !active.stale
                && active.generation == generation
                && active.image == image
                && active.key == key
        }) || self.pending.as_ref().is_some_and(|pending| {
            pending.generation == generation && pending.image == image && pending.key == key
        })
    }

    /// Whether an accepted ticket is still awaiting its terminal.
    pub fn has_active(&self) -> bool {
        self.active.is_some()
    }
    /// Number of accepted tickets still in this controller's custody.
    #[cfg(feature = "test-support")]
    pub fn held_ticket_count_for_test(&self) -> usize {
        self.held_ticket_count
    }

    #[cfg(feature = "test-support")]
    fn release_ticket_for_test(&mut self) {
        assert!(
            self.held_ticket_count > 0,
            "controller released an untracked decode ticket"
        );
        self.held_ticket_count -= 1;
    }

    /// Whether this controller owns accepted or pending decode work.
    pub fn is_busy(&self) -> bool {
        self.active.is_some() || self.pending.is_some()
    }

    /// Bounded staging custody: active input plus its reserved RGBA result,
    /// and the one caller-owned pending PNG.
    pub fn staging_bytes(&self) -> usize {
        self.active
            .as_ref()
            .map_or(0, |active| active.png_bytes + TILE_RGBA_BYTES)
            + self.pending.as_ref().map_or(0, |pending| pending.png.len())
    }

    /// Cancel an accepted tile that is no longer the visible demand. Its
    /// terminal remains owned until the WorkAdmission worker returns.
    pub fn cancel_active(&mut self) {
        let ticket = self
            .active
            .as_ref()
            .filter(|active| !active.stale)
            .map(|active| WorkTicket::<DecodeSpec>::new(active.identity, active.revision));
        if let Some(ticket) = ticket {
            if let Ok(shared) = WorkService::shared() {
                let _ = shared.lock().cancel(ticket, Cancellation::Superseded);
            }
            if let Some(active) = self.active.as_mut() {
                active.stale = true;
            }
            if self.pending.is_none() {
                self.latest = None;
            }
        }
    }

    /// Drop the one replaceable pending demand.
    pub fn discard_pending(&mut self) {
        self.pending = None;
        self.full_capacity = None;
        if self.active.as_ref().is_none_or(|active| active.stale) {
            self.latest = None;
        }
    }

    /// Invalidate the current generation/image and abandon any accepted result
    /// custody without waiting for the worker.
    pub fn invalidate(&mut self) {
        if let Some(mut active) = self.active.take() {
            active.stale = true;
            match WorkService::shared() {
                Ok(shared) => {
                    let _ = shared.lock().abandon(
                        WorkTicket::<DecodeSpec>::new(active.identity, active.revision),
                        Cancellation::ScopeInvalidated,
                    );
                    #[cfg(feature = "test-support")]
                    self.release_ticket_for_test();
                }
                Err(_) => self.active = Some(active),
            }
        }
        self.context = None;
        self.pending = None;
        self.latest = None;
        self.full_capacity = None;
    }

    fn set_context(&mut self, generation: u64, image: ImageIdentity) {
        if self
            .context
            .is_some_and(|context| context != (generation, image))
        {
            self.invalidate();
        }
        self.context = Some((generation, image));
    }

    fn try_submit_pending(&mut self) -> Result<(), WalkMapDecodeError> {
        if self.active.is_some() || self.pending.is_none() {
            return Ok(());
        }
        let shared = match WorkService::shared() {
            Ok(shared) => shared,
            Err(error) => {
                self.clear_demand();
                return Err(WalkMapDecodeError::ServiceStart(error));
            }
        };
        let Some((sequence, submission)) = self.pending_submission(&shared)? else {
            return Ok(());
        };
        match submission {
            Ok(ticket) => {
                self.accept_ticket(ticket);
                Ok(())
            }
            Err(refused) => self.handle_refusal(refused, sequence),
        }
    }

    /// Drop the retained demand and the capacity memory with it.
    fn clear_demand(&mut self) {
        self.pending = None;
        self.latest = None;
        self.full_capacity = None;
    }

    /// Mint an identity and submit the retained demand under the shared
    /// service: `Ok(None)` when nothing should be submitted (capacity already
    /// full, or the demand vanished), `Err` when the identity could not be
    /// minted, or the `(sequence, submission)` pair to settle.
    fn pending_submission(
        &mut self,
        shared: &parking_lot::Mutex<WorkService>,
    ) -> PendingSubmission {
        let mut admitted = shared.lock();
        let sequence = admitted.publications().capacity().sequence();
        if self.full_capacity == Some(sequence) {
            return Ok(None);
        }
        let identity = match admitted.mint_identity(Scope::Process, None) {
            Ok(identity) => identity,
            Err(error) => {
                self.clear_demand();
                return Err(WalkMapDecodeError::Identity(error));
            }
        };
        let conditions = ProcessConditions::new(admitted.incarnation());
        let Some(pending) = self.pending.as_ref() else {
            return Ok(None);
        };
        let job = WalkMapDecodeJob::new(Arc::clone(&pending.png));
        let submission = admitted.try_submit::<DecodeSpec, _>(identity, pending, job, &conditions);
        Ok(Some((sequence, submission)))
    }

    /// Record the accepted ticket as the active decode and clear the
    /// capacity memory.
    fn accept_ticket(&mut self, ticket: WorkTicket<DecodeSpec>) {
        let pending = self.pending.take().expect("accepted pending demand");
        self.active = Some(ActiveDecode {
            identity: ticket.identity(),
            generation: pending.generation,
            revision: ticket.revision(),
            image: pending.image,
            key: pending.key,
            png_bytes: pending.png.len(),
            stale: false,
        });
        #[cfg(feature = "test-support")]
        {
            self.held_ticket_count += 1;
        }
        self.full_capacity = None;
    }

    /// Settle one refused submission: a full service remembers the capacity
    /// and keeps the demand; any other refusal drops it.
    fn handle_refusal(
        &mut self,
        refused: api::work::Refused<WalkMapDecodeJob>,
        sequence: PublishSequence,
    ) -> Result<(), WalkMapDecodeError> {
        let (refusal, job) = refused.into_parts();
        drop(job);
        if refusal == SubmissionRefusal::Full {
            self.full_capacity = Some(sequence);
            Ok(())
        } else {
            self.clear_demand();
            Err(WalkMapDecodeError::Admission(refusal))
        }
    }

    fn finish_ledger_error(
        &mut self,
        error: LedgerError,
    ) -> Option<Result<WalkMapDecodeResult, WalkMapDecodeError>> {
        let Some(active) = self.active.take() else {
            return Some(Err(WalkMapDecodeError::Ledger(error)));
        };
        let stale = active.stale;
        match WorkService::shared() {
            Ok(shared) => {
                let _ = shared.lock().abandon(
                    WorkTicket::<DecodeSpec>::new(active.identity, active.revision),
                    Cancellation::ScopeInvalidated,
                );
                #[cfg(feature = "test-support")]
                self.release_ticket_for_test();
            }
            Err(_) => {
                self.active = Some(active);
                return Some(Err(WalkMapDecodeError::Ledger(error)));
            }
        }
        if stale {
            self.retry_after_stale_terminal()
        } else {
            self.pending = None;
            self.latest = None;
            self.full_capacity = None;
            Some(Err(WalkMapDecodeError::Ledger(error)))
        }
    }

    fn retry_after_stale_terminal(
        &mut self,
    ) -> Option<Result<WalkMapDecodeResult, WalkMapDecodeError>> {
        self.full_capacity = None;
        match self.try_submit_pending() {
            Ok(()) => None,
            Err(error) => {
                self.pending = None;
                self.latest = None;
                Some(Err(error))
            }
        }
    }
}

/// Consume the published terminal for `ticket`: the settlement when the
/// terminal is published, `Ok(None)` when it is not yet, or the ledger error.
fn consume_published_terminal(
    shared: &parking_lot::Mutex<WorkService>,
    ticket: &WorkTicket<DecodeSpec>,
) -> Result<Option<JobSettlement<DecodeSpec>>, LedgerError> {
    let mut admitted = shared.lock();
    match admitted
        .borrow_terminal(ticket)
        .map(|terminal| terminal.is_some())
    {
        Ok(true) => admitted.consume(ticket).map(Some),
        Ok(false) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The decode result for one consumed settlement: the pixels on completion,
/// the typed family error on failure, the neutral reason on cancellation.
fn decode_settlement(
    active: ActiveDecode,
    settlement: JobSettlement<DecodeSpec>,
) -> Result<WalkMapDecodeResult, WalkMapDecodeError> {
    match settlement {
        Settlement::Completed(rgba) => Ok(WalkMapDecodeResult {
            generation: active.generation,
            image: active.image,
            key: active.key,
            rgba,
        }),
        Settlement::Failed(JobError::Family(error)) => Err(WalkMapDecodeError::Decode(error)),
        Settlement::Failed(JobError::FailedInternally) => Err(WalkMapDecodeError::FailedInternally),
        Settlement::Failed(JobError::Cooperation(error)) => {
            Err(WalkMapDecodeError::Cooperation(error))
        }
        Settlement::Failed(JobError::Unavailable(error)) => {
            Err(WalkMapDecodeError::Unavailable(error))
        }
        Settlement::Cancelled(reason) => Err(WalkMapDecodeError::Cancelled(reason)),
    }
}

impl Default for WalkMapDecodeController {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WalkMapDecodeController {
    fn drop(&mut self) {
        self.invalidate();
    }
}
