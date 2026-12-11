//! Shared slot lifecycle transactions for script Stops: the guarded stop,
//! the bank-pick invalidation and the published-status retirement they end
//! with.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::play_status::lock_statuses;
use crate::script_runtime::{reset_script_nav, script_slot, NavBot, ScriptWall};

pub(super) fn invalidate_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) {
    if let Some(bot) = navs.lock().expect("navs mutex poisoned").get_mut(name) {
        bot.bank_pick.reset();
    }
}

/// End a script run's published rows on `name`'s status row (paint and walk
/// destination). Takes only the statuses lock, so a caller that holds a script
/// slot may call it (order: script, navigation, statuses).
pub(crate) fn retire_script_run_status(statuses: &Arc<Mutex<Vec<crate::SlotStatus>>>, name: &str) {
    if let Some(status) = lock_statuses(statuses)
        .iter_mut()
        .find(|row| row.username == name)
    {
        status.retire_script_run();
    }
}

/// The first half of a Stop (ADR 0023 item 29): ask `name`'s live run to end
/// the entry in flight at its next check. It takes no slot lock, so a caller
/// that stops many slots posts to each of them before it waits for the first.
/// Returns whether a run received the request.
pub(super) fn post_script_stop(scripts: &ScriptWall, name: &str) -> bool {
    script_slot(scripts, name).is_some_and(|slot| slot.stop_post().post())
}

/// The same request for the one run that a conditional Stop accepts.
pub(super) fn post_script_stop_if(
    scripts: &ScriptWall,
    name: &str,
    identity: &str,
    generation: u64,
) -> bool {
    script_slot(scripts, name).is_some_and(|slot| slot.stop_post().post_if(identity, generation))
}

/// Why a guarded Stop found no slot to stop.
#[derive(Clone, Copy)]
pub(super) enum StopMiss {
    NoSlot,
    Retiring,
}

/// The one Stop transaction: under `name`'s slot lock, when `accept` allows
/// the slot, stop it and revoke its navigation work, then (lock released)
/// retire its published status and its team membership, which an offline slot
/// would otherwise keep suspended. `Ok(false)`: `accept` refused, nothing ran.
pub(super) fn stop_script_slot(
    scripts: &ScriptWall,
    teams: &script::team::TeamHub,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    statuses: &Arc<Mutex<Vec<crate::SlotStatus>>>,
    name: &str,
    accept: impl FnOnce(&script::SlotScript) -> bool,
) -> Result<bool, StopMiss> {
    let slot = script_slot(scripts, name).ok_or(StopMiss::NoSlot)?;
    let mut slot = slot.lock().map_err(|_| StopMiss::Retiring)?;
    if !accept(&slot) {
        return Ok(false);
    }
    slot.stop();
    reset_script_nav(navs, name, None);
    drop(slot);
    crate::script_team::forget(teams, name);
    retire_script_run_status(statuses, name);
    Ok(true)
}

#[cfg(all(test, feature = "luau"))]
#[path = "stop_request_tests.rs"]
mod tests;
