//! Host-owned script auto-run overlay and the script's own wait holds.

use api::host_log;
use api::hostlog::{Category, Level};
use api::run_policy::RunPolicyOverride;

use crate::auto_run::{resolve_run_policy, RunPolicy};

/// Margin, in observed game ticks, between a script wait's own deadline and
/// the host's terminal release of that hold
/// ([`ScriptRunPolicy::observe_script_wait`]).
///
/// The script ends its hold itself: when it observes the page its own
/// interaction opened, when its own bound ends the wait with a logged
/// failure, or when it is dropped. The host releases a hold that is still
/// live after its deadline plus this margin: its owner did not run its own
/// deadline check (a hung or frozen owner). That release is a logged failure,
/// never the normal release.
///
/// Derivation from the frame order. On each frame the owner's poll
/// (`host-play/src/script_observe.rs:827`, with the frame's tick) runs
/// before the sample of its wait (`script_observe.rs:1325`), and the sample
/// runs before the press decision (`lib.rs:739` before `lib.rs:758`). So an
/// owner with a tick deadline `d` has ended its wait before the sample of
/// tick `d`: 0 ticks. For an active-clock bound, the script reports as its
/// deadline the first tick whose sample saw the owner's own active clock
/// reach the bound; until then the bound is not due, also while a pause has
/// stopped that clock. The owner's poll on that frame read its clock earlier
/// (`script/src/slot/compiled.rs:391` before `script_observe.rs:1141`), so it
/// can first see the bound on its next poll, at the next tick, before that
/// tick's sample: 1 tick. The margin is the larger of the two. Counts are
/// observed game ticks, not wall time.
pub const SCRIPT_WAIT_MARGIN_TICKS: u64 = 1;

/// The script's own wait for the result of its own interaction, as sampled on
/// one host frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptWait {
    /// Changes with each new wait (a new lease, a new send, a re-arm).
    pub key: u64,
    /// The observed game tick (the script's tick clock) by which the owner
    /// ends this wait itself. A renewed wait reports its new deadline.
    pub deadline_tick: u64,
}

/// One hold that the host ended at its deadline plus
/// [`SCRIPT_WAIT_MARGIN_TICKS`]; the host logs it as a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptWaitExpired {
    pub key: u64,
    pub deadline_tick: u64,
    pub tick: u64,
}

/// Host-owned script auto-run overlay. Host-play identifies the active script
/// run and applies only generation-matched FlatBuffer updates through this
/// sink; script Stop/replacement clears the value, while relogs preserve it.
///
/// The script also holds the host press while it waits for the result of its
/// own interaction ([`Self::observe_script_wait`]). The hold follows the
/// script's own state, not packets: no packet order can end it before the
/// script has seen its page or ended its wait. The only other release is the
/// terminal one: a hold still live after its own deadline plus
/// [`SCRIPT_WAIT_MARGIN_TICKS`], counted on the script's observed-tick clock.
#[derive(Debug, Default)]
pub struct ScriptRunPolicy {
    runtime_generation: Option<u64>,
    policy_override: Option<RunPolicyOverride>,
    loc_projection_wanted: bool,
    widgets_pinned: bool,
    /// The script's current wait, if any.
    script_wait: Option<ScriptWaitHold>,
}

/// Where one hold stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldPhase {
    /// The press is held.
    Held,
    /// A session boundary ended the hold. Only a new key holds again.
    EndedAtBoundary,
    /// The terminal release ended the hold at the deadline sampled last. A
    /// renewal of the same key that moves the deadline later holds again.
    EndedAtDeadline,
}

#[derive(Debug, Clone, Copy)]
struct ScriptWaitHold {
    key: u64,
    /// The deadline of the latest sample of this key, to tell a renewal from
    /// a repeat. A deadline above `u32::MAX` observed ticks (about 81 years
    /// of game time) saturates there, so a renewal between two such deadlines
    /// is not seen. The 4 bytes keep [`ScriptRunPolicy`] within its per-slot
    /// size budget.
    deadline_tick: u32,
    phase: HoldPhase,
}

impl ScriptWaitHold {
    fn deadline_of(wait: ScriptWait) -> u32 {
        u32::try_from(wait.deadline_tick).unwrap_or(u32::MAX)
    }
}

impl ScriptRunPolicy {
    /// Synchronize the script runtime observed on this host frame. `None` is
    /// Stop/Idle/Error. Every identity transition clears the old overlay.
    pub fn sync_runtime(&mut self, runtime_generation: Option<u64>) {
        if self.runtime_generation != runtime_generation {
            self.runtime_generation = runtime_generation;
            self.policy_override = None;
            self.loc_projection_wanted = false;
            self.script_wait = None;
        }
    }

    /// Apply one decoded isolate update only to the runtime that produced it.
    pub fn apply_override(&mut self, runtime_generation: u64, policy: Option<RunPolicyOverride>) {
        if self.runtime_generation == Some(runtime_generation) {
            self.policy_override = policy;
        }
    }

    /// Set whether the active script run requested projection locs.
    pub fn set_loc_projection_wanted(&mut self, wanted: bool) {
        self.loc_projection_wanted = wanted;
    }

    /// Read the script's own wait once per frame, after the script tick and
    /// before the press decision. `tick` is the frame's observed game tick on
    /// the script's clock. `None` ends the hold at once. A new key starts a
    /// new hold. The deadline is the owner's latest, read on every frame, so a
    /// renewed wait moves it. A renewal that moves the deadline later after
    /// the terminal release is a wait of its own and holds again (the
    /// dialogue renews its acknowledgement wait as its end gap); a repeat of
    /// the same deadline does not, and a session boundary is never undone.
    /// A hold still live at `deadline_tick + SCRIPT_WAIT_MARGIN_TICKS` ends
    /// here, is logged as a failure and is returned.
    pub fn observe_script_wait(
        &mut self,
        wait: Option<ScriptWait>,
        tick: u64,
    ) -> Option<ScriptWaitExpired> {
        let before = self.script_wait.map(|hold| hold.key);
        self.script_wait = match (wait, self.script_wait) {
            (None, _) => None,
            (Some(wait), Some(mut hold)) if hold.key == wait.key => {
                let deadline = ScriptWaitHold::deadline_of(wait);
                if hold.phase == HoldPhase::EndedAtDeadline && deadline > hold.deadline_tick {
                    hold.phase = HoldPhase::Held;
                    host_log!(
                        Category::InteractTrace,
                        Level::Debug,
                        "auto-run hold key={} renewed deadline_tick={} was={} tick={tick}",
                        hold.key,
                        wait.deadline_tick,
                        hold.deadline_tick
                    );
                }
                hold.deadline_tick = deadline;
                Some(hold)
            }
            (Some(wait), _) => Some(ScriptWaitHold {
                key: wait.key,
                deadline_tick: ScriptWaitHold::deadline_of(wait),
                phase: HoldPhase::Held,
            }),
        };
        let after = self.script_wait.map(|hold| hold.key);
        if before != after {
            host_log!(
                Category::InteractTrace,
                Level::Debug,
                "auto-run hold key={after:?} was={before:?} deadline_tick={:?} tick={tick}",
                wait.map(|wait| wait.deadline_tick)
            );
        }
        self.expire_overdue_wait(wait, tick)
    }

    /// End a hold still live past its deadline plus the margin, logging the
    /// failure and returning the expired record.
    fn expire_overdue_wait(
        &mut self,
        wait: Option<ScriptWait>,
        tick: u64,
    ) -> Option<ScriptWaitExpired> {
        let (Some(wait), Some(hold)) = (wait, self.script_wait.as_mut()) else {
            return None;
        };
        if hold.phase != HoldPhase::Held
            || tick < wait.deadline_tick.saturating_add(SCRIPT_WAIT_MARGIN_TICKS)
        {
            return None;
        }
        hold.phase = HoldPhase::EndedAtDeadline;
        host_log!(
            Category::InteractTrace,
            Level::Warn,
            "auto-run hold ended after its deadline key={} deadline_tick={} tick={tick}: the script did not end its wait",
            hold.key,
            wait.deadline_tick
        );
        Some(ScriptWaitExpired {
            key: hold.key,
            deadline_tick: wait.deadline_tick,
            tick,
        })
    }

    /// True while the host must not press run: the script waits for the
    /// result of its own interaction. The modal check holds the press
    /// separately while a modal is open.
    pub fn should_defer_auto_run(&self) -> bool {
        self.script_wait
            .is_some_and(|hold| hold.phase == HoldPhase::Held)
    }

    /// A session boundary ends the current hold: no page of the old session
    /// can arrive. A wait that outlives the boundary holds again only with a
    /// new key, also when it renews its deadline.
    pub(crate) fn release_at_session_boundary(&mut self) {
        if let Some(hold) = self.script_wait.as_mut() {
            hold.phase = HoldPhase::EndedAtBoundary;
        }
    }

    pub(crate) fn resolved(&self) -> RunPolicy {
        resolve_run_policy(self.policy_override, RunPolicy::default())
    }

    /// Whether a script runtime is active on this slot.
    pub fn has_active_runtime(&self) -> bool {
        self.runtime_generation.is_some()
    }

    /// Keep the widget and side-tab views published while a host observer
    /// of the slot's snapshot is attached.
    pub fn set_widgets_pinned(&mut self, pinned: bool) {
        self.widgets_pinned = pinned;
    }

    /// Whether the slot's snapshot must publish the widget and side-tab
    /// views: a script runs or a host observer is attached.
    pub fn widgets_wanted(&self) -> bool {
        self.widgets_pinned || self.has_active_runtime()
    }

    /// Whether the active script run requested the loc projection.
    pub fn loc_projection_wanted(&self) -> bool {
        self.loc_projection_wanted
    }
}
