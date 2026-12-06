use super::*;

pub(super) struct FrameAckState {
    pub(super) receiver: Receiver<()>,
    pub(super) pending: bool,
    pub(super) disconnected: bool,
}

pub(super) struct FrameDispatch {
    pub(super) state: Arc<Mutex<FrameAckState>>,
    pub(super) watchdog: FrameWatchdog,
}

pub(super) struct FrameWatchdog {
    pub(super) teardown: Arc<Mutex<Teardown>>,
    pub(super) terminate: Arc<OnceLock<v8::IsolateHandle>>,
    pub(super) logs: Arc<Mutex<Vec<String>>>,
    pub(super) ready: Arc<std::sync::atomic::AtomicBool>,
}

impl FrameDispatch {
    pub(super) fn handle(self: &Arc<Self>) -> Arc<dyn script::surface::ClientFrameDispatch> {
        Arc::clone(self) as Arc<dyn script::surface::ClientFrameDispatch>
    }
}

impl script::surface::ClientFrameDispatch for FrameDispatch {
    fn wait_for_ack(&self) -> bool {
        let deadline = Instant::now() + CLIENT_FRAME_ACK_TIMEOUT;
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return false,
        };
        if !state.pending {
            return false;
        }
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            match state
                .receiver
                .recv_timeout(remaining.min(CLIENT_FRAME_ACK_POLL))
            {
                Ok(()) => {
                    state.pending = false;
                    return true;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    state.pending = false;
                    state.disconnected = true;
                    return false;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.watchdog.interrupt_slow_execution();
                }
            }
        }
    }
}

impl FrameWatchdog {
    pub(super) fn interrupt_slow_execution(&self) {
        interrupt_slow_execution_shared(
            &self.teardown,
            self.terminate.get(),
            &self.logs,
            self.ready.load(std::sync::atomic::Ordering::Acquire),
        );
    }
}

pub(super) fn register_execution_deadline(
    teardown: &Arc<Mutex<Teardown>>,
    handle: v8::IsolateHandle,
    id: u64,
    owner: teardown::ExecutionInterrupt,
    at: Instant,
) -> Result<(), LoadIsolateError> {
    #[cfg(any(test, feature = "test-hooks"))]
    let injected = teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned")
        .fail_execution_registration;
    #[cfg(not(any(test, feature = "test-hooks")))]
    let injected: Option<teardown::DeadlineRefusal> = None;
    if let Some(reason) = injected {
        return Err(match reason {
            teardown::DeadlineRefusal::Capacity => LoadIsolateError::SupervisorCapacity,
            teardown::DeadlineRefusal::Stopped => {
                LoadIsolateError::Supervisor("supervisor worker stopped".into())
            }
        });
    }
    supervisor::get()?.arm_execution(Arc::clone(teardown), handle, id, owner, at)
}

pub(super) fn arm_active_execution_deadline_shared(
    teardown: &Arc<Mutex<Teardown>>,
    terminate: Option<&v8::IsolateHandle>,
    logs: &Mutex<Vec<String>>,
    owner: teardown::ExecutionInterrupt,
) {
    let Some(handle) = terminate else {
        return;
    };
    let armed = teardown::arm_active_execution_deadline(teardown, handle, owner, |id, at| {
        register_execution_deadline(teardown, handle.clone(), id, owner, at)
    });
    if let Err(error) = armed {
        logs.lock()
            .expect("isolate log mutex is not poisoned")
            .push(error.to_string());
    }
}

pub(super) fn interrupt_slow_execution_shared(
    teardown: &Arc<Mutex<Teardown>>,
    terminate: Option<&v8::IsolateHandle>,
    logs: &Mutex<Vec<String>>,
    ready: bool,
) {
    match teardown::watchdog_look(teardown, ready, Instant::now()) {
        None => {}
        Some(teardown::WatchdogLook::Within) => arm_active_execution_deadline_shared(
            teardown,
            terminate,
            logs,
            teardown::ExecutionInterrupt::Watchdog,
        ),
        Some(teardown::WatchdogLook::Past { id, tick, elapsed }) => {
            let fired = teardown::fire_execution_interrupt(
                teardown,
                terminate,
                id,
                teardown::ExecutionInterrupt::Watchdog,
            );
            if fired {
                let line = if tick == RECOVERY_ANCHOR_TICK {
                    format!("interrupted slow recoveryAnchor ({elapsed:?})")
                } else if tick == FRAME_CALLBACK_TICK {
                    format!("interrupted slow client-frame callback ({elapsed:?})")
                } else {
                    format!("interrupted slow tick {tick} ({elapsed:?})")
                };
                logs.lock()
                    .expect("isolate log mutex is not poisoned")
                    .push(line);
            }
        }
    }
}
