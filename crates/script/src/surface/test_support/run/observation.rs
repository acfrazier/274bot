use super::*;

impl SurfaceObservation for StubSurfaceRun {
    fn paint(&self) -> Option<Arc<ScriptPaint>> {
        record(&self.state, StubSurfaceOperation::Paint);
        self.state
            .reports
            .paint
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(Arc::clone)
    }

    fn paint_click(&self, id: &str) {
        record(
            &self.state,
            StubSurfaceOperation::PaintClick { id: id.to_owned() },
        );
    }

    fn paint_select(&self, key: &str, name: &str) {
        record(
            &self.state,
            StubSurfaceOperation::PaintSelect {
                key: key.to_owned(),
                name: name.to_owned(),
            },
        );
    }

    fn journal_paint_hidden(&self, now: Instant) -> bool {
        record(
            &self.state,
            StubSurfaceOperation::JournalPaintHidden { now },
        );
        self.state.journal_paint_hidden.load(Ordering::Acquire)
    }

    fn journal_wait(&self, _now: Instant) -> Option<super::super::super::JournalWait> {
        *self
            .state
            .reports
            .journal_wait
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn expired_hold_owners(&self, _now: Instant) -> [Option<api::identity::RequestId>; 2] {
        *self
            .state
            .reports
            .expired_hold_owners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn probe(&self, expr: &str) -> Result<serde_json::Value, SurfaceError> {
        record(
            &self.state,
            StubSurfaceOperation::Probe {
                expr: expr.to_owned(),
            },
        );
        let response = self
            .state
            .probe_response
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match response {
            Ok(value) => Ok(value),
            Err(message) => Err(SurfaceError::Probe(message)),
        }
    }

    fn drain_logs(&self) -> Vec<String> {
        record(&self.state, StubSurfaceOperation::DrainLogs);
        std::mem::take(
            &mut *self
                .state
                .queues
                .logs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn ignored_randoms(&self) -> Vec<String> {
        record(&self.state, StubSurfaceOperation::IgnoredRandoms);
        self.state
            .queues
            .ignored_randoms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn ignores_random(&self, name: &str) -> bool {
        record(
            &self.state,
            StubSurfaceOperation::IgnoresRandom {
                name: name.to_owned(),
            },
        );
        let folded_name = name.to_lowercase();
        self.state
            .queues
            .ignored_randoms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .any(|ignored| ignored.to_lowercase() == folded_name)
    }

    fn memory_metrics(&self) -> Option<serde_json::Value> {
        record(&self.state, StubSurfaceOperation::MemoryMetrics);
        self.state
            .reports
            .memory_metrics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn memory_progress(&self) -> serde_json::Value {
        record(&self.state, StubSurfaceOperation::MemoryProgress);
        self.state
            .memory_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    #[cfg(feature = "test-hooks")]
    fn seat_batch_backlog(&self) -> usize {
        let backlog = self
            .state
            .queues
            .seat_batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len();
        record(&self.state, StubSurfaceOperation::SeatBatchBacklog);
        backlog
    }

    #[cfg(feature = "test-hooks")]
    fn held_fold_len(&self) -> usize {
        let retained = self
            .state
            .queues
            .seat_batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|batch| batch.held_fold)
            .count();
        record(&self.state, StubSurfaceOperation::HeldFoldLen);
        retained
    }

    #[cfg(any(test, feature = "test-hooks"))]
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
