//! Shared Instant pause/hold deadline clock for load-gated task runtimes.
//!
//! One instance per task. Freeze captures `Instant::now`; thaw adds
//! `saturating_duration_since` to `deadline` only. Session `watchdog` is
//! isolate recovery and is not this type. Abort/reset must clear `deadline`
//! only — pause/hold/`frozen_at` stay on the instance.
//!
//! The clock itself lives in the core ([`script::hunt::InstantTaskClock`]);
//! this path keeps the crate's historical import site.

pub(crate) use script::hunt::InstantTaskClock;
