use super::*;

impl SurfaceObservation for LuauSurfaceRun {
    fn paint(&self) -> Option<Arc<ScriptPaint>> {
        self.paint.clone()
    }

    fn paint_click(&self, _id: &str) {}

    fn paint_select(&self, _key: &str, _name: &str) {}

    fn journal_paint_hidden(&self, _now: Instant) -> bool {
        false
    }

    fn journal_wait(&self, _now: Instant) -> Option<JournalWait> {
        None
    }

    fn expired_hold_owners(&self, _now: Instant) -> [Option<RequestId>; 2] {
        [None, None]
    }

    fn probe(&self, _expr: &str) -> Result<serde_json::Value, SurfaceError> {
        Err(SurfaceError::Probe("not supported".to_owned()))
    }

    fn drain_logs(&self) -> Vec<String> {
        self.state.drain_logs()
    }

    fn ignored_randoms(&self) -> Vec<String> {
        Vec::new()
    }

    fn ignores_random(&self, _name: &str) -> bool {
        false
    }

    fn memory_metrics(&self) -> Option<serde_json::Value> {
        self.vm.as_ref().map(|vm| {
            serde_json::json!({
                "used_bytes": vm.lua.used_memory(),
                "soft_limit_bytes": SOFT_MEMORY_LIMIT_BYTES,
                "hard_limit_bytes": HARD_MEMORY_LIMIT_BYTES,
            })
        })
    }

    fn memory_progress(&self) -> serde_json::Value {
        self.memory_metrics()
            .unwrap_or_else(|| serde_json::json!({"available": false}))
    }

    #[cfg(feature = "test-hooks")]
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    #[cfg(feature = "test-hooks")]
    fn seat_batch_backlog(&self) -> usize {
        self.state
            .client_lock()
            .map_or(0, |client| client.queued_batch_count())
    }

    #[cfg(feature = "test-hooks")]
    fn held_fold_len(&self) -> usize {
        self.state
            .client_lock()
            .map_or(0, |client| client.held_fold_len())
    }
}
