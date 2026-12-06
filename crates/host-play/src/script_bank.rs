//! Bank selection product: queueing, work jobs and result settlement for
//! native and service bank picks, plus the observed bank interaction
//! dispatch and the stand-at-bank open path.

use std::time::Duration;

use super::script_nav;
use super::RouteOutcome;

#[path = "script_bank/candidates.rs"]
mod candidates;
#[path = "script_bank/job.rs"]
mod job;
#[path = "script_bank/observed.rs"]
mod observed;
#[path = "script_bank/open.rs"]
mod open;
#[path = "script_bank/poll.rs"]
mod poll;
#[path = "script_bank/queue.rs"]
mod queue;
#[path = "script_bank/queue_admission.rs"]
mod queue_admission;
#[path = "script_bank/queue_request.rs"]
mod queue_request;
#[path = "script_bank/queue_submission.rs"]
mod queue_submission;
#[path = "script_bank/request.rs"]
mod request;
#[path = "script_bank/result.rs"]
mod result;
#[path = "script_bank/settlement.rs"]
mod settlement;
#[path = "script_bank/spec.rs"]
mod spec;
#[path = "script_bank/state.rs"]
mod state;
#[path = "script_bank/work_charge.rs"]
mod work_charge;
#[path = "script_bank/worker.rs"]
mod worker;

#[cfg(all(target_os = "linux", feature = "test-support"))]
use api::interact::Driver;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use api::snapshot::GameSnapshot;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use api::work::CooperativeJob;
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(crate) use candidates::{bank_candidates, BankSearch};
pub(crate) use observed::{dispatch_observed_bank_op, dispatch_observed_withdraw_x};
pub(crate) use open::open_bank_at_here;
pub(crate) use poll::poll_bank_pick;
pub(crate) use queue::{
    queue_bank_walk_scoped, queue_native_bank_pick_scoped, queue_native_service_pick_scoped,
    BankSlot,
};
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(crate) use queue_request::make_bank_pick_request;
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(crate) use request::{BankCandidates, BankPickOrigin, BankPickRequest, PickFrame};
pub(crate) use result::BankWalkGrant;
pub(crate) use result::PickKind;
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(crate) use result::PickResult;
#[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
pub(crate) use state::BankPickWorkObservation;
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(crate) use state::{BankPickJob, NativePickContext};
pub(crate) use state::{BankPickState, NativeBankPickInput, NativeServicePickInput};
#[cfg(all(target_os = "linux", feature = "test-support"))]
use std::sync::Arc;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use std::time::Instant;
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(crate) use work_charge::BANK_PICK_JOB_BYTES;
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(crate) use worker::AdmittedBankPickJob;

// Host-worker ranking has a wall-time bound, not an observed-tick budget.
// Per-frame polls signal admitted work's fallback without PLAYER_INFO.
// Unadmitted native picks publish their timeout at the same deadline.
// `Select` counts its receipt deadline from the same window.
const BANK_SELECTION_WINDOW: Duration =
    Duration::from_millis(script::native_bank::BANK_PICK_HOST_WINDOW_MS);
const BANK_SELECTION_TIMEOUT_DETAIL: &str = "bank selection timed out";
const BANK_RETURN_FAILURE_DETAIL: &str = "bank return route unavailable";

#[cfg(any(test, all(target_os = "linux", feature = "test-support")))]
#[path = "script_bank_harness.rs"]
pub(crate) mod harness;
