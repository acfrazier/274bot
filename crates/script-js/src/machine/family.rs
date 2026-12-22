//! Family trait, begin/step vocabulary and the type-erased row.

use script::interact::InteractReq;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::cx::Cx;

/// A started machine's id, unique for the isolate thread's life.
pub(crate) type Handle = u64;

/// Handles are returned to JavaScript as Number and encoded in isolate request ids.
pub(super) const MAX_MACHINE_HANDLE: Handle = 9_007_199_254_740_991;

pub(super) const MAX_PENDING_SEAT_STARTS: usize = api::script_contract::MAX_PENDING_STARTS;

/// Callbacks one row may run in one tick before yielding; 256 leaves about 4× headroom over the
/// largest frozen driver iteration (the 28-slot partner trade).
pub(crate) const CALLS_PER_TICK: usize = 256;

/// One machine family: a Rust type the host begins, steps and aborts.
pub(crate) trait Family: Sized + 'static {
    /// The name JS passes to `runMachine`.
    const NAME: &'static str;
    /// At most one live row: a newer running start supersedes the older.
    const EXCLUSIVE: bool = false;
    /// The exclusive set this family belongs to (default itself); families in one group supersede
    /// each other's rows.
    const EXCLUSIVE_GROUP: &'static str = Self::NAME;
    /// Script callbacks by `hooks` key; [`Call::hook`] indexes this.
    const CALLBACKS: &'static [&'static str] = &[];
    /// Drive this row once inside `start`, so its first callbacks and ops join the starting tick.
    const KICK_ON_START: bool = false;
    /// Whether changed evidence may drive this family without a game tick; opt in only when quotas
    /// and server-required tick gates are preserved.
    const SNAPSHOT_SENSITIVE: bool = false;
    /// This family owns a walking operation while its row is live.
    const WALKING_OPERATION: bool = false;
    /// `CALLBACKS` indexes called synchronously, without `await`.
    const SYNC_HOOKS: &'static [usize] = &[];
    /// Typed start arguments, decoded from the JS value.
    type Args: DeserializeOwned;
    /// The completion value JS receives as `value`.
    type Output: Into<Value>;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self>;

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Self::Output>;
    /// Drive a changed-evidence pass when opted in above.
    fn snapshot_step(&mut self, cx: &mut Cx<'_>) -> Step<Self::Output> {
        if Self::SNAPSHOT_SENSITIVE {
            self.step(cx)
        } else {
            Step::Wait
        }
    }

    fn abort(&mut self, _why: AbortReason) {}

    /// The op that stops host work this row armed; sent on supersede, fail or terminate, never on
    /// reset.
    fn release(&self) -> Option<InteractReq> {
        None
    }
}

/// What `begin` decided.
pub(crate) enum Begin<F: Family> {
    /// A live row; it is stepped from the next eligible tick.
    Run(F),
    /// Settled without a row.
    Done(F::Output),
    /// Nothing started (missing facts or control, bad arguments).
    Refuse(String),
}

/// What one step decided.
pub(crate) enum Step<T> {
    /// Nothing more this tick.
    Wait,
    /// Call one script callback; its [`Reply`] reaches the next step.
    Call(Call),
    Done(T),
    /// End the row; the `runMachine` promise rejects with this value.
    Fail(Thrown),
}

/// One script-callback request: `hooks[CALLBACKS[hook]](...args)`.
pub(crate) struct Call {
    pub(crate) hook: usize,
    pub(crate) args: Vec<Value>,
}

/// A settled script callback.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Reply {
    /// The returned (or promise-fulfilled) value.
    Value(Value),
    /// The throw or rejection.
    Threw(Thrown),
}

/// A thrown JS value (kept as is) or a family's own failure message.
#[derive(Clone)]
pub(crate) struct Thrown {
    pub(super) message: String,
    pub(super) value: Option<crate::js_engine::RootVal>,
    pub(super) not_implemented: bool,
}

impl Thrown {
    /// A failure the family raises itself; JS sees `new Error(message)`.
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            value: None,
            not_implemented: false,
        }
    }

    /// A Rust-raised not-implemented failure with the shared JS error kind.
    pub(crate) fn not_implemented(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            value: None,
            not_implemented: true,
        }
    }

    /// What script code threw or rejected with, and its message.
    pub(crate) fn js(message: String, value: crate::js_engine::RootVal) -> Self {
        Self {
            message,
            value: Some(value),
            not_implemented: false,
        }
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn is_not_implemented(&self) -> bool {
        self.not_implemented
    }

    /// The thrown value itself, when script code threw it.
    pub(crate) fn value(&self) -> Option<&crate::js_engine::RootVal> {
        self.value.as_ref()
    }
}

impl std::fmt::Debug for Thrown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Thrown").field(&self.message).finish()
    }
}

/// By message and error kind: JS handles have no value equality.
impl PartialEq for Thrown {
    fn eq(&self, other: &Self) -> bool {
        self.message == other.message && self.not_implemented == other.not_implemented
    }
}

/// Why the host ended a live row without its own completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AbortReason {
    /// ResetSession (reconnect / new session).
    Reset,
    /// A newer start of the same exclusive family.
    Superseded,
    /// A callback of this row was terminated (join or the watchdog).
    Terminated,
    /// A child of a revoked in-isolate parent.
    ParentAborted,
    /// Manual Combat takeover.
    UserInput,
    /// The handle was never started here or was already taken.
    Unknown,
}

impl AbortReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Reset => "reset",
            Self::Superseded => "superseded",
            Self::Terminated => "terminated",
            Self::ParentAborted => "parent-aborted",
            Self::UserInput => "user-input",
            Self::Unknown => "unknown",
        }
    }
}

/// A machine's single settlement.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Outcome {
    Done(Value),
    Failed(Thrown),
    Aborted(AbortReason),
    Refused(String),
}

/// The synchronous result of a start.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Started {
    Running(Handle),
    Settled(Outcome),
    Refused(String),
}

/// One `take` by the JS await helper.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Take {
    Pending,
    Settled(Outcome),
}

/// The type-erased row the host steps.
pub(super) trait Machine {
    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value>;
    fn snapshot_sensitive(&self) -> bool;
    fn snapshot_step(&mut self, cx: &mut Cx<'_>) -> Step<Value>;
    fn abort(&mut self, why: AbortReason);
    fn release(&self) -> Option<InteractReq>;
    fn walking_operation(&self) -> bool;
}

impl<F: Family> Machine for F {
    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        match Family::step(self, cx) {
            Step::Wait => Step::Wait,
            Step::Call(call) => Step::Call(call),
            Step::Done(out) => Step::Done(out.into()),
            Step::Fail(reason) => Step::Fail(reason),
        }
    }

    fn snapshot_sensitive(&self) -> bool {
        F::SNAPSHOT_SENSITIVE
    }

    fn snapshot_step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        match Family::snapshot_step(self, cx) {
            Step::Wait => Step::Wait,
            Step::Call(call) => Step::Call(call),
            Step::Done(out) => Step::Done(out.into()),
            Step::Fail(reason) => Step::Fail(reason),
        }
    }

    fn abort(&mut self, why: AbortReason) {
        Family::abort(self, why);
    }

    fn release(&self) -> Option<InteractReq> {
        Family::release(self)
    }

    fn walking_operation(&self) -> bool {
        F::WALKING_OPERATION
    }
}
