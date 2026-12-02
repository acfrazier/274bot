//! One process validation coordinator. Its bounded queue and single seat
//! prevent a refresh from starting an isolate per card or per window.

use super::{IsolateLoad, LoadIsolate, LoadIsolateError, Ready, JOIN_TIMEOUT, VALIDATION_TIMEOUT};
use crate::library::store::PreparedCard;
use script::surface::StopCompletion;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

const QUEUE_CAP: usize = 16;
const SOURCE_CAP: usize = 4 * 1024 * 1024;
const SIBLING_CAP: usize = 32;
const INPUT_CAP: usize = 8 * 1024 * 1024;
/// Maximum number of cards in one validation batch.
pub const MAX_VALIDATION_BATCH_CARDS: usize = 256;
const BATCH_BYTES_CAP: usize = 16 * 1024 * 1024;

pub(super) type Batch = Vec<(PreparedCard, CardValidation)>;

/// One card's result in a bounded validation batch.
///
/// The coordinator reports [`Validated`](Self::Validated) or
/// [`Failed`](Self::Failed). A caller supplies
/// [`NotChecked`](Self::NotChecked) for a card that cannot fit one batch
/// at all and that the release it follows loaded without validation.
#[derive(Debug)]
pub enum CardValidation {
    /// The card's isolate setup settled Ready.
    Validated,
    /// The card is larger than the per-card caps of one validation batch.
    /// The release/0.2.9 catalog import applied cards without this check,
    /// so the caller loads it unchecked.
    NotChecked,
    /// The card failed validation and does not load.
    Failed(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ValidationError {
    #[error(transparent)]
    Platform(#[from] LoadIsolateError),
    #[error("validation batch exceeds the card limit")]
    CardLimit,
    #[error("validation batch exceeds the byte limit")]
    ByteLimit,
    #[error("validation coordinator: {0}")]
    Coordinator(String),
    #[error("validation coordinator unavailable")]
    Unavailable,
}
/// Return the largest prefix that fits one bounded validation batch.
pub fn validation_batch_prefix_len(cards: &[PreparedCard]) -> Result<usize, ValidationError> {
    let mut bytes = 0usize;
    for (index, card) in cards.iter().take(MAX_VALIDATION_BATCH_CARDS).enumerate() {
        let Some(card_bytes) = validation_card_bytes(card) else {
            return if index == 0 {
                Err(ValidationError::ByteLimit)
            } else {
                Ok(index)
            };
        };
        let Some(batch_bytes) = bytes.checked_add(card_bytes) else {
            return if index == 0 {
                Err(ValidationError::ByteLimit)
            } else {
                Ok(index)
            };
        };
        if batch_bytes > BATCH_BYTES_CAP {
            return if index == 0 {
                Err(ValidationError::ByteLimit)
            } else {
                Ok(index)
            };
        }
        bytes = batch_bytes;
    }
    Ok(cards.len().min(MAX_VALIDATION_BATCH_CARDS))
}

fn validation_card_bytes(card: &PreparedCard) -> Option<usize> {
    if card.card.js.len() > SOURCE_CAP || card.siblings.len() > SIBLING_CAP {
        return None;
    }
    let bytes = card
        .siblings
        .iter()
        .try_fold(card.card.js.len(), |sum, (name, js)| {
            sum.checked_add(name.len())?.checked_add(js.len())
        })?;
    (bytes <= INPUT_CAP).then_some(bytes)
}

/// Whether one card fits the per-card validation caps on its own. A card
/// that does not cannot be validated in any batch, so its caller decides
/// whether to load it unchecked.
pub fn validation_card_fits(card: &PreparedCard) -> bool {
    validation_card_bytes(card).is_some()
}

/// Owning reload receipt. A full bounded queue leaves this one transaction
/// here for a later non-blocking poll. Dropping it cancels pending or queued
/// work.
pub struct ValidationBatch {
    receiver: Receiver<Batch>,
    cancelled: Arc<AtomicBool>,
    pending: RefCell<Option<Job>>,
}

impl ValidationBatch {
    pub fn try_recv(&self) -> Result<Batch, TryRecvError> {
        let seat = SEAT.as_ref().map_err(|_| TryRecvError::Disconnected)?;
        self.try_recv_on(seat)
    }

    fn try_recv_on(&self, seat: &SyncSender<Job>) -> Result<Batch, TryRecvError> {
        try_admit_pending(seat, &self.pending)?;
        self.receiver.try_recv()
    }
}

fn try_admit_pending(
    seat: &SyncSender<Job>,
    pending: &RefCell<Option<Job>>,
) -> Result<(), TryRecvError> {
    let Some(job) = pending.borrow_mut().take() else {
        return Ok(());
    };
    match seat.try_send(job) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(job)) => {
            pending.replace(Some(job));
            Err(TryRecvError::Empty)
        }
        Err(TrySendError::Disconnected(_)) => Err(TryRecvError::Disconnected),
    }
}

impl Drop for ValidationBatch {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct Job {
    cards: Vec<PreparedCard>,
    game_data: Arc<api::game_data::SelectedGameData>,
    named_banks: Arc<api::named_banks::NamedBankFacts>,
    reply: mpsc::Sender<Batch>,
    cancelled: Arc<AtomicBool>,
}

static SEAT: LazyLock<Result<SyncSender<Job>, String>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::sync_channel(QUEUE_CAP);
    std::thread::Builder::new()
        .name("js-validation-coordinator".into())
        .spawn(move || run(rx))
        .map_err(|error| error.to_string())?;
    Ok(tx)
});

/// Submit one complete reload validation transaction without a per-reload
/// thread. A full worker queue leaves the batch on its receipt for a later
/// non-blocking poll; results return in input order.
pub(super) fn validate_batch(
    cards: Vec<PreparedCard>,
    game_data: Arc<api::game_data::SelectedGameData>,
    named_banks: Arc<api::named_banks::NamedBankFacts>,
) -> Result<ValidationBatch, ValidationError> {
    super::super::platform::require_v8_platform()?;
    if cards.len() > MAX_VALIDATION_BATCH_CARDS {
        return Err(ValidationError::CardLimit);
    }
    let bytes = cards.iter().try_fold(0usize, |sum, card| {
        let card_bytes = validation_card_bytes(card)?;
        let batch_bytes = sum.checked_add(card_bytes)?;
        (batch_bytes <= BATCH_BYTES_CAP).then_some(batch_bytes)
    });
    if bytes.is_none() {
        return Err(ValidationError::ByteLimit);
    }
    let seat = SEAT
        .as_ref()
        .map_err(|error| ValidationError::Coordinator(error.clone()))?;
    let (reply, receiver) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let pending = match seat.try_send(Job {
        cards,
        game_data,
        named_banks,
        reply,
        cancelled: Arc::clone(&cancelled),
    }) {
        Ok(()) => None,
        Err(TrySendError::Full(job)) => Some(job),
        Err(TrySendError::Disconnected(_)) => return Err(ValidationError::Unavailable),
    };
    Ok(ValidationBatch {
        receiver,
        cancelled,
        pending: RefCell::new(pending),
    })
}

fn run(rx: Receiver<Job>) {
    // Validation admission stays occupied through a credited quarantine.
    let mut retiring: Option<Receiver<StopCompletion>> = None;
    for job in rx {
        if job.cancelled.load(Ordering::Acquire) {
            continue;
        }
        if retiring_pending(&mut retiring) {
            refuse(job, "validation isolate is still retiring");
            continue;
        }
        let Job {
            cards,
            game_data,
            named_banks,
            reply,
            cancelled,
        } = job;
        let mut results = Vec::with_capacity(cards.len());
        for card in cards {
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            let outcome = if retiring_pending(&mut retiring) {
                Err("validation isolate is still retiring".into())
            } else {
                validate_one(
                    card.card.js.clone(),
                    std::sync::Arc::from(card.card.name.as_str()),
                    card.card.checked,
                    card.siblings.clone(),
                    Arc::clone(&game_data),
                    Arc::clone(&named_banks),
                    &mut retiring,
                )
            }
            .map_err(|error| format!("prepare {}: {error}", card.card.name));
            results.push((
                card,
                match outcome {
                    Ok(()) => CardValidation::Validated,
                    Err(error) => CardValidation::Failed(error),
                },
            ));
        }
        let _ = reply.send(results);
    }
}

fn retiring_pending(retiring: &mut Option<Receiver<StopCompletion>>) -> bool {
    match retiring.as_ref().map(|done| done.try_recv()) {
        Some(Ok(_)) => {
            *retiring = None;
            false
        }
        // The supervisor sends a receipt only after physical join. A closed
        // receipt channel is not evidence that the isolate joined.
        Some(Err(TryRecvError::Empty | TryRecvError::Disconnected)) => true,
        None => false,
    }
}

fn refuse(job: Job, reason: &str) {
    let rows = job
        .cards
        .into_iter()
        .map(|card| {
            let error = format!("prepare {}: {reason}", card.card.name);
            (card, CardValidation::Failed(error))
        })
        .collect();
    let _ = job.reply.send(rows);
}

fn validate_one(
    js: String,
    card_name: std::sync::Arc<str>,
    checked: crate::library::prepare::CheckedLoad,
    siblings: Vec<(String, String)>,
    game_data: Arc<api::game_data::SelectedGameData>,
    named_banks: Arc<api::named_banks::NamedBankFacts>,
    retiring: &mut Option<Receiver<StopCompletion>>,
) -> Result<(), String> {
    let isolate = LoadIsolate::spawn_inner(
        IsolateLoad {
            js,
            card_name,
            checked,
            siblings,
            game_data: Some(game_data),
            named_banks,
            wilderness_rules: script::surface::no_wilderness(),
            execution: None,
            local_state: None,
        },
        #[cfg(feature = "memory-profile")]
        None,
    )
    .map_err(|error| error.to_string())?;
    let result = match isolate.resolve_setup(Some(Instant::now() + VALIDATION_TIMEOUT)) {
        Ready::Ready => Ok(()),
        Ready::Failed(error) => Err(error),
        Ready::Pending => Err("validation setup did not settle".into()),
    };
    let (done_tx, done_rx) = mpsc::channel();
    isolate.retire(false, true, done_tx);
    match done_rx.recv_timeout(JOIN_TIMEOUT + Duration::from_millis(250)) {
        Ok(_) => result,
        Err(_) => {
            // Setup readiness is the validation result. Keep the seat
            // quarantined until join, but do not turn a ready card into a
            // validation failure merely because teardown is still pending.
            *retiring = Some(done_rx);
            result
        }
    }
}
