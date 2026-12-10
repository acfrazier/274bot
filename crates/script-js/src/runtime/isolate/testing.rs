use super::*;

impl LoadIsolate {
    /// Deliver a client-loop frame through the real BotHost producer in tests.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn test_client_frame(&mut self) -> bool {
        self.begin_client_frame()
            .is_some_and(|dispatch| dispatch.wait_for_ack())
    }

    /// Stop the host watchdog from interrupting a slow execution, so a slow
    /// test execution ends on its own.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn suppress_execution_watchdog_for_test(&self) {
        self.watchdog_suppressed
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Queue a seat page dispatch directly, without sampling or arming the host watchdog.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn enqueue_seat_page_without_watchdog_for_test(&self, snap_tick: u64, release_floor: u64) {
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        self.send(IsolateCmd::Run(RunCmd::Tick {
            tick: snap_tick,
            generation,
            input_identity: 0,
            evidence_sequence: 0,
            mode: TickMode::SeatPage { release_floor },
        }));
    }

    /// Block the isolate thread until the guard drops; every command queued after this call waits
    /// behind it.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn block_thread_for_test(&self) -> ThreadBlock {
        let gate = std::sync::Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let entered = std::sync::Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        self.send(IsolateCmd::Host(HostCmd::TestBlock {
            release: std::sync::Arc::clone(&gate),
            entered: std::sync::Arc::clone(&entered),
        }));
        let (lock, cv) = &*entered;
        let mut seen = lock.lock().expect("test block gate mutex is not poisoned");
        while !*seen {
            let (next, timeout) = cv
                .wait_timeout(seen, Duration::from_secs(10))
                .expect("test block gate mutex is not poisoned");
            seen = next;
            assert!(
                !timeout.timed_out(),
                "the isolate thread never reached the test block"
            );
        }
        ThreadBlock { gate }
    }

    /// Queue one command that does nothing, to fill the isolate's backlog.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn queue_noop_for_test(&self) {
        self.send(IsolateCmd::Host(HostCmd::TestNoop));
    }

    /// Collect V8 garbage on the isolate thread and return its used heap.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn collected_heap_bytes_for_test(&self) -> Result<usize, String> {
        Ok(self.heap_usage_for_test(true)?.used_heap_size)
    }

    /// Read V8's account of the isolate's memory on the isolate thread, after a full collection
    /// when `collect` is set.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn heap_usage_for_test(&self, collect: bool) -> Result<crate::HeapUsage, String> {
        let (reply, rx) = mpsc::channel();
        if !self.send(IsolateCmd::Host(HostCmd::TestHeapUsage { collect, reply })) {
            return Err("heap usage: isolate thread gone".into());
        }
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|error| format!("heap usage: {error}"))
    }

    /// The backlog counter that the dispatch check compares with its bound.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn queued_commands_for_test(&self) -> usize {
        self.queued.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The `SeatPage` commands that passed the early gate and ran.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn executed_seat_pages_for_test(&self) -> u64 {
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .executed_seat_pages
    }

    /// The producer evidence generation of the posted pages: changed seat
    /// pages may advance it, the seat page command must not.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn snapshot_evidence_sequence_for_test(&self) -> u64 {
        self.snapshot_evidence_sequence()
    }

    /// The isolate thread's machine host snapshot; a round trip that waits for every command queued
    /// before it.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn machine_host_for_test(&self) -> serde_json::Value {
        self.probe("JSON.parse(__rs2b0t_test_machine_host())")
            .expect("the machine host report")
    }

    /// Queue a game tick directly, without sampling or arming the watchdog, for slow-completion
    /// tests of the stale-window bookkeeping.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn enqueue_tick_without_watchdog_for_test(&self, snap_tick: u64) {
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        #[cfg(feature = "memory-profile")]
        self.dispatched
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.send(IsolateCmd::Run(RunCmd::Tick {
            tick: snap_tick,
            generation,
            input_identity: 0,
            evidence_sequence: 0,
            mode: TickMode::Full,
        }));
    }

    /// Test-only observation of the native ClientAdapter locBox demand flag.
    #[cfg(feature = "test-hooks")]
    pub fn loc_projection_wanted_for_test(&self) -> bool {
        self.loc_projection_interest
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Isolate-scoped seam: delay after the shared deadline is armed and
    /// before getter/body. Proves a late completion cannot cancel it.
    #[doc(hidden)]
    pub fn delay_onstop_after_deadline_arm(&self, delay: Duration) {
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .hook_entry_delay = Some(delay);
    }

    /// Isolate-scoped seam: refuse supervisor hook registration.
    #[doc(hidden)]
    pub fn fail_onstop_deadline_registration(&self) {
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .fail_hook_registration = true;
    }

    /// Isolate-scoped deadline refusal seam for capacity/stopped diagnostics.
    #[doc(hidden)]
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn fail_execution_deadline_registration(&self, stopped: bool) {
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .fail_execution_registration = Some(if stopped {
            teardown::DeadlineRefusal::Stopped
        } else {
            teardown::DeadlineRefusal::Capacity
        });
    }

    /// Give a success-path unit test enough scheduling headroom while
    /// retaining a bounded hook deadline.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn set_onstop_timeout_for_test(&self, timeout: Duration) {
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .test_hook_timeout = Some(timeout);
    }

    /// Take the raw current-generation interact batches the isolate thread
    /// sent since the last call, in arrival order and before host decoding.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn take_interact_wire_for_test(&self) -> Vec<Vec<u8>> {
        self.pump_logs();
        std::mem::take(&mut *lock_after_isolate_failure(&self.interact_wire))
    }

    #[cfg(feature = "test-hooks")]
    pub fn seat_batch_backlog(&self) -> usize {
        self.pump_logs();
        self.seat_batches
            .lock()
            .expect("seat batch queue mutex is not poisoned")
            .len()
    }

    /// Return the number of queued batches retained by the guardian fold.
    #[cfg(feature = "test-hooks")]
    pub fn held_fold_len(&self) -> usize {
        self.pump_logs();
        self.seat_batches
            .lock()
            .expect("seat batch queue mutex is not poisoned")
            .iter()
            .filter(|batch| batch.held_fold)
            .count()
    }
}
