//! The stub factory: one stub run per successful spawn, with scripted spawn failures.

use super::*;

/// A factory that creates a distinct stub run for every successful spawn.
/// It retains no recovery-hints cell. Each run keeps the exact cell supplied
/// by its caller, so slot ownership and restart identity remain observable.
#[derive(Default)]
pub struct StubSurfaceFactory {
    kind: Option<SurfaceKind>,
    runs: Mutex<Vec<StubSurfaceHandle>>,
    next_spawn_errors: Mutex<VecDeque<String>>,
    spawn_attempts: AtomicUsize,
    spawned_world_members: Mutex<Vec<api::selected::Truth>>,
}

impl StubSurfaceFactory {
    /// Create an empty stub factory for `SurfaceKind::Js`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty stub factory for `kind`.
    pub fn for_kind(kind: SurfaceKind) -> Self {
        Self {
            kind: Some(kind),
            ..Self::default()
        }
    }

    /// Make the next spawn fail with `message`.
    pub fn fail_next_spawn(&self, message: impl Into<String>) {
        self.next_spawn_errors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(message.into());
    }

    /// Return the number of spawn attempts, including failed attempts.
    pub fn spawn_attempts(&self) -> usize {
        self.spawn_attempts.load(Ordering::Acquire)
    }

    /// The world type the slot passed to each spawn attempt, in order.
    pub fn spawned_world_members(&self) -> Vec<api::selected::Truth> {
        self.spawned_world_members
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Return handles for every successful run, in spawn order.
    pub fn runs(&self) -> Vec<StubSurfaceHandle> {
        self.runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Return the successful run at `index`, if one exists.
    pub fn run(&self, index: usize) -> Option<StubSurfaceHandle> {
        self.runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(index)
            .cloned()
    }

    /// Return the most recently spawned run, if one exists.
    pub fn last_run(&self) -> Option<StubSurfaceHandle> {
        self.runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last()
            .cloned()
    }
}

impl SurfaceFactory for StubSurfaceFactory {
    fn kind(&self) -> SurfaceKind {
        self.kind.unwrap_or(SurfaceKind::Js)
    }

    fn spawn(
        &self,
        start: &SurfaceStart,
        execution: ExecutionId,
        recovery_hints: Arc<RecoveryHintsCell>,
        world_members: api::selected::Truth,
    ) -> Result<Box<dyn SurfaceRun>, SurfaceError> {
        self.spawn_attempts.fetch_add(1, Ordering::Relaxed);
        self.spawned_world_members
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(world_members);
        if start.card.kind() != self.kind() {
            return Err(SurfaceError::ForeignCard(self.kind()));
        }
        let spawn_error = self
            .next_spawn_errors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front();
        if let Some(message) = spawn_error {
            return Err(SurfaceError::Spawn(message));
        }
        let run = StubSurfaceRun::new(start.clone(), execution, recovery_hints);
        self.runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(run.handle());
        Ok(Box::new(run))
    }
}
