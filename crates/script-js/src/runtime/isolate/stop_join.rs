use super::*;

/// How an isolate is retired. A join stops with the JS stop hook; a validation
/// stop does not invoke the hook and reports through the validation owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Retirement {
    /// Stop with the JS stop hook, then join under supervision.
    Join,
    /// Validation isolate: stop without the hook.
    Validation,
}

impl Retirement {
    fn invokes_hook(self) -> bool {
        self == Self::Join
    }
}

impl Drop for LoadIsolate {
    fn drop(&mut self) {
        self.revoke_compat_journal();
        // Revoke the handle's authority even if its owner omitted join.
        // A live thread remains charged to the supervisor until real exit.
        teardown::revoke(&self.teardown);
        let _ = self.poll_ready();
        self.send(IsolateCmd::Run(RunCmd::Stop { invoke_hook: false }));
        self.fire_terminate();
        if let Some(handle) = self.handle.take() {
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                supervisor::get()
                    .expect("isolate creation initialized the supervisor")
                    .retain_uncredited(handle);
            }
        }
    }
}

impl LoadIsolate {
    /// Resolve setup without blocking. Called from the slot's per-frame
    /// observe. Commands already queue until this returns [`Ready::Ready`].
    pub fn poll_ready(&self) -> Ready {
        self.resolve_setup(None)
    }

    pub(super) fn resolve_setup(&self, block_until: Option<Instant>) -> Ready {
        let mut setup = lock_after_isolate_failure(&self.setup);
        let (rx, deadline) = match &*setup {
            SetupState::Ready => return Ready::Ready,
            SetupState::Failed(e) => return Ready::Failed(e.clone()),
            SetupState::Pending { rx, deadline } => (rx, *deadline),
        };
        let outcome = loop {
            match receive_setup(rx, block_until, deadline) {
                Ok(SetupMessage::Interrupt(handle)) => self.adopt_setup_interrupt(handle),
                Ok(SetupMessage::Ready(Ok(()))) => break self.setup_ready(),
                Ok(SetupMessage::Ready(Err(e))) => break Ready::Failed(e),
                Err(true) => {
                    break Ready::Failed(format!(
                        "isolate init: {}",
                        mpsc::RecvTimeoutError::Disconnected
                    ));
                }
                Err(false) => {
                    if !setup_timed_out(block_until, deadline) {
                        return Ready::Pending;
                    }
                    break Ready::Failed(format!(
                        "isolate init: {}",
                        mpsc::RecvTimeoutError::Timeout
                    ));
                }
            }
        };
        *setup = setup_state_for(&outcome);
        drop(setup);
        if matches!(outcome, Ready::Failed(_)) {
            // A setup deadline or wire failure is still an owned runtime; serialize termination with
            // hook entry so a concurrent Stop cannot make it an onStop interrupt.
            self.fire_before_hook();
        }
        outcome
    }

    /// Adopts the startup interrupt handle, which setup owns independently of Ready/Failed so a
    /// startup eval can be interrupted; when teardown is already unwinding it terminates now.
    fn adopt_setup_interrupt(&self, handle: v8::IsolateHandle) {
        let _ = self.terminate.set(handle);
        let st = lock_after_isolate_failure(&self.teardown);
        if st.state.is_unwinding() {
            // Serialized with Hook entry: join can never fire
            // this startup/tick interrupt after onStop begins.
            self.fire_terminate();
        }
    }

    /// Setup is ready: a tick queued before setup starts now, so its budget is measured from here.
    fn setup_ready(&self) -> Ready {
        self.frame_ready
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(entry) = lock_after_isolate_failure(&self.in_flight).as_mut() {
            entry.2 = Instant::now();
        }
        Ready::Ready
    }

    pub(super) fn fire_terminate(&self) {
        if let Some(handle) = self.terminate.get() {
            handle.terminate_execution();
        }
    }

    /// Terminate setup/tick failure while it is still before Hook.
    pub(super) fn fire_before_hook(&self) {
        teardown::terminate_before_hook(&self.teardown, self.terminate.get());
    }

    /// Transfer Stop and actual join custody to the one process supervisor.
    /// The slot receives a receipt only after join or credited quarantine.
    pub fn join_detached(self, done: Sender<StopCompletion>) {
        self.retire(Retirement::Join, done);
    }

    pub(super) fn retire(self, mode: Retirement, done: Sender<StopCompletion>) {
        self.revoke_compat_journal();
        self.send(IsolateCmd::Run(RunCmd::Stop {
            invoke_hook: mode.invokes_hook(),
        }));
        teardown::begin_stop(&self.teardown, self.terminate.get());
        supervisor::get()
            .expect("isolate creation initialized the supervisor")
            .retire(self, done, mode == Retirement::Validation);
    }

    /// Synchronous test/embedder stop uses the same process retirement owner.
    /// A failed retiree stays owned after this bounded wait returns.
    pub fn join(self) -> Vec<String> {
        self.join_inner()
    }

    pub(super) fn join_inner(self) -> Vec<String> {
        let (tx, rx) = mpsc::channel();
        self.retire(Retirement::Join, tx);
        rx.recv_timeout(SETUP_TIMEOUT + JOIN_TIMEOUT + Duration::from_secs(1))
            .map(|completion| completion.logs)
            .unwrap_or_else(|_| vec!["JS isolate still retiring under process supervision".into()])
    }

    pub(super) fn teardown_blocks_dispatch(&self) -> bool {
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .state
            .blocks_dispatch()
    }
}

/// The next setup message, waiting up to `block_until` (never past the setup deadline) when it is
/// given. `Err` carries whether the setup channel disconnected.
fn receive_setup(
    rx: &Receiver<SetupMessage>,
    block_until: Option<Instant>,
    deadline: Instant,
) -> Result<SetupMessage, bool> {
    match block_until {
        None => rx
            .try_recv()
            .map_err(|e| matches!(e, mpsc::TryRecvError::Disconnected)),
        Some(until) => rx
            .recv_timeout(
                until
                    .min(deadline)
                    .saturating_duration_since(Instant::now()),
            )
            .map_err(|e| matches!(e, mpsc::RecvTimeoutError::Disconnected)),
    }
}

/// Whether a setup wait has reached the setup deadline or the caller's bound.
fn setup_timed_out(block_until: Option<Instant>, deadline: Instant) -> bool {
    Instant::now() >= deadline || block_until.is_some_and(|until| Instant::now() >= until)
}

fn setup_state_for(outcome: &Ready) -> SetupState {
    match outcome {
        Ready::Ready => SetupState::Ready,
        Ready::Failed(e) => SetupState::Failed(e.clone()),
        Ready::Pending => unreachable!("pending returns above"),
    }
}
