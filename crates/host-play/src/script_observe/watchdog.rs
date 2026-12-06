use super::super::{abort_script_walk, apply_watchdog_nav_action, recovery_walk_idle, WatchdogNav};
use super::frame::ObserveFrame;
use crate::debug_enabled;
#[cfg(feature = "memory-profile")]
use crate::memory_diagnostics;
use api::host_log;
use api::hostlog::{Category, Level};
use api::snapshot::GameSnapshot;
use script::SlotScript;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

fn watchdog_pending_event(slot: &SlotScript) -> Option<Arc<str>> {
    let status = slot.native_status()?;
    for field in status.fields.iter() {
        if field.key != "last_event" {
            continue;
        }
        if let script::native::StatusValue::Text(text) = &field.value {
            if !text.is_empty() && text.as_ref() != "started" {
                return Some(Arc::clone(text));
            }
        }
    }
    None
}

fn watchdog_restart_line(pending: Option<&str>) -> String {
    match pending.filter(|reason| !reason.is_empty() && *reason != "started") {
        Some(reason) => format!("restarted the script ({reason})"),
        None => "restarted the script".to_owned(),
    }
}

fn trace_watchdog_action(slot: &SlotScript, name: &str, tick: u64, action: script::WatchdogAction) {
    if action == script::WatchdogAction::None || !api::hostlog::debug_enabled() {
        return;
    }
    host_log!(
        Category::Watchdog,
        Level::Debug,
        slot = name,
        "watchdog-action run={:?} tick={} action={:?}",
        slot.native_run(),
        tick,
        action
    );
}

/// Restart a script the watchdog gave up on and log the outcome.
fn watchdog_restart(slot: &mut SlotScript, name: &str, now: Instant) {
    let pending = watchdog_pending_event(slot);
    match slot.restart_from_identity(now) {
        Ok(()) => host_log!(
            Category::Watchdog,
            Level::Warn,
            slot = name,
            "{}",
            watchdog_restart_line(pending.as_deref())
        ),
        Err(e) => host_log!(
            stderr;
            Category::Watchdog,
            Level::Error,
            slot = name,
            "restart failed: {e}"
        ),
    }
}

/// Drain isolate `this.log` / tick-error lines onto stderr when
/// `BOT_DEBUG=1`. Tick errors also become [`SlotScript::last_error`].
pub(super) fn emit_script_debug_logs(slot: &mut SlotScript, name: &str) {
    let logs = slot.drain_logs();
    #[cfg(feature = "memory-profile")]
    memory_diagnostics::logs(name, &logs);
    if !debug_enabled() {
        return;
    }
    for line in logs {
        host_log!(Category::Echo, Level::Debug, slot = name, "{line}");
    }
    emit_script_paint_title(slot, name);
}

/// Under `BOT_DEBUG=1`, one echo line each time the script's painted title
/// changes. A script publishes its status line there (`ClueSolver` paints
/// `ClueSolver — <status>`), so the live cells' receipts show the status the
/// script moved to after an event, such as the bank close.
fn emit_script_paint_title(slot: &SlotScript, name: &str) {
    static LAST: std::sync::LazyLock<Mutex<HashMap<String, Option<String>>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
    let Some(paint) = slot.paint() else {
        return;
    };
    let mut last = LAST.lock().expect("LAST mutex poisoned");
    if last
        .get(name)
        .is_some_and(|title| title.as_deref() == paint.title.as_deref())
    {
        return;
    }
    last.insert(name.to_owned(), paint.title.clone());
    host_log!(
        Category::Echo,
        Level::Debug,
        slot = name,
        "script-paint title={:?}",
        paint.title
    );
}

pub(super) fn sync_nav_bot_slot_state(
    frame: &ObserveFrame<'_>,
    slot: &SlotScript,
    for_dispatch: bool,
) {
    let mut navs = frame.navs.lock().expect("navs mutex poisoned");
    // The bot exists on every steady frame; `entry` would build an
    // owned key per observe. Borrow it first, and pay for the key
    // only on the one path that inserts.
    let bot = match navs.get_mut(frame.name) {
        Some(bot) => bot,
        None => navs.entry(frame.name.to_owned()).or_default(),
    };
    bot.work_scope = slot.work_scope();
    if for_dispatch {
        bot.quest_context = super::super::script_nav::route_quest_context(slot, frame.tick);
    }
    bot.native_permissions = slot.native_walk_permissions();
    bot.bank_preferences = slot.bank_preferences();
    bot.compat_v1 = slot.surface_family() == Some(script::surface::SurfaceFamily::JsV1);
    if !for_dispatch {
        bot.cure_poison = frame.cure_poison;
    }
}

/// The watchdog's frame clock: when this observe ran, and whether the frame is frozen.
#[derive(Clone, Copy)]
struct WatchdogTick {
    now: Instant,
    frozen: bool,
}

/// Whether the player is far from the recovery anchor: off its level, or outside
/// the walk radius. No player position counts as far.
fn far_from_recovery_anchor(here: Option<(i32, i32, i32)>, slot: &SlotScript) -> bool {
    let Some((x, z, level)) = here else {
        return true;
    };
    let Some(anchor) = slot.watchdog().recovering_anchor() else {
        return false;
    };
    level != anchor.level
        || script::watchdog::chebyshev_xz((x, z), (anchor.x, anchor.z))
            > script::watchdog::WALK_RADIUS
}

/// Tend the recovery walk while the watchdog holds an anchor. A frozen frame
/// aborts the walk; a live frame far from the anchor and idle restarts or
/// re-routes it.
fn tend_recovery_walk(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    interact: &mut Vec<script::interact::QueuedInteract>,
    tick: WatchdogTick,
) {
    if tick.frozen {
        if slot.watchdog().recovering_anchor().is_some() {
            if frame.hold {
                let _ = slot.notify_hold_during_walk();
            } else {
                let _ = slot.abort_owned_recovery();
            }
            abort_script_walk(frame.navs, frame.name);
        }
    } else if slot.watchdog().recovering_anchor().is_some() {
        // A recovery Resume re-entered is idle until `feed_watchdog`
        // re-arms its walk below: that is not a failed walk.
        if far_from_recovery_anchor(frame.here, slot)
            && !slot.watchdog().rearm_pending()
            && recovery_walk_idle(frame.navs, frame.name)
        {
            match slot.notify_walk_failed(tick.now) {
                script::WatchdogAction::Restart { .. } => {
                    interact.clear();
                    watchdog_restart(slot, frame.name, tick.now);
                }
                other => apply_watchdog_nav_action(
                    other,
                    snapshot,
                    WatchdogNav {
                        here: frame.here,
                        navs: frame.navs,
                        world: frame.world,
                        state: frame.state.as_ref(),
                        bank: frame.bank_memory,
                        name: frame.name,
                    },
                ),
            }
        }
    }
}

/// Restart a script the watchdog asked to restart, unless this frame is frozen.
fn restart_unless_frozen(slot: &mut SlotScript, name: &str, tick: WatchdogTick) {
    if tick.frozen {
        host_log!(
            stderr;
            Category::Watchdog,
            Level::Warn,
            slot = name,
            "restart ignored: frozen"
        );
    } else {
        watchdog_restart(slot, name, tick.now);
    }
}

/// Apply the watchdog's action for this frame.
fn apply_watchdog_action(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    interact: &mut Vec<script::interact::QueuedInteract>,
    tick: WatchdogTick,
    action: script::WatchdogAction,
) {
    match action {
        script::WatchdogAction::Restart { .. } => {
            interact.clear();
            restart_unless_frozen(slot, frame.name, tick);
        }
        script::WatchdogAction::RequestAnchor => slot.request_recovery_anchor(),
        script::WatchdogAction::WarnHungLoop => {
            // The slot stages its own "watchdog: hung loop" line, which
            // the operator session moves onto the slot log.
            host_log!(
                Category::Echo,
                Level::Warn,
                slot = frame.name,
                "watchdog hung loop (10s)"
            );
        }
        script::WatchdogAction::WarnNoGamePackets => {
            host_log!(
                Category::Echo,
                Level::Warn,
                slot = frame.name,
                "watchdog no game packets for 10 s"
            );
        }
        script::WatchdogAction::HoldInFightPen => {
            host_log!(
                Category::Echo,
                Level::Warn,
                slot = frame.name,
                "watchdog: holding recovery in a Duel Arena fight pen; the recovery anchor is outside the pen"
            );
        }
        other => apply_watchdog_nav_action(
            other,
            snapshot,
            WatchdogNav {
                here: frame.here,
                navs: frame.navs,
                world: frame.world,
                state: frame.state.as_ref(),
                bank: frame.bank_memory,
                name: frame.name,
            },
        ),
    }
}

pub(super) fn step_slot_watchdog(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    interact: &mut Vec<script::interact::QueuedInteract>,
) -> Option<Instant> {
    // Ordinary Pause leaves the isolate queue untouched. Guardian hold
    // has already discarded gameplay and bounded repeated control pages.
    // Running frames drain those controls through the seat below.
    if !(slot.surface_active() || slot.native_run().is_some()) {
        return None;
    }
    let mut lifecycle = Vec::new();
    if slot.state() == script::RunState::Running {
        lifecycle.extend(slot.drain_lifecycle());
    }
    let ready = frame.up
        && frame.here.is_some()
        && snapshot.is_some_and(|snap| snap.ingame() && snap.scene_state() == 2);
    let frozen = frame.hold || !ready || slot.state() == script::RunState::Paused;
    note_ready_levels(slot, snapshot, ready);
    let mut xp_slots = [0; 25];
    let xp = if let Some(snapshot) = snapshot {
        for (xp, stat) in xp_slots.iter_mut().zip(snapshot.stats()) {
            *xp = stat.xp;
        }
        &xp_slots[..snapshot.stats().len()]
    } else {
        &[]
    };
    let tick = WatchdogTick {
        now: Instant::now(),
        frozen,
    };
    note_edge_tick_health(frame, slot, snapshot, tick.now);
    tend_recovery_walk(frame, snapshot, slot, interact, tick);
    let running = slot.state() == script::RunState::Running;
    let action = slot.feed_watchdog(
        tick.now,
        frame.here,
        xp,
        script::slot::IsolateRun { frozen, running },
        &lifecycle,
    );
    trace_watchdog_action(slot, frame.name, frame.tick, action);
    apply_watchdog_action(frame, snapshot, slot, interact, tick, action);
    slot.sync_native_input_gate();
    Some(tick.now)
}

/// Feed the slot's stat levels from a ready snapshot.
fn note_ready_levels(slot: &mut SlotScript, snapshot: Option<&GameSnapshot>, ready: bool) {
    if ready {
        if let Some(snapshot) = snapshot {
            slot.note_levels(snapshot.stats().iter().map(|stat| stat.base));
        }
    }
}

/// Feed the slot's tick health on a tick edge.
fn note_edge_tick_health(
    frame: &ObserveFrame<'_>,
    slot: &mut SlotScript,
    snapshot: Option<&GameSnapshot>,
    now: Instant,
) {
    if frame.tick_edge {
        if let Some(snapshot) = snapshot {
            slot.note_tick_health(&snapshot.tick_health(), now);
        }
    }
}
