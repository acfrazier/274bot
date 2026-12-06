use super::*;

impl SurfaceObservation for JsSurfaceRun {
    fn paint(&self) -> Option<Arc<ScriptPaint>> {
        self.isolate.paint()
    }

    fn paint_click(&self, id: &str) {
        self.isolate.paint_click(id);
    }

    fn paint_select(&self, key: &str, name: &str) {
        self.isolate.paint_select(key, name);
    }

    fn journal_paint_hidden(&self, now: Instant) -> bool {
        self.isolate.compat_journal_paint_hidden(now)
    }

    fn journal_wait(&self, now: Instant) -> Option<script::surface::JournalWait> {
        self.isolate.compat_journal_wait(now)
    }

    fn expired_hold_owners(&self, now: Instant) -> [Option<api::identity::RequestId>; 2] {
        self.isolate.compat_journal_expired_owners(now)
    }

    fn probe(&self, expr: &str) -> Result<serde_json::Value, SurfaceError> {
        self.isolate.probe(expr).map_err(SurfaceError::Probe)
    }

    fn drain_logs(&self) -> Vec<String> {
        self.isolate.drain_logs()
    }

    fn ignored_randoms(&self) -> Vec<String> {
        self.isolate.ignored_randoms()
    }

    fn ignores_random(&self, name: &str) -> bool {
        self.isolate.ignores_random(name)
    }

    fn memory_metrics(&self) -> Option<serde_json::Value> {
        #[cfg(feature = "memory-profile")]
        {
            Some(self.isolate.memory_metrics())
        }
        #[cfg(not(feature = "memory-profile"))]
        {
            None
        }
    }

    fn memory_progress(&self) -> serde_json::Value {
        #[cfg(feature = "memory-profile")]
        {
            let mut value = self.isolate.memory_progress();
            if let Some(fingerprint) = &self.last_snapshot {
                value["inventory"] = serde_json::json!(inventory_rows(&fingerprint.inv));
                value["bank"] = serde_json::json!(inventory_rows(&fingerprint.bank));
                value["bank_open"] = serde_json::json!(fingerprint.bank_open);
                value["bank_loaded"] = serde_json::json!(fingerprint.bank_loaded);
            }
            value
        }
        #[cfg(not(feature = "memory-profile"))]
        {
            serde_json::json!({})
        }
    }

    #[cfg(any(test, feature = "test-hooks"))]
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    #[cfg(feature = "test-hooks")]
    fn seat_batch_backlog(&self) -> usize {
        self.isolate.seat_batch_backlog()
    }

    #[cfg(feature = "test-hooks")]
    fn held_fold_len(&self) -> usize {
        self.isolate.held_fold_len()
    }
}
