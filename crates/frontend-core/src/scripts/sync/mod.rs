//! Bulk parameter sync ("Apply to all"): copy one profile's overrides bag
//! for a card to every other wall member assigned the same card. Unassigned
//! members are skipped by the wall-wide shortcut; *Apply to marked* includes
//! marked unassigned members and assigns the card when Apply runs, named in
//! the confirmation. Prepare freezes the scope (members, the bag snapshot)
//! for confirmation; Apply writes each target's profile through the profile
//! writer and, once each write is durable, posts the merged bag to that
//! member's run of the card captured at Apply (identity and generation
//! fenced). Members on another card are skipped and counted. Persistence
//! and live delivery are reported separately. An assignment is persisted
//! only with an accepted settings copy, never on its own.

mod apply;
mod copy;
mod report;
mod restart;
mod scope;
mod state;

pub use report::SyncReport;
pub use restart::RestartPrompt;
pub use scope::SyncScope;

pub(super) use restart::RestartTarget;
pub(super) use state::SyncState;

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) use super::lookup_name;
pub(super) use super::{
    arm_flags, sel_from_assignment, CompiledCardId, LiveDeliveryKind, ScriptChoice, Scripts,
    SettingsCard, SettingsWrite, SyncCommandInput,
};
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) use super::{live_fence, CardSource, LiveSettings};

const OTHER_CARD: &str = "assigned another card";
const UNASSIGNED: &str = "no assignment";
/// A planned copy's target whose profile was deleted since the plan.
const GONE: &str = "profile no longer exists";
const NOT_LOADED: &str = "not loaded";
const UNAVAILABLE: &str = "profile unavailable";
/// A queued copy target when the copy was cancelled before its turn.
const COPY_CANCELLED: &str = "settings copy cancelled";
/// A queued copy target renamed while it waited for its turn.
const RENAMED: &str = "renamed while the copy waited";

/// Same-card members take the copy; another card and unassigned members are
/// skipped. *Apply to marked* promotes marked unassigned rows into targets.
fn sync_skip_reason(
    assignment: Option<&vault::ScriptAssignment>,
    card: &str,
) -> Option<&'static str> {
    match assignment {
        Some(asg) if asg.key() == card => None,
        Some(_) => Some(OTHER_CARD),
        None => Some(UNASSIGNED),
    }
}
