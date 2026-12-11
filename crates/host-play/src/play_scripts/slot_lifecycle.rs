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
