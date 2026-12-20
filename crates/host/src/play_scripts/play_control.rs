//! Play-side script lifecycle control: native pause/resume/stop, operator
//! pause/resume/stop, identity attachment and fenced settings posts.
use super::slot_lifecycle::{
    post_script_stop, post_script_stop_if, stop_script_slot, StopMiss, StopWorld,
};
use crate::script_runtime::{
    nav_cell_or_insert, pause_script, reset_script_nav_named, script_slot,
};
use crate::Play;

impl Play {
    /// Native controls validate the worker/run/session under the mutation lock.
    pub fn script_native_pause(
        &self,
        name: &str,
        target: api::selected::RunKey,
        paused: bool,
    ) -> bool {
        let Some(slot) = script_slot(&self.scripting.scripts, name) else {
            return false;
        };
        let Ok(mut slot) = slot.lock() else {
            return false;
        };
        if slot.native_run() != Some(target) {
            return false;
        }
        if paused {
            pause_script(&mut slot, &nav_cell_or_insert(&self.nav.navs, name));
            self.stop_script_neural(name);
        } else {
            slot.resume();
        }
        drop(slot);
        self.wake(name);
        true
    }

    pub fn script_native_stop(&self, name: &str, target: api::selected::RunKey) -> bool {
        let stopped = stop_script_slot(
            self.stop_world(),
            name,
            |slot| slot.native_run() == Some(target),
            || self.stop_all_neural(name),
        )
        .unwrap_or(false);
        if stopped {
            self.wake(name);
        }
        stopped
    }

    pub fn script_native_read_journal(
        &self,
        name: &str,
        target: api::selected::RunKey,
    ) -> Result<(), String> {
        self.script_start_handle().read_journal(name, target)?;
        self.wake(name);
        Ok(())
    }

    fn stop_world(&self) -> StopWorld<'_> {
        StopWorld {
            scripts: &self.scripting.scripts,
            teams: &self.scripting.teams,
            navs: &self.nav.navs,
            statuses: &self.statuses,
        }
    }

    /// A script's Stop or Pause ends the neural combat session it started, at
    /// once: the driver must not act after its script has. Pausing a script
    /// leaves a Random-Event Guardian fight free to finish.
    fn stop_script_neural(&self, name: &str) {
        #[cfg(feature = "neural-combat")]
        self.scripting.neural_combat.stop_script_slot(name);
        #[cfg(not(feature = "neural-combat"))]
        let _ = name;
    }

    /// Stopping a slot's script ends both its script-owned and Guardian neural sessions.
    fn stop_all_neural(&self, name: &str) {
        #[cfg(feature = "neural-combat")]
        {
            self.scripting.neural_combat.stop_script_slot(name);
            self.scripting.neural_combat.stop_guardian_slot(name);
        }
        #[cfg(not(feature = "neural-combat"))]
        let _ = name;
    }

    /// Pause `name`'s script (operator Pause; survives login until
    /// Resume re-arms it). No-op when the slot has no script.
    pub fn script_pause(&self, name: &str) {
        if let Some(slot) = script_slot(&self.scripting.scripts, name) {
            let Ok(mut slot) = slot.lock() else {
                return;
            };
            pause_script(&mut slot, &nav_cell_or_insert(&self.nav.navs, name));
            self.stop_script_neural(name);
        }
        self.wake(name);
    }

    /// Resume `name`'s script; the next `on_is_up` re-gates it.
    pub fn script_resume(&self, name: &str) {
        if let Some(slot) = script_slot(&self.scripting.scripts, name) {
            let Ok(mut slot) = slot.lock() else {
                return;
            };
            slot.resume();
        }
        self.wake(name);
    }

    /// Ask `name`'s live run to end the entry in flight at its next check,
    /// with no slot lock (ADR 0023 item 29). The run then refuses each
    /// dispatch until [`Self::script_stop`] stops it. A caller that stops
    /// many slots posts to each of them first, so no later slot runs its
    /// tick to the end while an earlier slot stops.
    pub fn script_post_stop(&self, name: &str) {
        post_script_stop(&self.scripting.scripts, name);
    }

    /// Stop `name`'s script: teardown hook, instance dropped, Idle. Retire its
    /// published paint and script-walk destination even while the client is
    /// offline.
    pub fn script_stop(&self, name: &str) {
        post_script_stop(&self.scripting.scripts, name);
        self.stop_all_neural(name);
        match stop_script_slot(
            self.stop_world(),
            name,
            |_| true,
            || self.stop_all_neural(name),
        ) {
            Err(StopMiss::Retiring) => return,
            Err(StopMiss::NoSlot) => {
                reset_script_nav_named(&self.nav.navs, name, None);
                self.retire_script_run_status(name);
            }
            Ok(_) => {}
        }
        self.wake(name);
    }

    /// Stop only the exact active script lifetime inspected by a confirmation.
    /// Identity, generation, state, and Stop are one slot-lock transaction, so
    /// a completed run or a newer script can never be stopped by an old prompt.
    pub fn script_stop_if_identity_generation(
        &self,
        name: &str,
        identity: &str,
        generation: u64,
    ) -> bool {
        post_script_stop_if(&self.scripting.scripts, name, identity, generation);
        let stopped = stop_script_slot(
            self.stop_world(),
            name,
            |slot| {
                slot.source_identity() == Some(identity)
                    && slot.runtime_generation() == generation
                    && matches!(
                        slot.state(),
                        script::RunState::Starting
                            | script::RunState::Running
                            | script::RunState::Paused
                    )
            },
            || self.stop_all_neural(name),
        )
        .unwrap_or(false);
        if stopped {
            self.wake(name);
        }
        stopped
    }

    pub fn script_attach_identity(&self, name: &str, identity: impl Into<String>) {
        if let Some(slot) = script_slot(&self.scripting.scripts, name) {
            if let Ok(mut slot) = slot.lock() {
                slot.attach_source_identity(identity);
            }
        }
    }

    pub fn script_post_settings_fenced(
        &self,
        name: &str,
        bag: &serde_json::Map<String, serde_json::Value>,
        identity: &str,
        generation: u64,
    ) -> bool {
        let Some(slot) = script_slot(&self.scripting.scripts, name) else {
            return false;
        };
        slot.lock()
            .ok()
            .is_some_and(|mut slot| slot.post_settings_bag_fenced(bag, identity, generation))
    }
}
