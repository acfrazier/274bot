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
            HookOrder::AwaitedPollBeforeStep
        } else if self.is_queued_notification(family) {
            HookOrder::QueuedNotificationsBeforeDecision
        } else if self.is_ordered_hunt_notification(family) {
            HookOrder::HuntNotificationsBeforeDecision
        } else if self.is_hunt_notification_and_effect(family) {
            HookOrder::HuntNotificationsAndEffects
        } else if self.is_hunt_effect(family) {
            HookOrder::HuntEffectAfterNotes
        } else {
            HookOrder::SynchronousAtCallSite
        }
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
        if self.is_hunt_notification_and_effect(family) {
            "Queued Hunt notes are delivered in sequence before the decision; standalone log, vlog and status effects run after notes and before the effect is applied."
        } else if self.is_ordered_hunt_notification(family) {
            "Once per queued Hunt note; notes are delivered in sequence before the decision."
        } else if self.is_queued_notification(family) {
            "Once per queued notification; delivery precedes the next decision."
        } else if self.is_hunt_effect(family) {
            "Once per occurrence of this Hunt effect, after its notes and before applying it."
        } else if self.member == "sustain" && family == "hunt-fight" {
            "The Hunt fight stepper emits sustain at least once per tick."
        } else if self.member == "sustain" && family.starts_with("hunt-") {
            "Per reached Hunt sustain call site; no per-tick minimum is asserted."
        } else if self.member == "sustain" {
            "Non-Hunt movement drivers invoke sustain at reached pump call sites; no Hunt tick cadence applies."
        } else if self.path == HookPath::Awaited {
            "One invocation per reached call site; the same Promise is polled while pending."
        } else {
            "One invocation per reached synchronous call site; sites may be reached repeatedly."
        }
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

const HUNT_FAMILIES: &[&str] = &[
    "hunt-fight",
    "hunt-hold",
    "hunt-retreat",
    "hunt-walkspot",
    "hunt-enter",
    "hunt-leave",
    "hunt-key",
    "hunt-cell",
    "hunt-bank",
    "hunt-wait-fed",
    "hunt-teleport-out",
    "hunt-acquire",
];

const SUSTAIN_FAMILIES: &[&str] = &[
    "hunt-fight",
    "hunt-hold",
    "hunt-retreat",
    "hunt-walkspot",
    "hunt-enter",
    "hunt-leave",
    "hunt-key",
    "hunt-cell",
    "hunt-bank",
    "hunt-wait-fed",
    "hunt-teleport-out",
    "hunt-acquire",
    "walk-resilient",
    "reach-npc-dialog",
    "reach-loc-op",
    "walk-to",
    "return-to-anchor",
    "walk-hops",
];

const SYNC_LOG_FAMILIES: &[&str] = &[
    "periodic_bank",
    "banking_open",
    "bank_access",
    "bank_npc_access",
    "bank_open_access",
    "bank_deposit",
    "dialog",
    "reach-npc-dialog",
    "reach-entity-op",
    "reach-loc-op",
    "walk-resilient",
    "walk-opening",
    "walk-to",
    "return-to-anchor",
    "walk-hops",
];

const fn hook(
    families: &'static [&'static str],
    member: &'static str,
    call_site: &'static str,
    path: HookPath,
    value: HookValue,
    frozen_path: FrozenPathStatus,
    evidence: &'static str,
) -> HookCharacterization {
    let (promise, thrown) = match path {
        HookPath::Awaited => (
            PromiseBehavior::PolledSamePromise,
            ThrowBehavior::FamilyFailsWithThrownValue,
        ),
        HookPath::CallSync => (
            PromiseBehavior::OpaqueEmptyObject,
            ThrowBehavior::FamilyFailsWithThrownValue,
        ),
        HookPath::Ask => (
            PromiseBehavior::NotImplementedFailure,
            ThrowBehavior::AskFailsWithThrownValue,
        ),
    };
    HookCharacterization {
        families,
        member,
        call_site,
        path,
        value,
        promise,
        thrown,
        frozen_path,
        evidence,
    }
}

const NO_DISCREPANCY: FrozenPathStatus = FrozenPathStatus::MatchesFrozenCallForm;
const CLUE_PATH_NOT_APPROVED: FrozenPathStatus = FrozenPathStatus::ExistingDiscrepancy {
    q5_row: 14,
    proposed_path: HookPath::CallSync,
    proposal_approved: false,
};
const HUNT_NOTIFICATION_PATH_NOT_APPROVED: FrozenPathStatus =
    FrozenPathStatus::ExistingDiscrepancy {
        q5_row: 21,
        proposed_path: HookPath::CallSync,
        proposal_approved: false,
    };

/// Every member named in §25 R5-6.2, expanded to its concrete current family names.
pub const HOOK_CHARACTERIZATIONS: &[HookCharacterization] = &[
    // Awaited / used.
    hook(
        HUNT_FAMILIES,
        "eatOnce",
        "Hunt eat decision; truthy fulfillment sets eatOk",
        HookPath::Awaited,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/combat/hunting/combat.ts:325; $JS/compat/hunt.rs:321",
    ),
    hook(
        HUNT_FAMILIES,
        "leave",
        "Hunt leave effect; fulfillment is compared with true",
        HookPath::Awaited,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/combat/hunting/supply.ts:549; $JS/compat/hunt.rs:393-395",
    ),
    hook(
        &["reach-entity-op"],
        "interact",
        "Reach entity operation; truthy fulfillment means dispatched",
        HookPath::Awaited,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/walking/Reach.ts:224; $JS/compat/reach_entity.rs:602-606",
    ),
    // Awaited / ignored. §28.1 applies V5-07: armSpecial, sustain and afterDeposit are ignored.
    hook(
        HUNT_FAMILIES,
        "armSpecial",
        "Hunt arm-special effect",
        HookPath::Awaited,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$TS/api/combat/hunting/combat.ts:425,677; $JS/compat/hunt.rs:322-327",
    ),
    hook(
        SUSTAIN_FAMILIES,
        "sustain",
        "Hunt and walk sustain pump",
        HookPath::Awaited,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$TS/api/combat/hunting/combat.ts:717; $JS/compat/hunt.rs:325-327; $S/travel/walk.rs:1881-1883; $S/travel/boat_fare.rs:1980-1982; $S/travel/anchor_return.rs:151-153; $JS/compat/reach.rs:287-293; $JS/compat/reach_entity.rs:860-867,1512-1518",
    ),
    hook(
        &["bank_nearest", "periodic_bank"],
        "afterDeposit",
        "BankNearest and PeriodicBank post-deposit continuation",
        HookPath::Awaited,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$TS/api/bank/Banking.ts:298,313; $TS/api/tasks/PeriodicBank.ts:15,48; $S/slot/bank.rs",
    ),
    hook(
        &["death_recovery"],
        "walkBack",
        "DeathRecovery walk-back callback before validation",
        HookPath::Awaited,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$S/native/death.rs:208-209,287-297 (frozen result ignored at :296)",
    ),
    // Call-sync / used.
    hook(
        &["bank_deposit"],
        "match",
        "Bank deposit matcher; `{}` is truthy, so the row is deposited",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/bank/Bank.ts:322-334; $TS/api/bank/bankRules.ts:103-105; $S/bank/seat_transfer.rs",
    ),
    hook(
        &["bank_nearest", "periodic_bank"],
        "deposit",
        "Bank matcher; `{}` is truthy, so the row is deposited",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/bank/Banking.ts:291-313; $TS/api/bank/bankRules.ts:103-105; $S/bank/seat_transfer.rs",
    ),
    hook(
        &["bank_withdraw_to", "bank_close_confirm"],
        "count",
        "Withdraw count; `{}` becomes NaN when used as a number",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/thieving/stealRules.ts:37-43; $JS/compat/bank_withdraw.rs:190-198,353-357",
    ),
    hook(
        &["shop"],
        "pick",
        "Shop matches.find(pick); `{}` is truthy, so the first row is taken",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/shop/Shop.ts:124; $JS/compat/economy/shop.rs:18-22; crates/script-js/tests/shop.rs:468",
    ),
    hook(
        &["trade"],
        "pick",
        "Trade matches.find(pick); `{}` is truthy, so the first row is taken",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/trade/Trade.ts:99,114; $JS/compat/economy/trade.rs:16-20; crates/script-js/tests/trade.rs:777",
    ),
    hook(
        &["periodic_bank"],
        "destination",
        "PeriodicBank destination option; `{}` has no x and parses as absent",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/tasks/PeriodicBank.ts:16,49; $JS/compat/periodic_bank.rs",
    ),
    hook(
        &["periodic_bank"],
        "commonJunk",
        "PeriodicBank common-junk option; `{}` is truthy",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/tasks/PeriodicBank.ts:17,50; $JS/compat/periodic_bank.rs",
    ),
    hook(
        &["periodic_bank"],
        "returnTo",
        "PeriodicBank return tile option; `{}` has no x and parses as absent",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/tasks/PeriodicBank.ts:18,51; $JS/compat/periodic_bank.rs",
    ),
    hook(
        &["reach-entity-op"],
        "expect",
        "Reach entity expected-state predicate; `{}` is truthy",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$JS/compat/reach_entity.rs:569-578,598-602,612-616,660",
    ),
    hook(
        &["reach-entity-op"],
        "target",
        "Reach entity target closure; `{}` is not a tile",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$JS/compat/reach_entity.rs:562-566,654-673",
    ),
    hook(
        &["reach-loc-op"],
        "expect",
        "Reach loc expected-state predicate; `{}` is truthy",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/walking/Reach.ts:182-187,252-265; $JS/compat/reach_entity.rs:1028-1045",
    ),
    hook(
        &["reach-loc-op"],
        "refused",
        "Reach loc refusal predicate over the caller's game-message pattern; `{}` is truthy, so the op reads as refused",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/walking/Reach.ts:183-192,264; $JS/compat/reach_entity.rs:1033-1074",
    ),
    hook(
        &["partner-trade"],
        "productNamesToOffer",
        "Partner trade offer-name projection reads `{}`",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/trade/drivePartnerTrade.ts; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["partner-trade"],
        "inventoryMetric",
        "Partner trade inventory metric reads `{}`",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/trade/drivePartnerTrade.ts; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["partner-trade"],
        "myOfferReady",
        "Partner trade own-offer readiness predicate reads `{}`",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/trade/drivePartnerTrade.ts; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["partner-trade"],
        "theirProductMatch",
        "Partner trade incoming-product predicate reads `{}`",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/trade/drivePartnerTrade.ts; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["partner-trade"],
        "receiverCanAccept",
        "Partner trade receiver-capacity predicate reads `{}`",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/trade/drivePartnerTrade.ts; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["partner-trade"],
        "baseline",
        "Partner trade baseline projection reads `{}`",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/trade/drivePartnerTrade.ts; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["cake_stall"],
        "abort",
        "CakeStall abort predicate; `{}` is truthy",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/thieving/CakeStall.ts:72,83; $JS/compat/cake_stall/runtime.rs:727-749",
    ),
    hook(
        &["cake_stall"],
        "shouldEat",
        "CakeStall eat predicate; `{}` is truthy",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/thieving/CakeStall.ts:72,83; $JS/compat/cake_stall/runtime.rs:727-749",
    ),
    hook(
        &["cake_stall"],
        "lockedOutUntil",
        "CakeStall lockout deadline; `{}` is truthy",
        HookPath::CallSync,
        HookValue::Used,
        NO_DISCREPANCY,
        "$TS/api/thieving/CakeStall.ts:72,83; $JS/compat/cake_stall/runtime.rs:727-749",
    ),
    // Call-sync / ignored.
    hook(
        &["periodic_bank"],
        "setStatus",
        "PeriodicBank status callback",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$TS/api/tasks/PeriodicBank.ts:19,45; $JS/compat/periodic_bank.rs",
    ),
    hook(
        SYNC_LOG_FAMILIES,
        "log",
        "Synchronous family log notifications",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$TS/api/bank/Bank.ts:86-94,322-327,395-406,428-445; $TS/api/bank/Banking.ts:53-59,209-235; $TS/api/tasks/PeriodicBank.ts:45-60; $S/bank/seat_open.rs; $S/bank/seat_transfer.rs; $S/economy/dialog/mod.rs:130-133,206-214; $JS/compat/economy/dialog.rs:20; $JS/compat/reach.rs:202-205,260-268; $JS/compat/reach_entity.rs:483-489,526-544,849-858,1496-1504; $JS/compat/travel.rs:59-60,131-132,190-191,215-216",
    ),
    hook(
        &["bank_nearest"],
        "log",
        "BankNearest synchronous log callback",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$TS/api/bank/Banking.ts:299-307; $S/slot/bank.rs; $S/bank/seat_open.rs",
    ),
    hook(
        &["bank_wait"],
        "log",
        "Bank.waitReady synchronous item-snapshot notification",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$TS/api/bank/Bank.ts:86-94; $JS/shim/bank.js; $S/bank/seat_transfer.rs",
    ),
    hook(
        &["bank_task"],
        "log",
        "purgePackAtBank, withdrawCoins, Bank.backpackReady and sortBank synchronous log notifications",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$TS/api/bank/Banking.ts:62-111,354-390; $TS/api/bank/Bank.ts:124-146; $TS/api/bank/bankSort.ts:55-126; $S/slot/bank.rs",
    ),
    hook(
        &["partner-trade"],
        "setStatus",
        "Partner trade ordered notification queue",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$S/economy/trade/drive/mod.rs:244-246; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["partner-trade"],
        "log",
        "Partner trade ordered notification queue",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$S/economy/trade/drive/mod.rs:244-246; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["partner-trade"],
        "onMissingPartner",
        "Partner trade missing-partner notification",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$S/economy/trade/drive/mod.rs:244-246; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["partner-trade"],
        "onComplete",
        "Partner trade completion notification",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$S/economy/trade/drive/mod.rs:244-246; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["partner-trade"],
        "onDecline",
        "Partner trade decline notification",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$S/economy/trade/drive/mod.rs:244-246; $JS/compat/economy/trade.rs:40-66",
    ),
    hook(
        &["cake_stall"],
        "setStatus",
        "CakeStall status notification",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$JS/compat/cake_stall/runtime.rs:727-749",
    ),
    hook(
        &["cake_stall"],
        "log",
        "CakeStall log notification",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$JS/compat/cake_stall/runtime.rs:727-749",
    ),
    hook(
        &["cake_stall"],
        "onSteal",
        "CakeStall steal notification",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$JS/compat/cake_stall/runtime.rs:727-749",
    ),
    hook(
        &["cake_stall"],
        "onReset",
        "CakeStall reset notification",
        HookPath::CallSync,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$JS/compat/cake_stall/runtime.rs:727-749",
    ),
    // Ask / used. HOOKS is shared by every named Hunt family; invocation varies by stepper.
    hook(
        HUNT_FAMILIES,
        "died",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,146-218; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "targetIdx",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,192-201; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "hpFraction",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,173-178; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "panicHp",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,173-178; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "retreatHp",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,173-178; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "hasFood",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,157-162; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "needEat",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,157-162; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "style",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,181-189; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "safespotIndex",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,192-201; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "buryBones",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,157-162; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "boneName",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,181-189; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "shieldReady",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,165-170; $S/hunt/fight.rs:2129-2145",
    ),
    hook(
        HUNT_FAMILIES,
        "parked",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,146-218",
    ),
    hook(
        HUNT_FAMILIES,
        "leaveByWalk",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,146-218; $S/hunt/leave.rs:964-971",
    ),
    hook(
        HUNT_FAMILIES,
        "foodName",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,181-189; $S/hunt/bank.rs:2161-2169",
    ),
    hook(
        HUNT_FAMILIES,
        "foodWithdraw",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,173-178; $S/hunt/bank.rs:2161-2169",
    ),
    hook(
        HUNT_FAMILIES,
        "weaponName",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,181-189; $S/hunt/bank.rs:2161-2169",
    ),
    hook(
        HUNT_FAMILIES,
        "ammoName",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,181-189",
    ),
    hook(
        HUNT_FAMILIES,
        "spellName",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,181-189",
    ),
    hook(
        HUNT_FAMILIES,
        "keepExtra",
        "Hunt state getter",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:47-84,146-218",
    ),
    hook(
        HUNT_FAMILIES,
        "inArea",
        "Hunt site-area predicate",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$S/hunt/mod.rs:312-349; $JS/compat/hunt/acquire.rs:107; $JS/compat/hunt/teleport_out.rs:137",
    ),
    hook(
        HUNT_FAMILIES,
        "cond",
        "Hunt wait-fed condition",
        HookPath::Ask,
        HookValue::Used,
        NO_DISCREPANCY,
        "$JS/compat/hunt/wait.rs:40-44",
    ),
    // Ask / ignored. These are the current Q5 row-21 discrepancy, not an approved path change.
    hook(
        HUNT_FAMILIES,
        "countKill",
        "Hunt count-kill progress notification",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$TS/api/combat/hunting/combat.ts:554; $JS/compat/hunt.rs:506-529",
    ),
    hook(
        HUNT_FAMILIES,
        "countBurial",
        "Hunt count-burial effect hook",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$S/hunt/mod.rs:47-84; $JS/compat/hunt.rs:308-327,506-529",
    ),
    hook(
        HUNT_FAMILIES,
        "countBankTrip",
        "Hunt count-bank-trip effect hook",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$S/hunt/mod.rs:47-84; $JS/compat/hunt.rs:308-327,506-529",
    ),
    hook(
        HUNT_FAMILIES,
        "setSafespotIndex",
        "Hunt safespot effect hook",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$S/hunt/mod.rs:47-84; $JS/compat/hunt.rs:308-327,506-529",
    ),
    hook(
        HUNT_FAMILIES,
        "setTarget",
        "Hunt target effect hook",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$S/hunt/mod.rs:47-84; $JS/compat/hunt.rs:308-327,506-529",
    ),
    hook(
        HUNT_FAMILIES,
        "parkFor",
        "Hunt park-for effect hook",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$S/hunt/mod.rs:47-84; $JS/compat/hunt.rs:308-327,506-529",
    ),
    hook(
        HUNT_FAMILIES,
        "pickWeapon",
        "Hunt pick-weapon effect hook",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$S/hunt/mod.rs:47-84; $JS/compat/hunt.rs:316-319,506-529",
    ),
    hook(
        HUNT_FAMILIES,
        "setStatus",
        "Hunt queued status note and standalone status effect",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$S/hunt/mod.rs:47-84; $JS/compat/hunt.rs:308-310,506-529",
    ),
    hook(
        HUNT_FAMILIES,
        "vlog",
        "Hunt queued verbose-log note and standalone verbose-log effect",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$S/hunt/mod.rs:47-84; $JS/compat/hunt.rs:308-310,506-529",
    ),
    hook(
        HUNT_FAMILIES,
        "log",
        "Hunt queued log note and standalone log effect",
        HookPath::Ask,
        HookValue::Ignored,
        HUNT_NOTIFICATION_PATH_NOT_APPROVED,
        "$S/hunt/mod.rs:47-84; $JS/compat/hunt.rs:308-310,506-529",
    ),
    hook(
        &["clue_duel_travel"],
        "log",
        "Duel travel log forwarding",
        HookPath::Ask,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$S/economy/duel/travel.rs:263-270; $S/economy/duel/handshake.rs:55-64",
    ),
    hook(
        &["clue_duel_handshake"],
        "log",
        "Duel handshake log forwarding through flush_logs",
        HookPath::Ask,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$S/economy/duel/handshake.rs:341-348,55-64",
    ),
    hook(
        &["clue_duel_helper"],
        "log",
        "Duel helper log forwarding through flush_logs",
        HookPath::Ask,
        HookValue::Ignored,
        NO_DISCREPANCY,
        "$S/economy/duel/travel.rs:99-104; $S/economy/duel/handshake.rs:55-64",
    ),
    hook(
        &["clue"],
        "log",
        "Clue nested duel-travel log forwarding",
        HookPath::Ask,
        HookValue::Ignored,
        CLUE_PATH_NOT_APPROVED,
        "$JS/compat/clue.rs:53-60; $TS/api/ai/clues/SolveClue.ts:126-130,345-346",
    ),
    // Clue's ordinary callbacks use Step::Call and are a separate Q5 row-14 discrepancy.
    hook(
        &["clue"],
        "enabled",
        "Clue enabled decision callback",
        HookPath::Awaited,
        HookValue::Used,
        CLUE_PATH_NOT_APPROVED,
        "$JS/compat/clue.rs:70-76,123-136; $TS/api/ai/clues/SolveClue.ts:211-213",
    ),
    hook(
        &["clue"],
        "log",
        "Clue ordinary log callback (distinct from nested duel-travel forwarding)",
        HookPath::Awaited,
        HookValue::Ignored,
        CLUE_PATH_NOT_APPROVED,
        "$JS/compat/clue.rs:70-76,96-108,137-146; $TS/api/ai/clues/SolveClue.ts:232-233,343-346,433-434",
    ),
    hook(
        &["clue"],
        "setStatus",
        "Clue status callback",
        HookPath::Awaited,
        HookValue::Ignored,
        CLUE_PATH_NOT_APPROVED,
        "$JS/compat/clue.rs:70-76,96-108,147-156; $TS/api/ai/clues/SolveClue.ts:278-280,343-345,433-434",
    ),
];
