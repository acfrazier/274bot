//! Script run control: Start, pause and Stop of one slot or many.

use super::*;
use crate::operations::{ActionKind, Outcome};

impl<Io> OperatorSession<Io> {
    /// Test helper for [`Self::start_script`], returning the refusal as text.
    /// Both execution kinds settle through [`Self::poll`], even while the slot is offline or queued.
    #[cfg(any(test, feature = "test-support"))]
    pub fn start_script_for_test(
        &mut self,
        name: &str,
        start: ScriptStart,
        identity: Option<String>,
    ) -> Result<OperationId, String> {
        self.start_script(name, start, identity)
            .map_err(|error| error.to_string())
    }

    pub(crate) fn start_script(
        &mut self,
        name: &str,
        start: ScriptStart,
        identity: Option<String>,
    ) -> Result<OperationId, script::StartLoadError> {
        let play = self
            .play
            .as_ref()
            .ok_or_else(|| script::StartLoadError::Refused("no play".into()))?;
        let compiled = start.is_compiled();
        match start.0 {
            ScriptStartKind::Compiled { id, bag } => play.script_start_typed(name, id, bag)?,
            #[cfg(feature = "js")]
            ScriptStartKind::Load {
                js,
                checked,
                bag,
                siblings,
            } => play.script_start_load_typed(name, js, checked, bag, siblings)?,
            #[cfg(feature = "luau")]
            ScriptStartKind::Luau { source, bag } => {
                play.script_start_luau_typed(name, source, bag)?
            }
        }
        if !compiled {
            if let Some(identity) = identity {
                play.script_attach_identity(name, identity);
            }
        }
        let op = self.operations.open(ActionKind::ScriptStart);
        self.operations.set(op, name, Outcome::PENDING);
        self.starts.insert(name.to_string(), op);
        Ok(op)
    }

    /// Pause `name`'s script, or resume it when paused.
    pub(crate) fn toggle_pause(&mut self, name: &str) -> OperationId {
        let paused = self
            .play
            .as_ref()
            .is_some_and(|play| play.script_state(name) == script::RunState::Paused);
        let action = if paused {
            ActionKind::ScriptResume
        } else {
            ActionKind::ScriptPause
        };
        let op = self.operations.open(action);
        match self.play.as_ref() {
            Some(play) if paused => play.script_resume(name),
            Some(play) => play.script_pause(name),
            None => {
                self.operations.set(op, name, Outcome::failed("no play"));
                return op;
            }
        }
        self.operations.set(op, name, Outcome::PENDING);
        op
    }

    /// Stop `name`'s script (teardown hook, instance dropped). Settles when
    /// the host reports the slot idle, including while offline.
    pub(crate) fn stop_script(&mut self, name: &str) -> OperationId {
        let op = self.operations.open(ActionKind::ScriptStop);
        match self.play.as_ref() {
            Some(play) => {
                play.script_stop(name);
                self.operations.set(op, name, Outcome::PENDING);
            }
            None => self.operations.set(op, name, Outcome::failed("no play")),
        }
        op
    }

    /// Ask every listed slot's live run to end the entry in flight, before
    /// any of them is stopped (ADR 0023 item 29). A Stop waits for its slot's
    /// dispatch. Without the requests, each later slot would run its tick to
    /// the end, and then new ticks, while the earlier slots stop.
    pub(crate) fn post_script_stops(&self, names: &[String]) {
        if let Some(play) = self.play.as_ref() {
            for name in names {
                play.script_post_stop(name);
            }
        }
    }

    /// Stop every listed slot's script, including a slot still reaping a
    /// previous run with a replacement Start queued behind it: Stop drops
    /// that queued Start. Returns the operation and how many were stopped.
    pub(crate) fn stop_scripts(&mut self, names: &[String]) -> (OperationId, usize) {
        self.post_script_stops(names);
        let op = self.operations.open(ActionKind::ScriptStop);
        let mut stopped = 0;
        for name in names {
            let state = self
                .play
                .as_ref()
                .map_or(script::RunState::Idle, |play| play.script_state(name));
            let outcome = match (state, self.play.as_ref()) {
                (
                    script::RunState::Running
                    | script::RunState::Paused
                    | script::RunState::Starting
                    | script::RunState::Stopping,
                    Some(play),
                ) => {
                    play.script_stop(name);
                    stopped += 1;
                    Outcome::PENDING
                }
                _ => Outcome::skipped("no script"),
            };
            self.operations.set(op, name, outcome);
        }
        (op, stopped)
    }
}
