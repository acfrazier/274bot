//! Play-side script observation: slot reads, lifecycle state, paint-frame
//! dispatch, lifecycle pumps and the memory-profile counters. Every slot
//! read below takes the slot lock once and returns the row's value, so a
//! retiring worker's poisoned lock reads as absent.
use std::cell::RefCell;
use std::sync::Arc;

use crate::script_runtime::{
    script_paint_of, script_paint_select_advertised, script_slot, ScriptSlot,
};
use crate::Play;

thread_local! {
    /// The slots one lifecycle pump visits, kept so the per-frame pump
    /// allocates nothing once its buffer has grown.
    static PUMPED_SLOTS: RefCell<Vec<ScriptSlot>> = const { RefCell::new(Vec::new()) };
}

/// Whether `name`'s paint frame advertises paint button `id`.
fn script_paint_click_advertised(paint: &script::paint::ScriptPaint, id: &str) -> bool {
    paint.buttons.iter().any(|b| b.id == id)
}

impl Play {
    pub fn script_native_run(&self, name: &str) -> Option<api::selected::RunKey> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        slot.native_run()
    }

    pub fn script_native_status(&self, name: &str) -> Option<Arc<script::native::ScriptStatus>> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        slot.native_status()
    }

    /// Read-only per-slot seat counters for status and diagnostics consumers.
    /// Sampling does not enter the JS isolate or allocate a per-frame record.
    pub fn script_slot_metrics(&self, name: &str) -> Option<script::slot::SlotMetrics> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        Some(slot.slot_metrics())
    }

    /// Current or last native/v2 walk assessment, retained after a refusal.
    /// rs2b0t-compatible scripts receive assessment text only in the host log.
    pub fn script_walk_risk(&self, name: &str) -> Option<Arc<str>> {
        let nav = crate::script_runtime::nav_cell(&self.nav.navs, name)?;
        let bot = nav.lock().ok()?;
        if bot.compat_v1 {
            return None;
        }
        bot.assessment
            .as_ref()
            .or(bot.last_assessment.as_ref())
            .map(|assessment| Arc::clone(&assessment.reason))
    }

    pub fn script_native_settings_revision(&self, name: &str) -> Option<u64> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        slot.native_settings_revision()
    }

    pub fn script_paint(&self, name: &str) -> Option<Arc<script::paint::ScriptPaint>> {
        script_paint_of(&self.scripting.scripts, name)
    }

    pub fn script_control_key(&self, name: &str) -> Option<(u64, u64)> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        Some(slot.control_key())
    }

    pub fn script_runtime_generation(&self, name: &str) -> Option<u64> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        Some(slot.runtime_generation())
    }

    /// `name`'s script run, read under one slot lock: the slot's lifetime
    /// incarnation, the run generation (it moves at every Start and Stop,
    /// never at Pause) and the lifecycle state. `None` without a slot or
    /// when a retiring worker poisoned the slot lock. A paint control is
    /// bound to the first two.
    pub fn script_run_key(&self, name: &str) -> Option<(u64, u64, script::RunState)> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        Some((
            slot.control_key().0,
            slot.runtime_generation(),
            slot.state(),
        ))
    }

    pub fn script_source_identity(&self, name: &str) -> Option<String> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        slot.source_identity().map(str::to_string)
    }

    /// One-shot script-local paint button for `name`. No-op when there is
    /// no slot, the slot is not Running, `id` is empty, `generation` does
    /// not match the last forwarded frame, or that frame does not advertise
    /// `id`. Never walks, pauses, or stops.
    pub fn script_paint_click(&self, name: &str, id: &str, generation: u64) {
        if !id.is_empty() {
            self.paint_dispatch(
                name,
                generation,
                |paint| script_paint_click_advertised(paint, id),
                |slot| slot.paint_click(id),
            );
        }
    }

    /// Persistent strip/rail/tabs selection for `name`. No-op when there is
    /// no slot, the slot is not Running, `key` or `name` is empty,
    /// `generation` does not match the last forwarded frame, or that frame
    /// does not advertise `name` under `key`. Never walks, pauses, or stops.
    pub fn script_paint_select(&self, name: &str, key: &str, select_name: &str, generation: u64) {
        if !key.is_empty() && !select_name.is_empty() {
            self.paint_dispatch(
                name,
                generation,
                |paint| script_paint_select_advertised(paint, key, select_name),
                |slot| slot.paint_select(key, select_name),
            );
        }
    }

    /// Run `dispatch` on `name`'s slot only when it is Running and its last
    /// forwarded paint frame is `generation` and `advertised`; the checks and
    /// the dispatch share one slot lock.
    fn paint_dispatch(
        &self,
        name: &str,
        generation: u64,
        advertised: impl FnOnce(&script::paint::ScriptPaint) -> bool,
        dispatch: impl FnOnce(&script::SlotScript),
    ) {
        let Some(slot) = script_slot(&self.scripting.scripts, name) else {
            return;
        };
        let Ok(slot) = slot.lock() else {
            return;
        };
        if slot.state() != script::RunState::Running {
            return;
        }
        if let Some(paint) = slot.paint() {
            if paint.generation == generation && advertised(&paint) {
                dispatch(&slot);
            }
        }
    }

    /// `name`'s script lifecycle state; `Idle` when the slot has none or its
    /// retiring worker poisoned the slot lock.
    pub fn script_state(&self, name: &str) -> script::RunState {
        let Some(slot) = script_slot(&self.scripting.scripts, name) else {
            return script::RunState::Idle;
        };
        let Ok(slot) = slot.lock() else {
            return script::RunState::Idle;
        };
        slot.state()
    }

    /// `name`'s armed run: runtime, time since gameplay last progressed and
    /// levels gained since Start. `None` when no run is armed (idle slot) or
    /// the slot lock is poisoned by a retiring worker. Reads only; the
    /// Fleet window calls it for its visible rows while it is open.
    pub fn script_progress(&self, name: &str) -> Option<script::ScriptProgress> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        slot.progress(std::time::Instant::now())
    }

    /// Observe the actual slot watchdog's wait rows in live conformance cells.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn script_wait_inflight_for_test(&self, name: &str) -> u32 {
        let Some(slot) = script_slot(&self.scripting.scripts, name) else {
            return 0;
        };
        let Ok(slot) = slot.lock() else {
            return 0;
        };
        slot.watchdog_wait_inflight_for_test()
    }

    /// Observe wait lifecycle rows that the real slot drained from its
    /// surface client in an ignored live cell.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn script_surface_wait_drained_for_test(&self, name: &str) -> (usize, usize) {
        let Some(slot) = script_slot(&self.scripting.scripts, name) else {
            return (0, 0);
        };
        let Ok(slot) = slot.lock() else {
            return (0, 0);
        };
        slot.surface_wait_drained_for_test()
    }

    /// Resolve `name`'s non-blocking isolate Start/Stop. The slot thread
    /// does this every observe; a slot that is offline or queued for login
    /// has no observe, so the UI pumps it (see [`Self::pump_script_lifecycles`]).
    pub fn pump_script_lifecycle(&self, name: &str) {
        if let Some(slot) = script_slot(&self.scripting.scripts, name) {
            if let Ok(mut slot) = slot.lock() {
                slot.observe_lifecycle();
            }
        }
    }

    /// Resolve every slot's pending Start/Stop once. Called per UI frame by
    /// the panel and the TUI. A slot its own thread holds is skipped: that
    /// thread is observing it right now.
    pub fn pump_script_lifecycles(&self) {
        let mut slots = PUMPED_SLOTS.take();
        slots.extend(
            self.scripting
                .scripts
                .lock()
                .expect("scripts mutex poisoned")
                .values()
                .cloned(),
        );
        for slot in slots.drain(..) {
            if let Ok(mut slot) = slot.try_lock() {
                slot.observe_lifecycle();
            }
        }
        PUMPED_SLOTS.set(slots);
    }

    #[cfg(feature = "memory-profile")]
    pub fn memory_script_metrics(&self, name: &str) -> Option<serde_json::Value> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        slot.memory_metrics()
    }

    #[cfg(feature = "memory-profile")]
    pub fn memory_script_progress(&self, name: &str) -> serde_json::Value {
        let Some(slot) = script_slot(&self.scripting.scripts, name) else {
            return serde_json::Value::Null;
        };
        let Ok(slot) = slot.lock() else {
            return serde_json::Value::Null;
        };
        slot.memory_progress()
    }

    /// `name`'s script `last_error`; `None` when the slot has none or is
    /// retiring after poisoning its lock.
    pub fn script_last_error(&self, name: &str) -> Option<String> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        slot.last_error().map(str::to_string)
    }

    /// Latest bounded ScriptRunner.stop receipt. This is non-consuming and
    /// independent of [`Self::script_take_pending_logs`].
    pub fn script_lifecycle_receipt(&self, name: &str) -> Option<script::ScriptLifecycleReceipt> {
        let slot = script_slot(&self.scripting.scripts, name)?;
        let slot = slot.lock().ok()?;
        slot.lifecycle_receipt()
    }

    /// Isolate log lines staged since the last take (panel log pane).
    pub fn script_take_pending_logs(&self, name: &str) -> Vec<String> {
        let Some(slot) = script_slot(&self.scripting.scripts, name) else {
            return Vec::new();
        };
        let mut slot = match slot.try_lock() {
            Ok(slot) => slot,
            Err(std::sync::TryLockError::WouldBlock | std::sync::TryLockError::Poisoned(_)) => {
                return Vec::new();
            }
        };
        slot.take_pending_logs()
    }
}
