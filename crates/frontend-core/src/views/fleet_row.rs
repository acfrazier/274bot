//! [`FleetRow`]: one profile's projected row, identifiers and scalar
//! summaries only. The status-facing derivations live in
//! [`super::fleet_row_status`].

use crate::scripts::ScriptRunState as RunState;
use api::lifecycle::LoginRefusal;

use super::ops::OpBrief;
use super::phases::{Phase, QueuePlace};

/// One profile's projected row: identifiers and scalar summaries only.
/// A fleet member's row is [`Self::loaded`]; a vault profile that is not
/// loaded gets an unprojected row ([`Self::for_profile`]) in the fleet
/// model's universe.
#[derive(Debug, PartialEq)]
pub struct FleetRow {
    pub(crate) name: String,
    /// The profile is a fleet member (loaded), whatever its phase: an
    /// offline member is still loaded. Never inferred from the phase.
    pub(crate) loaded: bool,
    /// Active public world, `None` for a local profile.
    pub(crate) world: Option<u16>,
    pub(crate) phase: Phase,
    /// Login-queue place while queued (also while a login error waits for
    /// its retry in the queue).
    pub(crate) queue: Option<QueuePlace>,
    /// While [`Self::phase`] is [`Phase::LoginError`]: the slot still wants
    /// the login, so the host retries it after its backoff. `false` for an
    /// error that holds the login until the operator acts, and in every
    /// other phase.
    pub(crate) retrying: bool,
    /// The repeat guard parked the slot after repeated unexpected logouts:
    /// offline and unqueued, it may still hold a script's work, which a
    /// Log out ends.
    pub(crate) guard_parked: bool,
    /// Authenticated client session, independent of game readiness.
    pub(crate) connected: bool,
    pub(crate) script: RunState,
    /// Whether the current Running script's native status is parked.
    pub(crate) parked: bool,
    /// The script run's published walk destination is live (tied to the run:
    /// only while the script lifecycle is live).
    pub(crate) script_walk: bool,
    /// A WalkTo walk is armed on the front end for this bot.
    pub(crate) manual_walk: bool,
    /// The lifetime's error. While [`Self::phase`] is an error phase this is
    /// the current error; otherwise it is the last login error, kept (as
    /// history) until the slot is ready, goes offline or a new worker
    /// lifetime starts. At most [`REASON_CAP`](super::REASON_CAP) bytes.
    pub(crate) error: Option<String>,
    /// A final server refusal held by the live slot owner.
    pub(crate) login_refusal: Option<LoginRefusal>,
    /// The current login notice (`login {error}`, the words of the error
    /// state line): the newest failed login, kept through the retry's
    /// state changes until the bot logs in, a newer login fails, or
    /// [`crate::ERROR_MESSAGE_TIMEOUT`] passes ([`crate::login_notice`]).
    /// Boxed: a bot with no failed login pays one pointer, not a `String`.
    #[expect(
        clippy::box_collection,
        reason = "the row's one-pointer slot; a bare `String` is 24 bytes on every row"
    )]
    pub(crate) login_notice: Option<Box<String>>,
    /// Newest lifecycle operation on this slot (Load, Log in/out, Remove,
    /// Start/Pause/Resume/Stop, Apply to all) or failed profile write. Kept
    /// per slot, so it outlives the bounded operation history.
    pub(crate) last_op: Option<OpBrief>,
    /// Narrow status label (at most about 12 columns for a small queue):
    /// `queued 2/5`, `logging in`, `running`, `blocked`, `idle`, …
    pub(crate) brief: String,
}

impl Default for FleetRow {
    fn default() -> Self {
        Self {
            name: String::new(),
            loaded: false,
            world: None,
            phase: Phase::Offline,
            queue: None,
            retrying: false,
            guard_parked: false,
            connected: false,
            script: RunState::Idle,
            parked: false,
            script_walk: false,
            manual_walk: false,
            error: None,
            login_refusal: None,
            login_notice: None,
            last_op: None,
            brief: String::from(Phase::Offline.label()),
        }
    }
}

impl FleetRow {
    /// Reuses the destination's buffers: a front end's retained copy costs
    /// no allocation when nothing grew. This is not [`Clone`]: seam rows
    /// do not implement it.
    pub fn copy_from(&mut self, source: &Self) {
        self.name.clone_from(&source.name);
        self.loaded = source.loaded;
        self.world = source.world;
        self.phase = source.phase;
        self.queue = source.queue;
        self.retrying = source.retrying;
        self.guard_parked = source.guard_parked;
        self.connected = source.connected;
        self.script = source.script;
        self.parked = source.parked;
        self.script_walk = source.script_walk;
        self.manual_walk = source.manual_walk;
        self.error.clone_from(&source.error);
        self.login_refusal = source.login_refusal;
        self.login_notice.clone_from(&source.login_notice);
        match (&mut self.last_op, source.last_op.as_ref()) {
            (Some(held), Some(brief)) => *held = brief.duplicate(),
            (_, Some(brief)) => self.last_op = Some(brief.duplicate()),
            (_, None) => self.last_op = None,
        }
        self.brief.clone_from(&source.brief);
    }

    /// A retained copy of this row, allocating only as `copy_from` does.
    pub fn snapshot(&self) -> Self {
        let mut row = Self {
            name: String::new(),
            loaded: false,
            world: None,
            phase: Phase::Offline,
            queue: None,
            retrying: false,
            guard_parked: false,
            connected: false,
            script: RunState::Idle,
            parked: false,
            script_walk: false,
            manual_walk: false,
            error: None,
            login_refusal: None,
            login_notice: None,
            last_op: None,
            brief: String::new(),
        };
        row.copy_from(self);
        row
    }

    /// A member's row before its first projection: loaded, offline.
    pub(crate) fn named(name: &str) -> Self {
        Self {
            name: name.to_string(),
            loaded: true,
            ..Self::default()
        }
    }

    /// An unprojected row for `name`: a vault profile that is not loaded
    /// (offline, no host facts).
    pub fn for_profile(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// Make this row the unprojected row of `name` (see
    /// [`Self::for_profile`]), reusing its buffers.
    pub(crate) fn reset_unloaded(&mut self, name: &str) {
        self.name.clear();
        self.name.push_str(name);
        self.loaded = false;
        self.world = None;
        self.phase = Phase::Offline;
        self.queue = None;
        self.retrying = false;
        self.guard_parked = false;
        self.connected = false;
        self.script = RunState::Idle;
        self.script_walk = false;
        self.parked = false;
        self.manual_walk = false;
        self.error = None;
        self.login_refusal = None;
        self.login_notice = None;
        self.last_op = None;
        self.brief.clear();
        self.brief.push_str(Phase::Offline.label());
    }

    /// Profile / slot name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The profile is a fleet member (loaded), whatever its phase.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// Active public world, `None` for a local profile.
    pub fn world(&self) -> Option<u16> {
        self.world
    }

    /// Where the slot is in its lifecycle.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Login-queue place while queued.
    pub fn queue(&self) -> Option<QueuePlace> {
        self.queue
    }

    /// While [`Self::phase`] is [`Phase::LoginError`]: the slot still wants
    /// the login.
    pub fn retrying(&self) -> bool {
        self.retrying
    }

    /// The repeat guard parked the slot (see [`crate::LogoutEligibility`]).
    pub fn guard_parked(&self) -> bool {
        self.guard_parked
    }

    /// Authenticated client session, independent of game readiness.
    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Script run state on this slot.
    pub fn script(&self) -> RunState {
        self.script
    }

    /// Whether the current Running script's native status is parked.
    pub fn parked(&self) -> bool {
        self.parked
    }

    /// The script run's published walk is live. It belongs to the run, so it
    /// is never true while the script is idle or failed.
    pub fn script_walk(&self) -> bool {
        self.script_walk
    }

    /// A WalkTo walk is armed on the front end for this bot. It belongs to
    /// no script run, so a script Stop leaves it visible.
    pub fn manual_walk(&self) -> bool {
        self.manual_walk
    }

    /// The lifetime's error, when one is retained.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The typed terminal server refusal, if the live slot is held for it.
    pub fn login_refusal(&self) -> Option<LoginRefusal> {
        self.login_refusal
    }
}
