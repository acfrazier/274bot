//! Owned-root quest-journal machine: `api.questJournalBegin` plus one awaited
//! `api.questJournalRun`.
//!
//! One token per isolate over the posted quest row and the paired main-modal
//! texts. The JS wrapper only validates begin/run arguments and awaits the
//! machine. Rust reads the isolate scene, emits the one `if-button` and
//! `close-modal`, and owns the token, acquisition, close and frozen clock.
//!
//! The pair is the only occupancy fact. The closed start is the explicit
//! `{ root: -1, texts: [] }` the host posted; an omitted pair is not free,
//! `main_modal_id` is not a second closed definition, and the closed pair is
//! never acquired.
//!
//! One `if-button` per token, one `close-modal` per token. Begin of another
//! name cancels the live token and emits no verb for it; the same name is
//! `busy`. Reset and a generation bump abort the token. Pause and hold freeze
//! this machine's own clock, so a frozen call emits no verb and does not burn
//! the acquisition window. There is no Stop arm and nothing is enqueued from
//! `onStop`.

mod journal;
mod lease;
mod runtime;

pub use journal::QuestJournal;
pub use lease::CompatJournalLease;
pub use runtime::{bind_compat_runtime, dispatch, on_hold, on_pause, on_reset, on_resume, on_stop};

/// Frozen observation window: the click has to produce a paired post whose
/// root is not `-1`, and a dispatched close has to produce an explicit closed
/// pair, inside this window. Otherwise the token is `modal-timeout`. This is
/// the journal machine's own window — it is not
/// `modals::CLOSE_TIMEOUT_MS` — and the public timeout is `modal-timeout`, not
/// `timeout`.
pub(crate) const ACQUIRE_TIMEOUT_MS: u64 = 3_000;
