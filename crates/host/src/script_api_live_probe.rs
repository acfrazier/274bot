//! Test-only host receipts and coordination for ignored LIVE cells.
use crate::{
    script_runtime::{nav_cell, script_slot},
    Play,
};

#[cfg(any(test, feature = "test-support"))]
use crate::script_runtime::ScriptWall;

impl Play {
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn script_api_live_probe(&self, name: &str) -> serde_json::Value {
        let Some(cell) = script_slot(&self.scripting.scripts, name) else {
            return serde_json::Value::Null;
        };
        cell.lock()
            .ok()
            .map(|mut slot| slot.api_live_test_probe())
            .unwrap_or(serde_json::Value::Null)
    }

    /// Stop an active `api.gather` session by token in ignored LIVE proofs.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn script_api_live_stop_gather(&self, name: &str, token: u64) -> Result<(), String> {
        let cell = script_slot(&self.scripting.scripts, name).ok_or("script slot missing")?;
        let mut slot = cell.lock().map_err(|_| "script slot lock poisoned")?;
        slot.api_live_stop_gather(token);
        drop(slot);
        self.wake(name);
        Ok(())
    }

    /// The actual slot-owned seat, read without modifying its custody.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn script_seat_probe(&self, name: &str) -> Option<script::slot::SeatProbe> {
        let cell = script_slot(&self.scripting.scripts, name)?;
        let slot = cell.lock().ok()?;
        slot.seat_probe()
    }

    /// The logical outer compat walk, or its ordinary live follow before handover.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn script_live_walk_request_id(&self, name: &str) -> Option<u64> {
        if let Some(request_id) = compat_walk_request_id(&self.scripting.scripts, name) {
            return Some(request_id);
        }
        self.script_live_follow_request_id(name)
    }

    /// The physical follow id, which can differ from its logical outer walk.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn script_live_follow_request_id(&self, name: &str) -> Option<u64> {
        let nav = nav_cell(&self.nav.navs, name)?;
        let bot = nav.lock().ok()?;
        (bot.walk_request_id != 0 && bot.walk_work_live()).then_some(bot.walk_request_id)
    }

    /// Dispatch the existing compat `AbortWalk` row for one exact logical walk.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn script_api_live_abort_walk(&self, name: &str, request_id: u64) -> Result<(), String> {
        if self.script_live_walk_request_id(name) != Some(request_id) {
            return Err("walk request id is not the current logical compat walk".into());
        }
        let cell = script_slot(&self.scripting.scripts, name).ok_or("script slot missing")?;
        let slot = cell.lock().map_err(|_| "script slot lock poisoned")?;
        let expression = format!(
            "__rs2b0t_seat_host().interact.push({{op:'abort-walk',request_id:{request_id}}}); true"
        );
        match slot
            .probe(&expression)
            .map_err(|error| error.to_string())?
            .as_bool()
        {
            Some(true) => Ok(()),
            _ => Err("compat AbortWalk did not enqueue".into()),
        }
    }

    /// Queue one game row in the real isolate while the guardian owns the frame.
    /// The seat must count and discard it before it can reach the host.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn script_api_live_queue_held_gameplay(&self, name: &str) -> Result<(), String> {
        let cell = script_slot(&self.scripting.scripts, name).ok_or("script slot missing")?;
        let slot = cell.lock().map_err(|_| "script slot lock poisoned")?;
        slot.probe("__rs2b0t_seat_host().interact.push({op:'walk-to',x:0,z:0,level:0}); true")
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Read-only snapshot of script and navigation state for ignored LIVE cells.
    #[doc(hidden)]
    pub fn live_nav_script_probe(&self, name: &str) -> serde_json::Value {
        let script = script_slot(&self.scripting.scripts, name).map(|cell| {
            let slot = cell.lock().expect("cell mutex poisoned");
            serde_json::json!({
                "runtime_generation": slot.runtime_generation(),
                "run_state": format!("{:?}", slot.state()),
                "live_walking_operation": slot.live_walking_operation(),
                "walk_result": slot
                    .probe("globalThis.__manual_walk_result")
                    .unwrap_or(serde_json::Value::Null),
                "watchdog_state": format!("{:?}", slot.watchdog().state()),
                "sustain_eats": slot
                    .probe("globalThis.__manual_sustain_eats ?? 0")
                    .unwrap_or(serde_json::Value::Null),
                "recovering_anchor": slot.watchdog().recovering_anchor().map(|tile| [
                    tile.x, tile.z, tile.level,
                ]),
                "rearm_pending": slot.watchdog().rearm_pending(),
                "idle_ms": slot.progress(std::time::Instant::now()).and_then(|p| p.idle_for)
                    .map(|elapsed| elapsed.as_millis() as u64),
                "terminal_count": slot
                    .probe("globalThis.__manual_terminal_count || 0")
                    .unwrap_or(serde_json::Value::Null),
                "npc_boxes": slot
                    .probe("globalThis.__rs2b0t_host.snapshot.npc_boxes")
                    .unwrap_or(serde_json::Value::Null),
                "error": slot.last_error(),
            })
        });
        let nav = nav_cell(&self.nav.navs, name).map(|cell| {
            let bot = cell.lock().expect("navs mutex poisoned");
            serde_json::json!({
                "armed": bot.script_walk_armed(),
                "route": bot.has_route(),
                "route_work_pending": bot.route_work_pending(),
                "pending": bot.pending_route.is_some(),
                "requested": bot.requested_route.is_some(),
                "bank_fetch": bot.aux.bank_fetch.is_some(),
                "carry": bot.carried_walk.is_some(),
                "route_generation": bot.route_generation,
                "request_id": bot.walk_request_id,
                "route_request_id": bot.route_request_id,
                "arrival": format!("{:?}", bot.route_arrival),
                "requested_radius": bot.requested_route.as_ref().map(|(_, radius, ..)| *radius),
                "requested_destination": bot.requested_route.as_ref().map(|(tile, ..)| [
                    tile.x, tile.z, tile.level,
                ]),
                "outcome_radius": bot.outcome.radius,
                "route_destination": bot.route_destination().map(|route| [
                    route.x, route.z, route.level,
                ]),
                "follow_aim": bot.traveller.current_aim().map(|aim| [
                    aim.x, aim.z, aim.level,
                ]),
                "outcome_seq": bot.outcome.seq,
                "outcome_generation": bot.walk_outcome_generation,
                "outcome_request_id": bot.walk_outcome_request_id,
                "failed": bot.outcome.failed,
                "blocked": bot.outcome.blocked,
                "reason": format!("{:?}", bot.outcome.cancel_reason),
                "compat_v1": bot.compat_v1,
                "guard_active": bot.guard.walk_guard.is_some(),
                "off_debt": bot.guard.walk_guard_off.is_some(),
                "admission": bot.admission.as_deref().map(|admission| serde_json::json!({
                    "policy": format!("{:?}", admission.decision.policy),
                    "prayer": admission.allow.prayer,
                    "food": admission.allow.food,
                })),
                "assessment": bot.assessment.as_ref().or(bot.last_assessment.as_ref()).map(|assessment| {
                    serde_json::json!({
                        "verdict": format!("{:?}", assessment.verdict),
                        "reason": assessment.reason.as_ref(),
                        "crossings": assessment.plan.intervals.len(),
                    })
                }),
                "user_move_intent_seq": bot.outcome.user_move_intent_seq,
                "destination": [bot.outcome.x, bot.outcome.z, bot.outcome.level],
            })
        });
        serde_json::json!({ "script": script, "nav": nav })
    }

    /// Advance the gameplay idle clock for a LIVE recovery trial using isolate XP.
    #[doc(hidden)]
    pub fn live_age_watchdog(
        &self,
        name: &str,
        here: api::snapshot::WorldTile,
    ) -> Result<(), String> {
        if let Some(cell) = script_slot(&self.scripting.scripts, name) {
            let slot = cell.lock().expect("cell mutex poisoned");
            if !matches!(slot.watchdog().state(), script::WatchdogState::Armed) {
                return Ok(());
            }
            let xp: Vec<i32> = serde_json::from_value(
                slot.probe("globalThis.__rs2b0t_host.snapshot.stats.map(row => row.xp)")
                    .map_err(|error| {
                        format!(
                            "{error}; owner={:?}; watchdog={:?}; last_error={:?}",
                            slot.state(),
                            slot.watchdog().state(),
                            slot.last_error(),
                        )
                    })?,
            )
            .map_err(|error| error.to_string())?;
            drop(slot);
            self.live_age_watchdog_with_xp(name, here, &xp)?;
        }
        Ok(())
    }

    /// Age the production watchdog using observed native XP when no JS isolate exists.
    #[doc(hidden)]
    pub fn live_age_watchdog_with_xp(
        &self,
        name: &str,
        here: api::snapshot::WorldTile,
        xp: &[i32],
    ) -> Result<(), String> {
        if let Some(cell) = script_slot(&self.scripting.scripts, name) {
            let mut slot = cell.lock().expect("cell mutex poisoned");
            if !matches!(slot.watchdog().state(), script::WatchdogState::Armed) {
                return Ok(());
            }
            slot.feed_watchdog(
                std::time::Instant::now()
                    .checked_sub(script::watchdog::WEDGE + std::time::Duration::from_secs(1))
                    .expect("instant arithmetic stays in the clock range"),
                Some((here.x, here.z, here.level)),
                xp,
                script::slot::IsolateRun {
                    frozen: false,
                    running: true,
                },
                &[script::interact::InteractReq::NoteProgress],
            );
            let action = slot.feed_watchdog(
                std::time::Instant::now(),
                Some((here.x, here.z, here.level)),
                xp,
                script::slot::IsolateRun {
                    frozen: false,
                    running: true,
                },
                &[script::interact::InteractReq::LoopSettled],
            );
            if action == script::WatchdogAction::RequestAnchor {
                slot.request_recovery_anchor();
            }
        }
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
fn compat_walk_request_id(scripts: &ScriptWall, name: &str) -> Option<u64> {
    let cell = script_slot(scripts, name)?;
    let slot = cell.lock().ok()?;
    slot.api_live_compat_walk_request_id()
}
