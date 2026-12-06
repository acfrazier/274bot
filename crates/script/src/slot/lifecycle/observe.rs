//! Per-frame surface observation: ready polling, script cuts and the stop
//! channel, plus the runtime-state mirror the UI reads.

use super::*;

impl SlotScript {
    pub(in crate::slot) fn sync_runtime_state(&self) {
        let state = match self.state {
            RunState::Idle => match self.lifecycle_receipt.as_ref().map(|receipt| receipt.state) {
                Some(ScriptTerminalState::Failed) => RuntimeRunState::Crashed,
                Some(
                    ScriptTerminalState::Stopped
                    | ScriptTerminalState::Completed
                    | ScriptTerminalState::Cancelled,
                ) => RuntimeRunState::Stopped,
                None => {
                    let current = self.runtime_context.state();
                    if current.aborted() {
                        current
                    } else {
                        RuntimeRunState::Idle
                    }
                }
            },
            RunState::Starting | RunState::Running => RuntimeRunState::Running,
            RunState::Paused if !self.want_run => RuntimeRunState::Paused,
            RunState::Paused => RuntimeRunState::Running,
            RunState::Stopping => RuntimeRunState::Stopping,
            RunState::Error => RuntimeRunState::Crashed,
        };
        self.runtime_context.set_state(state);
    }

    /// Resolve Start/Stop without blocking. The slot thread and UI pump
    /// call this once per frame.
    pub(in crate::slot) fn observe_surface_lifecycle(&mut self) {
        if let Some(isolate) = self.surface.as_ref() {
            if !self.surface_ready {
                match isolate.poll_ready() {
                    SurfaceReady::Pending => {}
                    SurfaceReady::Ready => self.finish_surface_setup(),
                    SurfaceReady::Failed(e) => self.fail_surface_setup(e),
                }
            }
        }
        self.sync_runtime_state();
        let script_cut = self
            .surface
            .as_ref()
            .is_some_and(|surface| surface.take_script_cut());
        if script_cut {
            self.handle_script_cut(Instant::now());
        }
        let Some(rx) = self.stop_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(completion) => self.finish_stop_completion(completion),
            Err(std::sync::mpsc::TryRecvError::Empty) => self.stop_rx = Some(rx),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.complete_stop(),
        }
    }

    /// A ready setup leaves Starting for Running (or Paused when the operator
    /// paused before ready) and arms the seat for the new execution.
    fn finish_surface_setup(&mut self) {
        self.surface_ready = true;
        self.setup_generation_base = None;
        if self.state == RunState::Starting {
            if self.want_run {
                self.state = RunState::Running;
                self.runtime_context.native_input().publish_live();
            } else {
                if let Some(isolate) = self.surface.as_ref() {
                    isolate.pause();
                }
                self.state = RunState::Paused;
            }
        }
        if self.incarnation != 0 {
            self.arm_seat(api::selected::RunKey {
                slot: self.incarnation,
                run: self.runtime_generation,
                session: self.work_epoch,
            });
        }
        self.settle_start(StartOutcome::Ready);
    }

    /// A failed setup tears the isolate down and reaps it as a failed Stop.
    fn fail_surface_setup(&mut self, e: String) {
        let isolate = self
            .surface
            .take()
            .expect("failed setup still owns isolate");
        self.teardown_api(StopReason::Replaced);
        let (tx, rx) = std::sync::mpsc::channel();
        isolate.stop(tx);
        self.stop_rx = Some(rx);
        self.surface_ready = false;
        self.state = RunState::Stopping;
        self.after_stop = AfterStop::Fail(e);
        self.want_run = false;
    }

    /// Record one completed stop's extension end, logs and hook failure,
    /// then finish the stop.
    fn finish_stop_completion(&mut self, completion: StopCompletion) {
        if let Some(end) = completion.extension_end {
            self.surface_terminal.get_or_insert_default().extension_end = Some(end);
        }
        self.pending_logs.extend(completion.logs);
        if let Some(failure) = completion.hook_failure {
            let diagnostic = format!("onStop failed ({}): {}", failure.code, failure.message);
            self.pending_logs.push(diagnostic.clone());
            self.last_error = Some(match self.last_error.take() {
                Some(reason) => format!("{reason}\n{diagnostic}"),
                None => diagnostic,
            });
        }
        self.complete_stop();
    }
}
