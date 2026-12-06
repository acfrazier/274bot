//! Current machine-hook ABI characterization, independent of the `load` feature.
//!
//! This is the path × value-use contract of the current machine hooks. §28 keeps the §25
//! axes and the V5-07 value corrections, but replaces the seat transition rules. Bank hooks
//! use these same rows at native-seat prompts. The only future-path notes below record
//! unapproved possibilities for existing discrepancies; they do not select a new path.
//!
//! The callback paths have different Promise and throw behavior:
//!
//! - `Awaited`: `Step::Call` stores a returned Promise and polls it before the row steps again.
//!   The callback is not reinvoked while that same Promise is pending. A throw/rejection reaches
//!   the family as `Reply::Threw`; these member handlers fail the run with that same thrown value.
//! - `CallSync`: a returned Promise is an opaque empty object, whether settled or pending. The
//!   family receives a thrown callback as `Reply::Threw` and fails the affected run with it.
//! - `Ask`: `Cx::ask` never waits; a returned Promise fails the row with the current
//!   `not impl: a synchronous machine callback returned a promise` error. A thrown value fails
//!   the row with that same value.
//!
//! Current order is row-local: poll an existing pending callback, then step; synchronous asks
//! execute in place. Hunt notes run in event order before the decision, while standalone
//! `log`/`vlog`/`status` effect hooks run after notes and before the effect is applied; the step's
//! ops are placed at their queue position, then a `Step::Call` runs and a tick-step checkpoint
//! can settle its Promise. A kick has no checkpoint and polls on the next drive. Current sources:
//! `machine.rs:1293-1296,1313-1318,1357-1370`; `load/machine_v8.rs:257-307`;
//! `hunt.rs:583-584,610-612,798-821`. The table does not itself specify seat-side `last_seq`,
//! lineage, Decide/carry, or child-before-parent scheduling.
//!
//! The `families` arrays below name concrete registered `Family::NAME` values that expose each
//! callback key. In families which share one hook list (notably Hunt), an entry describes the
//! real member surface and path category; it does not claim that every run of every listed family
//! calls that hook.

/// Current callback invocation path, independent of value consumption.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HookPath {
    /// `Step::Call` stores a returned Promise and polls it before the row steps again.
    Awaited,
    /// `Step::Call` is listed in `Family::SYNC_HOOKS`; a Promise becomes `{}`.
    CallSync,
    /// `Cx::ask` invokes inline; a returned Promise fails the row.
    Ask,
}

/// Whether the family uses a fulfilled callback value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HookValue {
    /// The family reads or branches on the returned value.
    Used,
    /// The family discards a fulfilled value, but still handles a throw.
    Ignored,
}

/// Observable treatment of a Promise returned from a callback.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromiseBehavior {
    /// One Promise is retained and polled; a pending row does not call the hook again.
    PolledSamePromise,
    /// `Called::Pending` is represented to this synchronous family as an empty object.
    OpaqueEmptyObject,
    /// The ask ends the row with the synchronous-Promise `not impl` failure.
    NotImplementedFailure,
}

/// Observable propagation of the callback's thrown value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThrowBehavior {
    /// The `Step::Call` family receives `Reply::Threw` and fails with the original thrown value.
    FamilyFailsWithThrownValue,
    /// `Cx::ask` fails the row with the original thrown value.
    AskFailsWithThrownValue,
}

/// Ordering of one callback relative to the row pass and sibling notifications.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HookOrder {
    /// Poll an existing awaited Promise before stepping the row again.
    AwaitedPollBeforeStep,
    /// Invoke at the synchronous call site in the current row step.
    SynchronousAtCallSite,
    /// Deliver queued Hunt notes in event order before the decision.
    HuntNotificationsBeforeDecision,
    /// Deliver queued notifications before the next decision.
    QueuedNotificationsBeforeDecision,
    /// Deliver queued Hunt notes before the decision and standalone hooks after their notes.
    HuntNotificationsAndEffects,
    /// Deliver an effect hook after its notes and before applying the effect.
    HuntEffectAfterNotes,
}

/// Multiplicity of one callback within a row's current execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HookMultiplicity {
    /// One invocation each time the machine reaches this call site.
    PerReachedCallSite,
    /// One invocation per queued Hunt note; notes are not coalesced.
    PerQueuedHuntEvent,
    /// One invocation per queued notification.
    PerQueuedNotification,
    /// One invocation per queued Hunt note or standalone log/status effect.
    PerHuntNotificationOrEffect,
    /// One invocation per occurrence of its Hunt effect.
    PerHuntEffect,
}

/// Current versus frozen call form; proposals do not select a future path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrozenPathStatus {
    /// The current native call form matches the frozen call form for this member.
    MatchesFrozenCallForm,
    /// An existing difference; a candidate alignment is recorded but not approved here.
    ExistingDiscrepancy {
        q5_row: u8,
        proposed_path: HookPath,
        proposal_approved: bool,
    },
}

/// One callback member and its current registered family expansion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HookCharacterization {
    families: &'static [&'static str],
    member: &'static str,
    call_site: &'static str,
    path: HookPath,
    value: HookValue,
    promise: PromiseBehavior,
    thrown: ThrowBehavior,
    frozen_path: FrozenPathStatus,
    evidence: &'static str,
}
impl HookCharacterization {
    /// Concrete current registered families exposing this callback.
    pub const fn families(&self) -> &'static [&'static str] {
        self.families
    }
    /// Callback key.
    pub const fn member(&self) -> &'static str {
        self.member
    }
    /// Separate call sites can have different axes for one family/member.
    pub const fn call_site(&self) -> &'static str {
        self.call_site
    }
    /// Invocation axis.
    pub const fn path(&self) -> HookPath {
        self.path
    }

    /// Callback order in the current row pass.
    pub fn order(&self, family: &str) -> HookOrder {
        if self.path == HookPath::Awaited {
            return HookOrder::AwaitedPollBeforeStep;
        }
        self.notification_order(family)
            .unwrap_or(HookOrder::SynchronousAtCallSite)
    }
    fn notification_order(&self, family: &str) -> Option<HookOrder> {
        self.is_queued_notification(family)
            .then_some(HookOrder::QueuedNotificationsBeforeDecision)
            .or_else(|| {
                self.is_ordered_hunt_notification(family)
                    .then_some(HookOrder::HuntNotificationsBeforeDecision)
            })
            .or_else(|| {
                self.is_hunt_notification_and_effect(family)
                    .then_some(HookOrder::HuntNotificationsAndEffects)
            })
            .or_else(|| {
                self.is_hunt_effect(family)
                    .then_some(HookOrder::HuntEffectAfterNotes)
            })
    }
    /// Callback multiplicity in the current row pass.
    pub fn multiplicity(&self, family: &str) -> HookMultiplicity {
        if self.is_queued_notification(family) {
            HookMultiplicity::PerQueuedNotification
        } else if self.is_ordered_hunt_notification(family) {
            HookMultiplicity::PerQueuedHuntEvent
        } else if self.is_hunt_notification_and_effect(family) {
            HookMultiplicity::PerHuntNotificationOrEffect
        } else if self.is_hunt_effect(family) {
            HookMultiplicity::PerHuntEffect
        } else {
            HookMultiplicity::PerReachedCallSite
        }
    }

    /// Source-backed frequency statement for this member's current call sites.
    pub fn cadence_note(&self, family: &str) -> &'static str {
        self.hunt_cadence_note(family)
            .or_else(|| (self.member == "sustain").then_some("Non-Hunt movement drivers invoke sustain at reached pump call sites; no Hunt tick cadence applies."))
            .unwrap_or_else(|| {
                if self.path == HookPath::Awaited {
                    "One invocation per reached call site; the same Promise is polled while pending."
                } else {
                    "One invocation per reached synchronous call site; sites may be reached repeatedly."
                }
            })
    }
    fn hunt_cadence_note(&self, family: &str) -> Option<&'static str> {
        self.is_hunt_notification_and_effect(family)
            .then_some("Queued Hunt notes are delivered in sequence before the decision; standalone log, vlog and status effects run after notes and before the effect is applied.")
            .or_else(|| self.is_ordered_hunt_notification(family).then_some("Once per queued Hunt note; notes are delivered in sequence before the decision."))
            .or_else(|| self.is_queued_notification(family).then_some("Once per queued notification; delivery precedes the next decision."))
            .or_else(|| self.is_hunt_effect(family).then_some("Once per occurrence of this Hunt effect, after its notes and before applying it."))
            .or_else(|| (self.member == "sustain" && family == "hunt-fight").then_some("The Hunt fight stepper emits sustain at least once per tick."))
            .or_else(|| (self.member == "sustain" && family.starts_with("hunt-")).then_some("Per reached Hunt sustain call site; no per-tick minimum is asserted."))
    }
    fn is_queued_notification(&self, family: &str) -> bool {
        self.path == HookPath::CallSync
            && ((family == "partner-trade"
                && matches!(
                    self.member,
                    "setStatus" | "log" | "onComplete" | "onDecline"
                ))
                || (self.member == "log"
                    && matches!(
                        family,
                        "dialog"
                            | "reach-npc-dialog"
                            | "reach-entity-op"
                            | "reach-loc-op"
                            | "walk-resilient"
                            | "walk-opening"
                            | "walk-to"
                            | "return-to-anchor"
                            | "walk-hops"
                    )))
    }
    fn is_ordered_hunt_notification(&self, family: &str) -> bool {
        self.path == HookPath::Ask
            && family.starts_with("hunt-")
            && matches!(self.member, "countKill")
    }
    fn is_hunt_notification_and_effect(&self, family: &str) -> bool {
        self.path == HookPath::Ask
            && family.starts_with("hunt-")
            && matches!(self.member, "setStatus" | "vlog" | "log")
    }
    fn is_hunt_effect(&self, family: &str) -> bool {
        self.path == HookPath::Ask
            && family.starts_with("hunt-")
            && matches!(
                self.member,
                "countBurial"
                    | "countBankTrip"
                    | "setSafespotIndex"
                    | "setTarget"
                    | "parkFor"
                    | "pickWeapon"
            )
    }
    /// Fulfilled-value axis.
    pub const fn value(&self) -> HookValue {
        self.value
    }
    /// Current Promise coercion or waiting behavior.
    pub const fn promise(&self) -> PromiseBehavior {
        self.promise
    }
    /// Current thrown-value propagation.
    pub const fn thrown(&self) -> ThrowBehavior {
        self.thrown
    }
    /// An existing discrepancy is not a new approval.
    pub const fn frozen_path(&self) -> FrozenPathStatus {
        self.frozen_path
    }
    /// Current and frozen citations use `$S` (`crates/script/src`), `$JS` (`crates/script-js/src`), and `$TS` (frozen export `src/bot`).
    pub const fn evidence(&self) -> &'static str {
        self.evidence
    }
}

mod characterizations;
mod rows;
pub use characterizations::HOOK_CHARACTERIZATIONS;
