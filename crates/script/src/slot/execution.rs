//! Slot execution identities, retirement tickets, lifecycle receipts and start
//! outcomes: the facts a host reads about one admitted Start and its end.

use serde::Serialize;

/// Lifecycle of the script slot. `starting` is the surface setup window.
/// `paused` covers both operator Pause and the not-`is_up` gate.
/// `stopping` is the surface retirement window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Idle,
    Starting,
    Running,
    Paused,
    Stopping,
    Error,
}

/// The next identity a slot can admit without yet changing its frontier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceStartIdentity {
    pub slot_incarnation: u64,
    pub run_key: u64,
    pub start_serial: u64,
}

/// One admitted Start, consumed only by the slot which published Loading.
#[must_use]
pub struct AdmittedSurfaceStart(pub(super) SlotExecutionRef);

/// A Stop may retire only its still-owned subject and only once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedStopError {
    SubjectChanged,
    StopNotAdmitted,
}

/// Identity of one admitted slot execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotExecutionRef {
    /// Slot lifetime identity.
    pub slot_incarnation: u64,
    /// Runtime generation assigned to the admitted execution.
    pub runtime_generation: u64,
    /// Monotone Start-admission serial.
    pub start_serial: u64,
}

/// Host authorization for one expected Stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StopAuthorization {
    /// Immutable scenario plan identity.
    pub plan_id: u64,
    /// Planned table-step ordinal, or the terminal ordinal for file mode.
    pub step_ordinal: u64,
    /// This execution's Stop ordinal.
    pub stop_ordinal: u64,
}

/// Slot-issued identity of one authorized execution retirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RetirementTicket {
    /// The execution this Stop is allowed to retire.
    pub execution: SlotExecutionRef,
    /// The Rust-owned plan step that authorized this Stop.
    pub authorization: StopAuthorization,
    /// Actual generation after Stop was issued, not an inferred successor.
    pub after_generation: u64,
}

impl RetirementTicket {
    /// Match only the exact retained ticket after its slot is idle.
    ///
    /// Runtime generation may legitimately advance during Stop; the ticket,
    /// incarnation and Start serial provide the lineage instead.
    pub fn matches_idle(&self, observation: &SlotExecutionObservation) -> bool {
        observation.state == RunState::Idle
            && observation.execution.is_none()
            && observation.slot_incarnation == self.execution.slot_incarnation
            && observation.start_serial == self.execution.start_serial
            && observation.runtime_generation == self.after_generation
            && observation.retirement_ticket == Some(*self)
    }
}

/// One bounded, read-only view of slot execution and its terminal evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotExecutionObservation {
    /// Current slot lifecycle state.
    pub state: RunState,
    /// Slot lifetime identity.
    pub slot_incarnation: u64,
    /// Monotone Start-admission serial.
    pub start_serial: u64,
    /// Current runtime generation, which may change during retirement.
    pub runtime_generation: u64,
    /// Currently owned execution, if one remains.
    pub execution: Option<SlotExecutionRef>,
    /// Latest slot-issued expected-Stop ticket, if any.
    pub retirement_ticket: Option<RetirementTicket>,
    /// Typed scenario end retained by the execution ledger, if applicable.
    pub extension_end: Option<crate::surface::extension::ExtensionEnd>,
}

impl SlotExecutionObservation {
    /// Whether this exact execution ended naturally and cleanly. A supplied
    /// reason is an additional proof requirement, not an identity substitute.
    pub fn matches_natural_completion(
        &self,
        execution: SlotExecutionRef,
        receipt: Option<&ScriptLifecycleReceipt>,
        reason: Option<&str>,
    ) -> bool {
        self.state == RunState::Idle
            && self.slot_incarnation == execution.slot_incarnation
            && self.start_serial == execution.start_serial
            && self.runtime_generation == execution.runtime_generation
            && self.execution.is_none()
            && self.retirement_ticket.is_none()
            && self.extension_end.as_ref().is_none_or(|end| {
                end.binding.slot_incarnation == execution.slot_incarnation
                    && end.binding.run_key == execution.runtime_generation
                    && (end.is_clean_end(
                        end.binding,
                        crate::surface::extension::ExtensionEndCause::Completed,
                    ) || end.is_clean_end(
                        end.binding,
                        crate::surface::extension::ExtensionEndCause::Stopped,
                    ))
            })
            && match receipt {
                Some(receipt) => {
                    receipt.runtime_generation == execution.runtime_generation
                        && matches!(
                            receipt.state,
                            ScriptTerminalState::Completed | ScriptTerminalState::Stopped
                        )
                        && reason.is_none_or(|needle| receipt.reason.contains(needle))
                }
                None => false,
            }
    }
}

/// Terminal script lifecycle states retained by the native host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptTerminalState {
    Stopped,
    Completed,
    Failed,
    Cancelled,
}

/// One bounded, non-consuming terminal receipt for the latest Start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScriptLifecycleReceipt {
    pub runtime_generation: u64,
    pub state: ScriptTerminalState,
    pub tick: u64,
    pub reason: String,
}

#[derive(Clone)]
pub(super) enum AfterStop {
    Idle,
    Completed,
    Restart,
    CutLimit(String),
    Start,
    Fail(String),
}

/// How the latest operator Load Start settled. Start returns before V8
/// setup, so the caller that owns the assignment and the load diagnostic
/// commits them from this, never from Start's `Ok`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    /// Setup finished; the runtime is live (Running, or Paused by the
    /// operator or the gate).
    Ready,
    /// Setup failed. The slot is Idle and `last_error` holds this diagnostic.
    Failed(String),
    /// Stopped before setup finished; nothing ran.
    Cancelled,
    /// Compiled preparation/factory validation failed; assignment is unchanged.
    Rejected(crate::native::StartError),
}

/// One atomic read of a pending operator Load Start ([`SlotScript::poll_start`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPoll {
    /// Setup (or the reap a queued Start waits for) is still running.
    Pending,
    /// Settled since the last poll; returned exactly once.
    Settled(StartOutcome),
    /// Nothing owed: no Start was made, or its outcome was already taken
    /// (or the slot is gone).
    NotOwed,
}

/// The script's own wait for the result of its own interaction, as read on
/// one host frame ([`SlotScript::script_interaction_wait`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractionWait {
    /// Changes with each new wait.
    pub key: u64,
    /// The observed tick by which a polled owner has ended this wait itself.
    pub deadline_tick: u64,
}
