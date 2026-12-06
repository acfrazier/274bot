//! Per-isolate step-machine host.
//!
//! A step machine owns one multi-tick behavior in Rust; JS starts it with one native call and
//! awaits one completion. Families implement `Family` and are listed in `FAMILIES`; `begin`
//! validates args and emits the first ops, `step` reads the scene and emits or calls, and optional
//! `abort`/`release` hooks clean up a dropped row or armed host work.
//!
//! # Lifecycle
//!
//! - **Start** holds callbacks, runs `begin` synchronously, and optionally kicks the row once inside
//!   the caller's turn; ops emitted on a held tick are dropped.
//! - **Step** runs once per eligible tick, before that tick's other JS; ops join the batch in emit
//!   order.
//! - **Changed evidence** drives opted-in families once per distinct evidence sequence, without a
//!   new tick.
//! - **Callbacks** use one path with a microtask checkpoint on tick steps, at most `CALLS_PER_TICK`
//!   per row per tick; a throw rejects the `runMachine` await.
//! - **Synchronous asks** run inline, never awaited, at most `ASKS_PER_STEP`; a throw fails the row.
//! - **Completion** settles the JS await exactly once, in the tick's pump or the machine-only settle.
//! - **ResetSession, ended** aborts rows and settles their awaits `aborted`; **reconnect** resets
//!   nothing and resumes the chain on the relogged session's first tick.
//! - **Pause / guardian hold** freezes rows and clocks; **Stop** drops every row and op.
//!
//! JS sees one envelope per start: `done`, `refused` or `aborted`; a `Fail` outcome rejects the
//! `runMachine` promise with its `Thrown`.

mod api;
mod bank_access;
mod bank_child;
mod bank_family;
mod bank_fields;
mod bank_immediate;
mod bank_location;
mod bank_start;
mod bank_values;
mod begin;
mod cx;
mod drive;
mod family;
mod host;
mod host_lineage;
mod host_ops;
mod host_reset;
mod host_revoke;
mod host_rows;
mod host_walk;
mod lifecycle;
mod ops;
mod pass;
mod registry;
mod row;
mod seat_batch;
mod seat_result;
mod seat_start;
mod snapshot;
mod start;
#[cfg(test)]
mod tests;
mod walking;

pub(crate) use api::*;
pub(crate) use bank_child::NativeBankChild;
pub(crate) use begin::capture_push;
pub(crate) use cx::*;
pub(crate) use family::*;
pub(crate) use host::{next_handle, set_execution};
pub(crate) use lifecycle::*;
pub(crate) use ops::*;
pub(crate) use pass::SteppedRows;
pub(crate) use registry::{bank_transfer_busy, callbacks_of, kick_on_start, live};
pub(crate) use seat_batch::{has_pending_seat_batch, with_seat_batch};
pub(crate) use seat_start::CapturedLineage;
pub(crate) use snapshot::on_snapshot;
pub(crate) use start::start_with_parent;
pub(crate) use walking::{set_walking_publication, user_move_intent_seq, WalkingOwnership};
