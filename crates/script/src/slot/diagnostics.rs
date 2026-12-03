//! Memory metrics, lifecycle receipts, log draining and test accessors.

use super::*;

impl SlotScript {
    pub fn memory_metrics(&self) -> Option<serde_json::Value> {
        self.surface
            .as_ref()
            .and_then(|surface| surface.memory_metrics())
    }

    pub fn memory_progress(&self) -> serde_json::Value {
        self.surface.as_ref().map_or_else(
            || serde_json::json!({}),
            |surface| surface.memory_progress(),
        )
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Latest ScriptRunner.stop receipt. Reading it never drains panel logs.
    pub fn lifecycle_receipt(&self) -> Option<ScriptLifecycleReceipt> {
        self.lifecycle_receipt.clone()
    }
    /// Generation whose Failed, Stopped, or Completed lifecycle releases host navigation.
    /// Copies only the scalar; the receipt's diagnostic remains borrowed in place.
    pub fn terminal_lifecycle_generation(&self) -> Option<u64> {
        let receipt = self.lifecycle_receipt.as_ref()?;
        matches!(
            receipt.state,
            ScriptTerminalState::Failed
                | ScriptTerminalState::Stopped
                | ScriptTerminalState::Completed
        )
        .then_some(receipt.runtime_generation)
    }

    /// Reason of the latest lifecycle receipt when a run at or after
    /// `generation` ended Failed. A watchdog restart issues a newer
    /// generation, so that run's failure counts; an older generation belongs
    /// to an earlier run. The reason stays borrowed in place.
    pub fn failed_lifecycle_since(&self, generation: u64) -> Option<&str> {
        self.lifecycle_receipt
            .as_ref()
            .filter(|receipt| {
                receipt.state == ScriptTerminalState::Failed
                    && receipt.runtime_generation >= generation
            })
            .map(|receipt| receipt.reason.as_str())
    }

    /// Drain isolate tick / `this.log` lines. Tick errors update
    /// [`Self::last_error`]. Copies are kept for [`Self::take_pending_logs`].
    pub fn drain_logs(&mut self) -> Vec<String> {
        self.observe_lifecycle();
        let (logs, outcomes, stopped, script_stop) = match &self.surface {
            Some(isolate) => {
                let logs = isolate.drain_logs();
                let outcomes = isolate.drain_tick_outcomes();
                (
                    logs,
                    outcomes,
                    isolate.stopped(),
                    isolate.script_stop_receipt(),
                )
            }
            None => (Vec::new(), Vec::new(), false, None),
        };
        for outcome in outcomes {
            match outcome {
                crate::surface::TickOutcome::Error {
                    tick,
                    generation,
                    message,
                } => {
                    self.last_error = Some(format!("tick {tick}: {message}"));
                    self.active_tick_error_generation = Some(generation);
                }
                crate::surface::TickOutcome::Success { generation, .. }
                    if self.active_tick_error_generation == Some(generation) =>
                {
                    self.last_error = None;
                    self.active_tick_error_generation = None;
                }
                crate::surface::TickOutcome::Success { .. } => {}
            }
        }
        self.pending_logs.extend(logs.iter().cloned());
        if stopped {
            let runtime_generation = self.runtime_generation;
            match script_stop {
                // The runtime ended the run itself: a failed card, not a
                // stop the script asked for.
                Some(crate::surface::ScriptStopReceipt {
                    tick,
                    reason,
                    failure: Some(code),
                }) => self.stop_blocked(
                    ScriptFailure {
                        code: Arc::from(code),
                        message: Arc::from(reason),
                    },
                    tick,
                ),
                Some(receipt) => {
                    self.stop();
                    api::host_log!(
                        api::hostlog::Category::ScriptLifecycle,
                        api::hostlog::Level::Info,
                        "script requested stop tick={} reason={}",
                        receipt.tick,
                        receipt.reason
                    );
                    self.last_error = Some(format!(
                        "script requested stop on tick {}: {}",
                        receipt.tick, receipt.reason
                    ));
                    self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
                        runtime_generation,
                        state: ScriptTerminalState::Stopped,
                        tick: receipt.tick,
                        reason: receipt.reason,
                    });
                    self.runtime_context.set_stop_reason(
                        self.lifecycle_receipt
                            .as_ref()
                            .map(|receipt| receipt.reason.clone()),
                    );
                }
                None => self.stop(),
            }
            self.observe_lifecycle();
        }
        self.sync_runtime_state();
        logs
    }

    /// Take log lines staged by [`Self::drain_logs`] (panel log pane).
    pub fn take_pending_logs(&mut self) -> Vec<String> {
        self.observe_lifecycle();
        std::mem::take(&mut self.pending_logs)
    }

    /// Whether a surface run is installed.
    pub fn surface_active(&self) -> bool {
        self.surface.is_some()
    }

    /// Borrow the active run for cross-crate surface-owner tests.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn with_surface_run_for_test<R>(
        &mut self,
        inspect: impl FnOnce(&mut dyn SurfaceRun) -> R,
    ) -> Option<R> {
        self.surface.as_mut().map(|run| inspect(run.as_mut()))
    }

    /// Whether the surface retains facts from an accepted snapshot.
    #[doc(hidden)]
    pub fn has_posted_snapshot(&self) -> bool {
        self.posted_snapshot_facts().is_some()
    }
}
