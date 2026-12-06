use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use api::host_log;
use api::hostlog::{Category, Level};

use crate::play_login::SlotArm;
use crate::play_wires::WireCmd;
#[cfg(feature = "js")]
use crate::script_runtime::deliver_channel_events;
use crate::script_runtime::{
    hold_script_nav, reset_script_nav, script_active, script_slot, NavBot, ScriptWall,
};

/// End one connected session without carrying deferred game actions into the
/// next login. Operator intent survives (`on_is_up(false)` pauses a started
/// script); packets, isolate interactions, route follows and scene caches
/// belong to the disconnected session and are discarded.
///
/// `keep_work`: the boundary came from an unexpected exit of a running or
/// paused script (see [`end_slot_session`]). A Load script's own work is then
/// held whole for either an automatic relog or a repeat-guard park, and its
/// armed walk resumes after the next login. Frozen AutoRelogin pauses the
/// script on disconnect and resumes it on the new session's scene 2
/// (`AutoRelogin.ts:180-190`, `159-163`). Deliberate logout or Stop ends it.
pub(super) fn reset_slot_session_work(
    name: &str,
    scripts: &ScriptWall,
    cheats: &Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    wires: &Arc<Mutex<HashMap<String, VecDeque<WireCmd>>>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    keep_work: bool,
) {
    // `Some(carry)`: the script held its work; `carry` names the run whose
    // armed walk the relogged session re-arms.
    let held = script_slot(scripts, name).and_then(|slot| {
        let Ok(mut slot) = slot.lock() else {
            return None;
        };
        if keep_work && slot.surface_active() {
            let carry = slot.reconnect_session_work();
            if carry {
                Some(Some(slot.runtime_generation()))
            } else {
                Some(None)
            }
        } else {
            slot.reset_session_work();
            None
        }
    });
    if let Some(queue) = cheats.lock().expect("cheats mutex poisoned").get_mut(name) {
        queue.clear();
    }
    if let Some(queue) = wires.lock().expect("wires mutex poisoned").get_mut(name) {
        queue.clear();
    }
    match held {
        Some(carry) => hold_script_nav(navs, name, carry),
        None => {
            // The relogged session's status rows reset with the login
            // (`reset_slot_observation`), including the walk destination.
            reset_script_nav(navs, name, None);
        }
    }
    // Prayer varps are temporary: relog starts all-off. Do not carry a toggle
    // from the old session into the new one, even if its route is held.
    if let Some(bot) = navs.lock().expect("navs mutex poisoned").get_mut(name) {
        bot.walk_guard = None;
        bot.manual_guard_generation = None;
        bot.walk_guard_off = None;
        bot.combat_prayer_off = None;
    }
}

/// The per-slot effects retired together at a session boundary.
pub(super) struct SessionWork<'a> {
    pub(super) name: &'a str,
    pub(super) arm: &'a SlotArm,
    pub(super) scripts: &'a ScriptWall,
    pub(super) cheats: &'a Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    pub(super) wires: &'a Arc<Mutex<HashMap<String, VecDeque<WireCmd>>>>,
    pub(super) navs: &'a Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    #[cfg(feature = "js")]
    pub(super) channels: &'a crate::script_channels::SlotChannels,
}

/// Reset one session boundary of the slot thread. A drop relogs when a login
/// is wanted or a script is running or paused (frozen `wantLogin =
/// credentials && (autoLogin || scriptActive())`,
/// `AutoRelogin.ts:175-190`), unless the slot is stopping or a deliberate
/// operator/persisted logout or the repeat guard latched it off. The repeat
/// guard parks login without discarding a script's work, so explicit Log in
/// can resume it.
///
/// A BroadcastChannel membership belongs to the script run, not to the
/// connection: an isolate this boundary keeps holds its membership suspended,
/// and the next session re-admits it only under the same run generation and
/// world. A stopping slot thread observes no later session, so its member
/// leaves now.
pub(super) fn reset_slot_session_boundary(work: SessionWork<'_>, keep_for_exit: bool) -> bool {
    let SessionWork {
        name,
        arm,
        scripts,
        cheats,
        wires,
        navs,
        #[cfg(feature = "js")]
        channels,
    } = work;
    let deliberate_logout = arm.take_logout_work_reset();
    let stopping = arm.stop.load(Ordering::Relaxed);
    let keep_work = !deliberate_logout && !stopping && keep_for_exit;
    reset_slot_session_work(name, scripts, cheats, wires, navs, keep_work);
    #[cfg(feature = "js")]
    if channels.tracks() {
        let (generation, kept) = match script_slot(scripts, name) {
            Some(slot) => match slot.lock().ok() {
                Some(guard) => (guard.runtime_generation(), guard.surface_active()),
                None => (0, false),
            },
            None => (0, false),
        };
        let deliveries = if kept && !stopping {
            channels.suspend(generation)
        } else {
            channels.leave()
        };
        deliver_channel_events(scripts, deliveries);
    }
    keep_work
}

fn log_session_boundary(name: &str, arm: &SlotArm, keep_work: bool, kind: &str) {
    let stopping = arm.stop.load(Ordering::Relaxed);
    let relog = !stopping && arm.relogs_after_drop();
    let (script_active, error_hold, auto_intent) = arm.relog_decision_context();
    host_log!(
        Category::Lifecycle,
        Level::Info,
        slot = name,
        "session boundary kind={kind} keep_work={keep_work} relog={relog} stopping={stopping} script_active={script_active} error_hold={error_hold} auto_intent={auto_intent} auto_login={} want_login={} want_logout={} latch={:?}",
        arm.auto_login(),
        arm.wants_login(),
        arm.wants_logout(),
        arm.login_latch_reason()
    );
}

/// End a connected session and record its one boundary decision.
pub(super) fn end_slot_session(work: SessionWork<'_>) {
    let name = work.name;
    let arm = work.arm;
    // Reduce a fallback exit exactly once if the pump left without a client
    // exit reason; otherwise consume the decision recorded before that fact.
    arm.set_script_active(script_active(work.scripts, name));
    let keep_for_exit = arm.take_session_boundary();
    let keep_work = reset_slot_session_boundary(work, keep_for_exit);
    log_session_boundary(name, arm, keep_work, "exit");
}

/// Apply an operator Logout that arrived after the connected-session boundary.
/// A guard-parked or queued script still owns held work, so the title loop
/// ends that work exactly once before it can honor a later explicit Log in.
pub(super) fn apply_offline_logout_reset(work: SessionWork<'_>) {
    let name = work.name;
    let arm = work.arm;
    if !arm.take_logout_work_reset() {
        return;
    }
    arm.set_script_active(script_active(work.scripts, name));
    let (script_active, _, _) = arm.relog_decision_context();
    if script_active {
        let keep_work = reset_slot_session_boundary(work, false);
        log_session_boundary(name, arm, keep_work, "offline_logout");
    }
}

/// Publish the slot's script activity to its login want, as frozen
/// recomputes `autoLogin || scriptActive()` every frame
/// (`AutoRelogin.ts:175-198`): a script started during an outage logs the
/// slot back in, a stopped one stops the relog nothing else wants.
pub(super) fn sync_script_login(arm: &SlotArm, scripts: &ScriptWall, name: &str) {
    arm.set_script_active(script_active(scripts, name));
}
