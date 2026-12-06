use super::super::{pack_cached_reach, resumed_walk, take_carried_walk};
#[cfg(feature = "js")]
use super::super::{script_slot, ScriptWall};
use super::frame::{ObserveFrame, ObservePassState};
use api::host_log;
use api::hostlog::{Category, Level};
use api::snapshot::GameSnapshot;
use host::{ScriptRunPolicy, SlotInput};
use script::SlotScript;
#[cfg(feature = "js")]
use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
pub(crate) struct DrainedRunPolicyUpdate {
    pub(super) producer_generation: u64,
    pub(super) policy: Option<api::run_policy::RunPolicyOverride>,
}

impl DrainedRunPolicyUpdate {
    pub(crate) fn apply(self, run_policy: &mut ScriptRunPolicy) {
        run_policy.apply_override(self.producer_generation, self.policy);
    }
}

pub(crate) fn drain_observed_host_interacts(
    slot: &mut SlotScript,
    nav: Option<&nav_planner::contract::NavLease>,
) -> (
    Option<DrainedRunPolicyUpdate>,
    Vec<script::interact::QueuedInteract>,
    bool,
) {
    let producer_generation = slot.runtime_generation();
    let (update, interacts, owned) = slot.drain_host_interacts(nav);
    (
        update.map(|policy| DrainedRunPolicyUpdate {
            producer_generation,
            policy,
        }),
        interacts,
        owned,
    )
}

pub(super) fn drain_slot_interacts(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    nav: Option<&nav_planner::contract::NavLease>,
    prayer_cleanup_hold: bool,
    pass: &mut ObservePassState,
) {
    if slot.surface_active() {
        if slot.state() != script::RunState::Running {
            return;
        }
        // The seat admits controls and filters captured gameplay before
        // this host stage. A live API Session still fences a carried
        // pre-seat route, not releases or already-admitted rows.
        let (update, reqs, owned) = drain_observed_host_interacts(slot, nav);
        if let Some(update) = update {
            pass.run_policy_update = Some(update);
        }
        if slot.watchdog().holds_script_actions() || owned {
            if owned {
                let _ = take_carried_walk(frame.navs, frame.name, slot.runtime_generation());
                pass.interact
                    .extend(take_script_interacts(reqs, frame.slot_input));
            }
            return;
        }
        resume_surface_interacts(frame, snapshot, slot, reqs, pass);
    } else if (slot.state() == script::RunState::Running
        && !slot.watchdog().holds_script_actions()
        && !prayer_cleanup_hold)
        || slot.completed_seat_dispatch_open()
    {
        drain_unowned_interacts(frame, slot, nav, pass);
    }
}

/// Admit a surface slot's drained interacts behind its carried walk: a resumed
/// walk re-enters the queue ahead of the drained requests.
fn resume_surface_interacts(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    reqs: Vec<script::interact::QueuedInteract>,
    pass: &mut ObservePassState,
) {
    let carried = (frame.up && !frame.hold && frame.here.is_some() && snapshot.is_some())
        .then(|| take_carried_walk(frame.navs, frame.name, slot.runtime_generation()))
        .flatten();
    let queued = take_script_interacts(reqs, frame.slot_input);
    let resumed = resumed_walk(carried, queued.iter().map(|q| &q.req), |dest, radius| {
        carried_walk_arrived(frame, snapshot, slot, dest, radius)
    });
    pass.interact
        .extend(resumed.map(|req| script::interact::QueuedInteract {
            req,
            observed_walk_outcome_seq: observed_walk_outcome_seq(frame),
        }));
    pass.interact.extend(queued);
}

/// Admit an unowned slot's drained interacts: the run policy update rides out,
/// and the requests queue as drained.
fn drain_unowned_interacts(
    frame: &ObserveFrame<'_>,
    slot: &mut SlotScript,
    nav: Option<&nav_planner::contract::NavLease>,
    pass: &mut ObservePassState,
) {
    let (update, reqs, _) = drain_observed_host_interacts(slot, nav);
    if let Some(update) = update {
        pass.run_policy_update = Some(update);
    }
    pass.interact
        .extend(take_script_interacts(reqs, frame.slot_input));
}

/// Whether a carried walk's destination is reached from this frame's position.
fn carried_walk_arrived(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    dest: api::snapshot::WorldTile,
    radius: i32,
) -> bool {
    let (Some((x, z, level)), Some(snapshot)) = (frame.here, snapshot) else {
        return false;
    };
    let view = pack_cached_reach(
        slot.reach_pack_cache(),
        Some(snapshot),
        frame.here,
        frame.world.as_deref(),
        frame.canlight,
    )
    .view;
    api::query::is_arrived(
        api::snapshot::WorldTile { x, z, level },
        dest,
        radius,
        || view,
    )
}

/// The walk-outcome sequence this slot's bot last observed; 0 when it has no bot.
fn observed_walk_outcome_seq(frame: &ObserveFrame<'_>) -> u64 {
    frame
        .navs
        .lock()
        .expect("navs mutex poisoned")
        .get(frame.name)
        .map_or(0, |bot| bot.walk_outcome_seq)
}

#[cfg(feature = "js")]
pub(super) fn pump_slot_channels(
    scripts: &ScriptWall,
    channels: &super::super::script_channels::SlotChannels,
    channel_world: super::super::script_channels::BrokerWorld,
    up: bool,
    pass: &mut ObservePassState,
) {
    // Channel requests are the broker's, never the game's. A frame with
    // none allocates nothing, and an untracked slot takes no lock.
    let is_channel = |queued: &script::interact::QueuedInteract| {
        matches!(
            queued.req,
            script::interact::InteractReq::ChannelOpen { .. }
                | script::interact::InteractReq::ChannelPost { .. }
                | script::interact::InteractReq::ChannelClose { .. }
        )
    };
    let channel_reqs = if pass.interact.iter().any(is_channel) {
        let (reqs, game) = std::mem::take(&mut pass.interact)
            .into_iter()
            .partition(is_channel);
        pass.interact = game;
        reqs
    } else {
        Vec::new()
    };
    if !channel_reqs.is_empty() || (channels.tracks() && (up || !pass.channel_active)) {
        let deliveries = channels.pump(
            pass.channel_generation,
            channel_world,
            pass.channel_active,
            channel_reqs.into_iter().map(|queued| queued.req).collect(),
        );
        deliver_channel_events(scripts, deliveries);
    }
}

#[cfg(feature = "js")]
pub(crate) fn deliver_channel_events(
    scripts: &ScriptWall,
    deliveries: Vec<super::super::script_channels::Delivery>,
) {
    let mut batches: HashMap<(String, u64), Vec<script::interact::InteractReq>> = HashMap::new();
    for delivery in deliveries {
        batches
            .entry((delivery.account, delivery.generation))
            .or_default()
            .push(delivery.event);
    }
    for ((account, generation), events) in batches {
        let Some(slot) = script_slot(scripts, &account) else {
            continue;
        };
        let Ok(mut slot) = slot.lock() else {
            continue;
        };
        if slot.runtime_generation() != generation
            || !slot.surface_active()
            || !matches!(
                slot.state(),
                script::RunState::Running | script::RunState::Paused
            )
        {
            continue;
        }
        let _ = slot.post_channel_events(&events);
    }
}

pub(crate) fn take_script_interacts<T: std::borrow::Borrow<script::interact::InteractReq>>(
    reqs: Vec<T>,
    slot_input: Option<&SlotInput>,
) -> Vec<T> {
    let mut out = Vec::with_capacity(reqs.len());
    for req in reqs {
        match req.borrow() {
            script::interact::InteractReq::KeyGesture {
                key,
                duration_ms,
                identity,
            } => {
                if let Some(input) = slot_input {
                    let gesture = api::native_input::GestureKey::parse(key)
                        .and_then(|key| api::native_input::KeyGesture::new(key, *duration_ms));
                    match gesture.and_then(|gesture| {
                        input.authority().script_key_gesture(*identity, gesture)
                    }) {
                        Ok(_) => {}
                        Err(error) => host_log!(
                            Category::InteractTrace,
                            Level::Warn,
                            "key gesture refused: {error}"
                        ),
                    }
                }
            }
            script::interact::InteractReq::Mouse {
                down,
                x,
                y,
                button,
                identity,
            } => {
                if let Some(inp) = slot_input {
                    inp.enqueue_script_mouse_at(*identity, *down, *x, *y, *button);
                }
            }
            script::interact::InteractReq::RunPolicyOverride { .. } => {
                // Host callers split these before dispatch. A raw/direct caller
                // cannot turn host policy into a game interact.
            }
            _ => out.push(req),
        }
    }
    out
}
