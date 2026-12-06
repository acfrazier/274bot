//! Process-unavailability conditions (F0 item 2: contract §26 §3; D4).
//!
//! Three closed codes name a process service that will not serve again
//! before the process restarts: [`ProcessServiceCode::ReactorUnavailable`],
//! [`ProcessServiceCode::ResolverUnavailable`] and
//! [`ProcessServiceCode::WorkAdmissionUnavailable`]. Each is published once
//! per process incarnation as a [`ProcessServiceCondition`] and stays latched
//! in the [`ProcessConditions`] ledger until the process exits; nothing a
//! consumer does clears it. A command or job that needs the failed
//! capability is refused with an [`AdmissionRefusal`] carrying the
//! [`UnavailableRefusal`] that names the condition and keeps the request's
//! own identity; an accepted command the outage makes impossible gets one
//! [`UnavailableTerminal`]. A failure report settles result custody only:
//! it is not a transport-retirement acknowledgement, so a
//! [`StrandedCustody`] keeps its charge until the worker really returns.
//!
//! The session-side projections of an outage are
//! [`crate::lifecycle::SessionEventOut::Unavailable`] (a slot's refused next
//! step, intent preserved) and
//! [`crate::lifecycle::SessionEndCause::ServiceUnavailable`] (a live session
//! that lost its authority); intent precedence (§3.2 "Logout/Stop/Remove
//! intent precedes or races the condition") is the mailbox's, which never
//! turns a Logout into a login or a Remove into a retry, while the ledger
//! refuses the retry the preserved intent would otherwise schedule.
//!
//! The neutral `ErrorCode` of F0 item 7 embeds [`ProcessServiceCode`] for
//! these three codes; no fourth process-service code exists without an
//! acknowledged contract delta (§26 §3.3).
//!
//! Today no such condition exists: a slot worker that panics publishes a
//! terminal status row (`crates/host-play/src/play_slots.rs:1868-1890`),
//! map and preparation failures are values (`MapCacheError`, `String`), and
//! nothing restarts a lost service (see
//! `274bot-evidence/F0-CORE/identity/current-representations.md` §6).

use std::fmt;

use crate::identity::{Cancellation, ProcessIncarnation, ProcessTime, RequestId, Scope};

mod availability;
mod codes;
mod conditions;
mod custody;

pub use availability::*;
pub use codes::*;
pub use conditions::*;
pub use custody::*;
