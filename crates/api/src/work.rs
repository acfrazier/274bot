//! Cooperative work admission: the [`WorkFamily`] table, identity envelope,
//! caller vocabulary ([`WorkAdmission`]) and worker-side vocabulary
//! ([`WorkerCustody`]). No driving worker lives here; protocol fixtures are
//! `cfg(test)`.
//!
//! [`crate::selected::FamilyPreparation`] is `!Send` and cannot be a
//! [`CooperativeJob`].
//!
//! ```compile_fail,E0277
//! fn require_send<T: Send>() {}
//! require_send::<api::selected::FamilyPreparation>();
//! ```
//!
//! A ticket is typed by its family: a route ticket cannot be consumed as a
//! map-bake result.
//!
//! ```compile_fail,E0308
//! use api::identity::{Cancellation, Settlement};
//! use api::work::{
//!     InputRevision, MapBakePhase, WorkAdmission, WorkCharge, WorkFamily, WorkFamilySpec,
//!     WorkTicket,
//! };
//!
//! #[derive(Debug, thiserror::Error)]
//! #[error("never")]
//! struct Never;
//!
//! struct RouteSpec;
//! impl WorkFamilySpec for RouteSpec {
//!     const FAMILY: WorkFamily = WorkFamily::Route;
//!     type Input = ();
//!     type Output = u32;
//!     type Error = Never;
//!     type Phase = MapBakePhase;
//!     fn revision(_: &()) -> InputRevision { InputRevision::FIRST }
//!     fn charge(_: &()) -> WorkCharge { WorkCharge::new(0, 0, 0, 0) }
//!     fn map_cancellation(reason: Cancellation) -> Cancellation { reason }
//! }
//!
//! struct BakeSpec;
//! impl WorkFamilySpec for BakeSpec {
//!     const FAMILY: WorkFamily = WorkFamily::MapBake;
//!     type Input = ();
//!     type Output = String;
//!     type Error = Never;
//!     type Phase = MapBakePhase;
//!     fn revision(_: &()) -> InputRevision { InputRevision::FIRST }
//!     fn charge(_: &()) -> WorkCharge { WorkCharge::new(0, 0, 0, 0) }
//!     fn map_cancellation(reason: Cancellation) -> Cancellation { reason }
//! }
//!
//! fn consume_as_bake<S: WorkAdmission>(service: &mut S, ticket: &WorkTicket<RouteSpec>) {
//!     let _: Settlement<String, _> = service.consume::<BakeSpec>(ticket).unwrap();
//! }
//! ```
//!
//! A job's progress phases are its family's: a job reporting map-bake
//! phases cannot be submitted under a family whose phases are walk-map
//! decode phases.
//!
//! ```compile_fail,E0271
//! use api::identity::{Cancellation, WorkIdentity};
//! use api::process_condition::ProcessConditions;
//! use api::work::{
//!     CooperativeJob, InputRevision, MapBakePhase, RetainedState, StepContext, StepOutcome,
//!     WalkMapDecodePhase, WorkAdmission, WorkCharge, WorkFamily, WorkFamilySpec,
//! };
//!
//! #[derive(Debug, thiserror::Error)]
//! #[error("never")]
//! struct Never;
//!
//! struct DecodeSpec;
//! impl WorkFamilySpec for DecodeSpec {
//!     const FAMILY: WorkFamily = WorkFamily::WalkMapDecode;
//!     type Input = ();
//!     type Output = u32;
//!     type Error = Never;
//!     type Phase = WalkMapDecodePhase;
//!     fn revision(_: &()) -> InputRevision { InputRevision::FIRST }
//!     fn charge(_: &()) -> WorkCharge { WorkCharge::new(0, 0, 0, 0) }
//!     fn map_cancellation(reason: Cancellation) -> Cancellation { reason }
//! }
//!
//! struct BakeJob;
//! impl CooperativeJob for BakeJob {
//!     type Output = u32;
//!     type Error = Never;
//!     type Phase = MapBakePhase;
//!     fn step(&mut self, ctx: &mut StepContext<'_, MapBakePhase>) -> StepOutcome<u32, Never> {
//!         ctx.publish_progress(MapBakePhase::Publishing, 1, Some(1));
//!         StepOutcome::Completed(1)
//!     }
//!     fn retained(&self) -> RetainedState { RetainedState::clean(0) }
//! }
//!
//! fn submit<S: WorkAdmission>(service: &mut S, identity: WorkIdentity, conditions: &ProcessConditions) {
//!     let _ = service.try_submit::<DecodeSpec, BakeJob>(identity, &(), BakeJob, conditions);
//! }
//! ```

use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::num::{NonZeroU32, NonZeroUsize};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

use crate::identity::{
    Cancellation, Deadline, Publication, RequestId, Scope, Settlement, WorkIdentity,
};
use crate::process_condition::{
    ConditionId, ProcessConditions, UnavailableRefusal, UnavailableTerminal,
};

mod family;
mod phases;
mod publication;
mod retain;
mod step;
mod ticket;
mod vocabulary;

pub use family::*;
pub use phases::*;
pub use publication::*;
pub use retain::*;
pub use step::*;
pub use ticket::*;
pub use vocabulary::*;
