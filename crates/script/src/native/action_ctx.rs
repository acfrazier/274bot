//! Foreground action context, takeover watches and wait leases.

use super::*;

/// Typed machine admission into the slot's foreground action ledger.
pub struct NativeActions {
    pub(crate) _private: (),
}
/// Host-only frame context; deliberately no public constructor or family preparation.
pub struct ActionContext<'a> {
    pub(crate) evidence: EvidenceStamp,
    pub(crate) walk_prereq: PrereqOptions,
    pub(crate) revision: ClientRevision,
    pub(crate) snapshot: SnapshotView<'a>,
    pub(crate) bank_preferences: api::named_banks::BankPreferences,
    /// Frame-local stage consent. Every route keeps the existing named `cross` path.
    pub(crate) stage_cross: Option<Arc<[Arc<str>]>>,
    pub(crate) stage_progress: Option<Arc<api::quest_progress::QuestProgress>>,
    /// The Quester's NPC-pin scope for this frame; the default outside a Quester tick.
    pub(crate) quester_npc_scope: crate::quester::npc_pin::NpcScope,
    pub(crate) condition: Option<api::condition::BotCondition>,
    pub(crate) poison_unknown_pulse: u8,
    pub(crate) cure_poison: crate::survival::CurePoison,
    pub(crate) shop_keepers: Option<&'a Arc<api::service_pick::ShopKeeperFacts>>,
    pub(crate) retained: &'a mut RetainedMemory,
    pub(crate) action_id: u64,
    pub(crate) active_now: Duration,
    /// Observed game ticks the run has spent eligible to act
    /// ([`ledger::EligibleTicks`]), as of this frame.
    pub(crate) eligible_ticks: u64,
    pub(crate) wall_now: Instant,
    /// Lazily allocated native and compatibility run-policy ownership.
    pub(crate) run_policy: &'a mut Option<Box<run_policy::NativeRunPolicyState>>,
    pub(crate) ledger: &'a mut Option<Box<ledger::Ledger>>,
    pub(crate) pending_note_progress: Option<&'a mut Option<RunKey>>,
    pub(crate) budget: &'a mut ledger::TickBudget,
    pub(crate) eligible: bool,
    pub(crate) observed_walk_outcome_seq: u64,
    /// The host's cancel reason for `observed_walk_outcome_seq`.
    pub(crate) observed_walk_cancel_reason: WalkCancelReason,
    /// Declared Path counts reserved from the active run's survival food.
    pub(crate) protected_items: Option<Arc<[crate::combat::FoodReserve]>>,
    /// Wilderness levels the host lends for this frame; `None` means no nav pack ("outside the wilderness").
    pub(crate) wilderness: Option<&'a dyn WildernessLevels>,
}
/// Track manual takeover outcomes relative to one native step's begin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ManualTakeoverWatch {
    pub(super) baseline: u64,
}

impl ManualTakeoverWatch {
    /// Capture the latest observed walk outcome when the step begins.
    pub fn begin(cx: &ActionContext<'_>) -> Self {
        Self {
            baseline: cx.observed_walk_outcome_seq,
        }
    }

    /// Return true when a later outcome carries the `UserInput` reason.
    pub fn interrupted(&self, cx: &ActionContext<'_>) -> bool {
        cx.observed_walk_outcome_seq != self.baseline
            && cx.observed_walk_cancel_reason == WalkCancelReason::UserInput
    }
}

/// Revocable owner identity; no caller can mint a lease.
pub struct QuietReadLease {
    pub(super) owner: Arc<owner::Owner>,
    pub(super) lease_id: NonZeroU64,
}

/// Owner waits for the page its interaction opens; while live, the host holds auto-run
/// (`if_close`, `player_controls.rs2:34-35`). Revocable; no caller can mint a lease.
pub struct ModalWaitLease {
    pub(super) owner: Arc<owner::Owner>,
    pub(super) lease_id: NonZeroU64,
}

/// Self-enforced wait bound in the owner's own clock; the host ends its auto-run hold only when
/// the owner ends the wait, or after this deadline plus a margin. A renewed wait carries a new bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitDeadline {
    /// Undispatched: the owner's page deadline has not started; acceptance replaces this.
    AwaitingDispatch,
    /// The observed game tick (`ActionContext::evidence().tick`) on which
    /// the owner ends the wait (`tick >= deadline`).
    Tick(u64),
    /// Active time (`ActionContext::active_now`) from which the owner ends the wait at its next
    /// poll; pause, hold, not-ready and Blocked do not spend it.
    Active(Duration),
}

impl WaitDeadline {
    /// Observed tick by which a polled owner ended its wait, read in the host sample of `tick`.
    /// An undispatched request stays not due; an active-clock bound converts at each sample to
    /// `now + (deadline - active_now)`, and the first sample past it fixes the deadline at that
    /// tick. A paused owner's clock does not advance, so the bound stays not due.
    pub fn owner_tick(&mut self, active_now: Duration, tick: u64) -> u64 {
        match *self {
            WaitDeadline::AwaitingDispatch => tick,
            WaitDeadline::Tick(deadline) => deadline,
            WaitDeadline::Active(at) if active_now < at => tick,
            WaitDeadline::Active(_) => {
                *self = WaitDeadline::Tick(tick);
                tick
            }
        }
    }

    /// Tick for a lease ending at wall time `at`: a read before it is not due, after it is past deadline.
    pub fn self_ending_tick(at: Instant, now: Instant, tick: u64) -> u64 {
        if now < at {
            tick
        } else {
            tick.saturating_sub(1)
        }
    }
}

impl<'a> ActionContext<'a> {
    pub fn run(&self) -> RunKey {
        self.evidence.run
    }
    pub fn active_now(&self) -> Duration {
        self.active_now
    }
    /// Observed ticks the run spent eligible to act; skips pause, guardian hold, not-ready and
    /// Blocked spans.
    pub fn eligible_ticks(&self) -> u64 {
        self.eligible_ticks
    }
    pub fn wall_now(&self) -> Instant {
        self.wall_now
    }
    pub fn evidence(&self) -> EvidenceStamp {
        self.evidence
    }
    pub fn revision(&self) -> ClientRevision {
        self.revision
    }
    pub fn snapshot(&self) -> SnapshotView<'a> {
        self.snapshot
    }
    /// The Wilderness levels the host lends for this frame, when it has a nav
    /// pack.
    pub fn wilderness(&self) -> Option<&'a dyn WildernessLevels> {
        self.wilderness
    }
    /// The host's complete live condition, checked against the frame at entry.
    pub fn condition(&self) -> Option<&api::condition::BotCondition> {
        self.condition.as_ref()
    }
    /// Strongest poison pulse in the selected content, or the saturated bound.
    pub fn poison_unknown_pulse(&self) -> u8 {
        self.poison_unknown_pulse
    }
    pub fn eligible(&self) -> bool {
        self.eligible
    }
    /// The profile's Cure poison setting for this frame.
    pub fn cure_poison(&self) -> crate::survival::CurePoison {
        self.cure_poison
    }
    pub(crate) fn protected_items(&self) -> &[crate::combat::FoodReserve] {
        self.protected_items.as_deref().unwrap_or(&[])
    }
    pub fn retained(&mut self) -> &mut RetainedMemory {
        self.retained
    }
    /// Sighting of the NPC the Quester's last interaction chose in this frame's scope.
    pub(crate) fn quester_npc_pin(&self) -> Option<crate::quester::npc_pin::NpcSighting> {
        self.retained
            .quester
            .npc_pin
            .sighting(self.quester_npc_scope)
    }
    /// Pin the NPC at `index` in this frame's scope; an NPC absent from the frame or too large for
    /// the compact sighting clears the pin.
    pub(crate) fn set_quester_npc_pin(&mut self, index: usize) {
        let sighting = self
            .snapshot
            .npcs()
            .and_then(|npcs| npc_at_index(npcs.value, index))
            .and_then(crate::quester::npc_pin::NpcSighting::of);
        self.retained
            .quester
            .npc_pin
            .set(self.quester_npc_scope, sighting);
    }
    pub fn action_id(&self) -> u64 {
        self.action_id
    }
    pub(crate) fn note_progress(&mut self) {
        if !self.eligible {
            return;
        }
        if let Some(pending) = self.pending_note_progress.as_deref_mut() {
            *pending = Some(self.evidence.run);
        }
    }
}


fn npc_at_index(npcs: &[api::snapshot::NpcView], index: usize) -> Option<&api::snapshot::NpcView> {
    npcs.iter().find(|npc| npc.index == index)
}
