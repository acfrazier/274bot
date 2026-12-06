//! Reload and catalog refresh as one transaction: admit bounded preparation
//! and validation work off the caller, then either apply it or, when running
//! or paused runs of that card would be replaced, publish a [`ReloadWarning`]
//! naming the exact slots and generations. A confirm re-checks the candidate
//! on a worker and the warned generations; Cancel and Stop discard in-flight
//! work and candidates without touching any execution. A replacement Start
//! is queued behind the reap of the run it replaces and settles like any Start.

mod apply;
mod catalog;
mod helpers;
mod outcome;
mod pending;
mod starts;
mod starts_prep;
mod transaction;
mod transpile;
mod types;
mod validation;
mod work;

pub use outcome::ReloadOutcome;
pub use pending::{PendingReload, PendingReloadKind};
pub use types::{
    CatalogError, ReloadWarning, CATALOG_IMPORT_CANCELLED_NOTICE, RELOAD_CONTEXT_CHANGED_NOTICE,
};
pub use work::TranspileError;

pub(in crate::scripts) use work::{ReloadState, ScriptWorkState};
