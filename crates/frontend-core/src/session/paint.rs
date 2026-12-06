//! The script-surface reads and dispatches of one slot: its paint frame and
//! run, the paint-control refusal, script state, progress and errors, the
//! paint clicks and selections, the debug cheats and the slot wakes.

use std::sync::Arc;

use super::OperatorSession;

impl<Io> OperatorSession<Io> {
    /// `name`'s current script paint frame. A frame that advertises host controls carries
    /// the run it was read with, which decides their labels and binds their activations.
    pub fn script_paint(&self, name: &str) -> Option<crate::scripts::PaintFrame> {
        let paint = self.status(name)?.script_paint.clone()?;
        let run = crate::scripts::advertises_any_control(&paint).then(|| self.paint_run(name));
        Some(crate::scripts::PaintFrame::new(paint, run))
    }
    /// The run a host control on `name`'s paint is shown for.
    fn paint_run(&self, name: &str) -> crate::scripts::PaintRun {
        let held = self
            .play
            .as_ref()
            .and_then(|play| play.script_run_key(name));
        crate::scripts::PaintRun {
            profile: self.profile_identity_or_synthetic(name),
            run: held.map(|(slot, generation, _)| crate::scripts::RunToken::new(slot, generation)),
            state: held.map_or(crate::scripts::ScriptRunState::Idle, |(_, _, state)| {
                crate::scripts::ScriptRunState::from_script(state)
            }),
        }
    }
    /// Why a host paint control may not issue its row for `name` now, or `None` while
    /// its binding holds: same profile, slot run, frame generation, advertised control,
    /// and run state.
    pub(crate) fn paint_control_refusal(
        &self,
        name: &str,
        activation: &crate::scripts::ControlActivation,
    ) -> Option<&'static str> {
        if self.profile_identity_or_synthetic(name) != activation.profile {
            return Some("the paint control belongs to another profile");
        }
        let run = self.paint_run(name);
        if run.run != Some(activation.run) {
            return Some("the paint control's run has ended");
        }
        let current = self
            .status(name)
            .and_then(|status| status.script_paint.as_deref());
        if !current.is_some_and(|paint| {
            paint.generation == activation.generation
                && crate::scripts::advertises_control(paint, activation.control)
        }) {
            return Some("the paint control's frame is stale");
        }
        if !activation.control.applies(run.state) {
            return Some("the run no longer takes this paint control");
        }
        None
    }
    /// `name`'s script lifecycle state; `Idle` without a play or a script.
    pub fn script_state(&self, name: &str) -> crate::scripts::ScriptRunState {
        self.play
            .as_ref()
            .map_or(crate::scripts::ScriptRunState::Idle, |play| {
                crate::scripts::ScriptRunState::from_script(play.script_state(name))
            })
    }
    /// Run an operator-typed debug command on `name`'s slot.
    pub(crate) fn debug_command(&self, name: &str, cmd: &str) -> Result<(), String> {
        let play = self.play.as_ref().ok_or("no active play session")?;
        play.cheat(name, cmd).map_err(|refusal| refusal.to_string())
    }
    /// Queue a front-end-owned cheat (the tutorial probe and skip, the
    /// panel's rail cheat buttons) on `name`'s slot without making it a
    /// Debug-tab reply probe.
    pub(crate) fn debug_command_internal(&self, name: &str, cmd: &str) -> Result<(), String> {
        let play = self.play.as_ref().ok_or("no active play session")?;
        play.cheat_internal(name, cmd)
            .map_err(|refusal| refusal.to_string())
    }
    /// Kick `name`'s slot thread so a parked slot applies a draw, capture or
    /// focus change within a frame.
    pub fn wake_slot(&self, name: &str) {
        if let Some(play) = &self.play {
            play.wake(name);
        }
    }
    /// Kick every slot thread.
    pub fn wake_all_slots(&self) {
        if let Some(play) = &self.play {
            play.wake_all();
        }
    }
    /// `name`'s last script error, if any.
    pub fn script_last_error(&self, name: &str) -> Option<String> {
        self.play.as_ref()?.script_last_error(name)
    }
    /// `name`'s run progress, while a script run is armed.
    pub fn script_progress(&self, name: &str) -> Option<crate::progress::RunProgress> {
        self.play
            .as_ref()?
            .script_progress(name)
            .map(crate::progress::RunProgress::new)
    }
    /// Why queued script Starts are waiting, if they are.
    pub fn script_start_wait_reason(&self) -> Option<Arc<String>> {
        self.play.as_ref()?.script_start_wait_reason()
    }
    /// Deliver a paint-button click to `name`'s script (the
    /// `ScriptPaintInput` dispatch target).
    pub(crate) fn script_paint_click(&self, name: &str, id: &str, generation: u64) {
        if let Some(play) = &self.play {
            play.script_paint_click(name, id, generation);
        }
    }
    /// Deliver a paint chrome selection to `name`'s script (the
    /// `ScriptPaintInput` dispatch target).
    pub(crate) fn script_paint_select(
        &self,
        name: &str,
        key: &str,
        select_name: &str,
        generation: u64,
    ) {
        if let Some(play) = &self.play {
            play.script_paint_select(name, key, select_name, generation);
        }
    }
    /// Whether `name`'s script is paused (its Pause button reads Resume).
    pub fn script_paused(&self, name: &str) -> bool {
        self.play
            .as_ref()
            .is_some_and(|play| play.script_state(name) == script::RunState::Paused)
    }
}
