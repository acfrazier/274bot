use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use client::client::Client;
use host::SlotInput;

#[cfg(feature = "memory-profile")]
use crate::memory;
use crate::play_wires::WireCmd;
use crate::RandomStatus;

/// Snapshot families whose new evidence can settle a parked machine.
pub(crate) fn script_evidence_dirty(dirty: host::DirtyFamilies) -> bool {
    dirty.iface || dirty.inv || dirty.stat || dirty.chat
}

/// Facts delivered before frontend follow and script observation/dispatch.
/// `hold` retains the guardian/readiness gate; it does not suppress intent.
/// Each queued manual step counts even if the client later refuses its send.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SlotFrameInput {
    pub hold: bool,
    #[cfg(feature = "live-probe")]
    pub guardian_fight_outcome: Option<api::random::FightOutcome>,
    #[cfg(feature = "live-probe")]
    pub guardian_no_progress_ticks: Option<u16>,
    /// Native/script or escape ownership freezes ordinary frontend movement.
    pub host_move_owned: bool,
    pub manual_move_intent: Option<host::ManualMoveIntent>,
    pub manual_steps: usize,
}

// Size tripwire: measured 16 B, plus 64 B headroom. A larger value means a
// field was added or widened; justify it or box the new state.
const _: () = assert!(std::mem::size_of::<SlotFrameInput>() <= 80);

impl SlotFrameInput {
    /// Number of qualifying gestures in this frame, independent of route ownership.
    pub fn manual_move_count(self) -> usize {
        usize::from(self.manual_move_intent.is_some()) + self.manual_steps
    }
}
/// Project script and native-navigation ownership into the frame value read
/// by the panel and TUI follow gates.
pub(super) fn project_slot_frame_host_move_owned(
    script_state: Option<script::RunState>,
    nav_owned: bool,
) -> bool {
    crate::script_runtime::script_movement_owned(script_state) || nav_owned
}

/// Starting frames can dispatch the first native walk before the outer
/// pump's Running flag flips; those walks still need snapshot stats
/// (Fishing Guild door is Fishing 68).
pub(crate) fn script_state_builds_nav_facts(script_state: Option<script::RunState>) -> bool {
    matches!(
        script_state,
        Some(script::RunState::Starting | script::RunState::Running)
    )
}

/// Queue one host-owned client frame under the slot lock, then wait for its
/// isolate receipt after releasing that lock.
pub(crate) fn dispatch_client_frame(slot: &Arc<Mutex<script::SlotScript>>, _name: &str) -> bool {
    #[cfg(feature = "memory-profile")]
    memory::frame_dispatch_begin(_name);
    let dispatch = {
        let mut slot = slot.lock().expect("slot mutex poisoned");
        slot.begin_client_frame()
    };
    let delivered = dispatch.is_some_and(|dispatch| dispatch.wait_for_ack());
    #[cfg(feature = "memory-profile")]
    memory::frame_dispatch_end(_name, delivered);
    delivered
}

pub(crate) type SlotFrame = Arc<dyn Fn(&mut Client, &str, SlotFrameInput) + Send + Sync>;

#[cfg(any(test, feature = "test-support"))]
pub(crate) type PostFrameObserver = Arc<dyn Fn(&Client, &str) + Send + Sync>;

pub(super) fn take_slot_frame_input(
    input: &SlotInput,
    name: &str,
    wire_queues: &Mutex<HashMap<String, VecDeque<WireCmd>>>,
    hold: bool,
    random_status: &RandomStatus,
) -> (SlotFrameInput, VecDeque<WireCmd>) {
    let _ = random_status;
    let wires = wire_queues
        .lock()
        .expect("wire_queues mutex poisoned")
        .get_mut(name)
        .map(std::mem::take)
        .unwrap_or_default();
    let frame = SlotFrameInput {
        hold,
        #[cfg(feature = "live-probe")]
        guardian_fight_outcome: random_status.fight_outcome,
        #[cfg(feature = "live-probe")]
        guardian_no_progress_ticks: random_status.no_progress_ticks,
        host_move_owned: false,
        manual_move_intent: input.take_manual_move_intent(),
        manual_steps: wires
            .iter()
            .filter(|cmd| matches!(cmd, WireCmd::Walk { .. }))
            .count(),
    };
    (frame, wires)
}
/// Per-slot nav latch key: the `(player gen, here)` pair the pump last
/// stepped. Follow advances at most once per key. Hold or a dispatched
/// exclusive batch suppresses that key's step but still advances the latch,
/// so follow resumes on the next player key. An unarmed check does not consume
/// the key: an asynchronously published route can still step on that key.
pub(crate) type NavStepKey = (u64, Option<(i32, i32, i32)>);

pub(crate) fn nav_step_due<F>(
    last: &mut Option<NavStepKey>,
    key: NavStepKey,
    frozen: bool,
    route_armed: F,
) -> bool
where
    F: FnOnce() -> bool,
{
    if *last == Some(key) {
        return false;
    }
    if frozen {
        *last = Some(key);
        return false;
    }
    if key.1.is_none() || !route_armed() {
        return false;
    }
    *last = Some(key);
    true
}
