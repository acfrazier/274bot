//! The operator command vocabulary and its pending/terminal reports.
//!
//! - [`OperatorCommand`]: one row per operator command or application decision,
//!   carrying only scalar parameters. A command's subject is a [`ProfileIdentity`]
//!   or the shared application state ([`Subject`]), never a row index or display
//!   name. Owned inputs (profile drafts, settings bags, filter text) are core-owned
//!   staged models that the command commits or changes.
//! - Each row exposes its subject kind, [`Intent`], capabilities, settlement and
//!   supersession through `OperatorCommand` accessors.
//! - Command identity is a host-namespace [`RequestId`], so a command, its member
//!   terminals and an [`UnavailableTerminal`] correlate by the same id.
//! - [`CommandBook`]: a command opens with its whole target set. Each accepted member
//!   is Pending, then settles exactly once into a `Settlement<Completion, CommandFailure>`.
//!   A member refused by a latched process condition is Failed at admission, never
//!   Pending. A mailbox member settles only on its slot owner's
//!   `SessionEventOut::IntentApplied` for its receipt's generation or a later one.
//!   Settled history is bounded; pending work is never evicted.
//!
//! UI strings are presentation: reports carry typed reasons; free text from a lower
//! layer survives only as [`MemberReport::detail`].

mod book;
mod kinds;
mod reports;
mod rows;

pub use book::{CommandBook, SETTLED_REPORT_CAP};
pub use kinds::{
    CardKind, DrawSwitch, FleetOrder, FormClose, LoadoutField, OperatorCommand, ProfileDraftField,
    RasterMode, Settles, Subject, SubjectKind,
};
pub use reports::{
    CommandError, CommandFailure, CommandReport, Completion, FailureKind, LoginAttempt,
    MemberReport, Pending, Rejection, SkipReason, Stage,
};
