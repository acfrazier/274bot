use super::*;


impl LoadIsolate {
    /// Post the host's FlatBuffer snapshot blob, decoded on the isolate thread into the JS scene
    /// before the next dispatched tick. `false` after `MAX_QUEUED_COMMANDS` unconsumed commands;
    /// the caller must then send a keyframe, and the next tick is refused.
    pub fn post_snapshot(&self, bytes: Vec<u8>) -> bool {
        let refused = self.backlogged();
        self.snapshot_refused
            .store(refused, std::sync::atomic::Ordering::Release);
        if refused {
            return false;
        }
        let message = SnapshotMessage {
            #[cfg(feature = "memory-profile")]
            _lease: crate::runtime::memory_profile::SnapshotLease::new(
                self.counters.clone(),
                bytes.len(),
                bytes.capacity(),
            ),
            bytes,
        };
        self.send(IsolateCmd::Input(InputCmd::Snapshot(message)));
        true
    }

    /// The isolate thread has not consumed [`MAX_QUEUED_COMMANDS`] commands.
    pub(super) fn backlogged(&self) -> bool {
        self.queued.load(std::sync::atomic::Ordering::Acquire) >= MAX_QUEUED_COMMANDS
    }

    /// Queue one command, counted until the isolate thread receives it.
    /// `false`: the thread is gone and nothing will receive it.
    pub(super) fn send(&self, cmd: IsolateCmd) -> bool {
        self.queued
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if self.tx.send(cmd).is_ok() {
            return true;
        }
        self.queued
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        false
    }

    /// Queue one host-owned client frame and return a bounded receipt waiter.
    /// The caller must release the slot mutex before waiting on the receipt.
    pub(crate) fn begin_client_frame(
        &mut self,
    ) -> Option<Arc<dyn script::surface::ClientFrameDispatch>> {
        let mut state = match self.frame_ack_state.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        if state.pending {
            match state.receiver.try_recv() {
                Ok(()) => state.pending = false,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    state.pending = false;
                    state.disconnected = true;
                    return None;
                }
            }
        }
        if state.disconnected
            || self
                .frame_interest
                .load(std::sync::atomic::Ordering::Acquire)
                == 0
            || self.stopped.load(std::sync::atomic::Ordering::Acquire)
            || self.teardown_blocks_dispatch()
        {
            return None;
        }
        let _ = self.poll_ready();
        if !self.send(IsolateCmd::Run(RunCmd::ClientFrame)) {
            return None;
        }
        state.pending = true;
        drop(state);
        Some(self.frame_dispatch.handle())
    }

    /// Post available loadouts before subsequent tick commands.
    pub fn post_loadouts(&self, loadouts: &[api::loadout::Loadout]) {
        self.send(IsolateCmd::Input(InputCmd::Loadouts(loadouts.to_vec())));
    }

    /// Deliver a broker batch without allowing it to grow the isolate command
    /// queue without bound. `false` means the recipient is stale or backlogged.
    pub fn post_channel_events(&self, bytes: Vec<u8>) -> bool {
        if self.backlogged()
            || self.stopped.load(std::sync::atomic::Ordering::Acquire)
            || self.teardown_blocks_dispatch()
        {
            return false;
        }
        self.send(IsolateCmd::Input(InputCmd::Channel(bytes)))
    }

    /// Use the slot's frozen `RecoveryHints` for this isolate, so a watchdog
    /// restart finds what the previous run latched.
    pub fn post_recovery_hints(&self, hints: std::sync::Arc<RecoveryHintsCell>) {
        self.send(IsolateCmd::Input(InputCmd::RecoveryHints(hints)));
    }

    /// Post the slot's bound world type: the host profile fact the native cast
    /// step reads, for the compat spell checks.
    pub fn post_world_members(&self, world_members: api::selected::Truth) {
        self.send(IsolateCmd::Input(InputCmd::WorldMembers(world_members)));
    }

    /// Post the merged operator settings bag; the prelude's `this.settings.*` reads it from
    /// `__rs2b0t_host.settingsBag`.
    pub fn post_settings_bag(&self, bag: &serde_json::Map<String, serde_json::Value>) {
        self.send(IsolateCmd::Input(InputCmd::Settings(bag.clone())));
    }

    /// Dispatch one observed game tick; an execution still running past `EXECUTION_WATCHDOG_HORIZON`
    /// is interrupted and its stale ticks skipped.
    pub fn on_game_tick(&self, snap_tick: u64) {
        self.on_game_tick_at(snap_tick, 0);
    }

    /// Dispatch one observed game tick, tagging produced mouse rows with
    /// the native permit identity that was live at production.
    pub fn on_game_tick_at(&self, snap_tick: u64, input_identity: u64) {
        self.dispatch_tick(snap_tick, input_identity, 0, TickMode::Full);
    }

    /// Recheck parked waits against changed evidence without advancing tick listeners, machines or
    /// `loop`; native input identity remains the separate interaction authority fence.
    pub fn on_snapshot_change_at(
        &self,
        snap_tick: u64,
        input_identity: u64,
        evidence_sequence: u64,
    ) {
        self.dispatch_tick(
            snap_tick,
            input_identity,
            evidence_sequence,
            TickMode::WaitOnly,
        );
    }

    /// Dispatch the posted seat-answer page: step, resume and settle only changed rows at the latest
    /// tick, releasing terminals above `release_floor`. `false` means nothing was queued.
    pub fn on_seat_page_at(&self, snap_tick: u64, input_identity: u64, release_floor: u64) -> bool {
        self.dispatch_tick(
            snap_tick,
            input_identity,
            0,
            TickMode::SeatPage { release_floor },
        )
    }

    /// Record a producer delta that carries changed evidence.
    pub(crate) fn record_snapshot_evidence_change(&self, changed: bool) {
        if changed {
            let mut state = self
                .teardown
                .lock()
                .expect("isolate teardown state mutex is not poisoned");
            state.snapshot_evidence_sequence = state.snapshot_evidence_sequence.wrapping_add(1);
        }
    }

    /// Current producer evidence generation, independent of native identity.
    pub(crate) fn snapshot_evidence_sequence(&self) -> u64 {
        self.teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .snapshot_evidence_sequence
    }

    pub(super) fn dispatch_tick(
        &self,
        snap_tick: u64,
        input_identity: u64,
        evidence_sequence: u64,
        mode: TickMode,
    ) -> bool {
        // Before Ready no tick has started, so none can be over budget.
        let ready = self.poll_ready() == Ready::Ready;
        self.pump_logs();
        if self.stopped.load(std::sync::atomic::Ordering::Acquire)
            || self.teardown_blocks_dispatch()
        {
            return false;
        }
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        // A wedged thread would skip this tick as stale and a refused snapshot would run the old
        // scene; keep the oldest unfinished tick in flight instead.
        let backlogged = self
            .snapshot_refused
            .swap(false, std::sync::atomic::Ordering::AcqRel)
            || self.backlogged();
        #[cfg(feature = "test-hooks")]
        let watchdog = !self
            .watchdog_suppressed
            .load(std::sync::atomic::Ordering::Acquire);
        #[cfg(not(feature = "test-hooks"))]
        let watchdog = true;
        if watchdog {
            self.interrupt_slow_execution(ready);
        }
        if !backlogged {
            *self
                .in_flight
                .lock()
                .expect("in-flight tick mutex is not poisoned") =
                Some((generation, snap_tick, Instant::now()));
        }
        if backlogged {
            return false;
        }
        #[cfg(feature = "memory-profile")]
        self.dispatched
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.send(IsolateCmd::Run(RunCmd::Tick {
            tick: snap_tick,
            generation,
            input_identity,
            evidence_sequence,
            mode,
        }))
    }
}
