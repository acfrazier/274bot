//! Identity and time envelope (F0 item 1: contract §26 §1 item 1, B03
//! "Identity envelope", §25 R5-1.2 `RequestId` namespace).
//!
//! Frozen here:
//!
//! - the identities and their nesting: a [`SlotKey`] (one slot worker
//!   lifetime) contains [`SessionKey`]s (one game session each) and
//!   [`RunKey`]s (one operator run each, stamped with the session it currently
//!   executes in); an [`ExecutionId`] is the machine or isolate that happens
//!   to implement a run; a [`RequestId`] names one request inside its
//!   namespace; a [`ProcessIncarnation`] names one process start;
//! - exhaustion: every generation and sequence advances by a checked add and
//!   refuses with [`IdentityError::Exhausted`] instead of wrapping or reusing
//!   a value, leaving its state as it was;
//! - generation checks: [`Fence`] admits only the completion stamped with the
//!   current identity, [`Scope::contains`] checks nesting agreement,
//!   [`Terminal`] publishes once and is consumed once;
//! - publish-before-notify: [`Publication::publish`] makes the new state
//!   readable before it calls the [`Notifier`], and a [`Notice`] carries only
//!   identity and a sequence, never a payload or a wake primitive;
//! - the time domains, kept as distinct types: an absolute monotonic
//!   [`Deadline`], pausable [`ActiveTime`] from an [`ActiveClock`],
//!   [`ProcessTime`] elapsed since the [`ProcessOrigin`] of this incarnation,
//!   and a durable wall-clock [`DurableTimestamp`].
//!
//! Nothing here is a transport token, park or retirement type; those are
//! T1-internal (§24 G1).
//!
//! Today's representations (recorded for the T1/T2 activation that migrates
//! them): the slot incarnation is `SlotScript.incarnation: u64` with `0` for
//! "unbound" (`crates/script/src/slot.rs:164`), minted by
//! `crates/host-play/src/script_runtime.rs:84-92`; the session epoch is
//! `SlotScript.work_epoch` (`slot.rs:242`, `wrapping_add`), published into
//! `RunKey.session` by `rekey_session`; the execution generation is
//! `SlotScript.runtime_generation` (`slot.rs:257`, `wrapping_add`); request
//! ids are the native ledger's `NonZeroU64` cursor
//! (`crates/script/src/native/ledger.rs:132`) and the adapter `Handle`
//! (`crates/script/src/machine.rs:148`); the active clock lived in
//! `crates/script/src/native/ledger.rs` and moved here unchanged.

use std::fmt;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;

use crate::selected::RunKey;

mod fence;
mod keys;
mod kinds;
mod publication;
mod scope;
mod terminal;
mod time;

pub use fence::*;
pub use keys::*;
pub use kinds::*;
pub use publication::*;
pub use scope::*;
pub use terminal::*;
pub use time::*;
