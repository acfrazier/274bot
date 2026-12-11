use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mlua::{Error, Lua};
use script::native::{ScriptFailure, SettingsBag};
use script::surface::client::SeatClient;

use super::constants::{
    DISPATCH_BUDGET, LATCH_EMPTY, LATCH_INTERNAL, LATCH_MEMORY, LATCH_SELF_STOP,
    LATCH_STOP_REQUEST, LATCH_WATCHDOG, MAX_LOG_BYTES_PER_ENTRY, MAX_LOG_LINES_PER_ENTRY,
    MAX_LOG_LINE_BYTES, MAX_LOG_QUEUE_BYTES, MAX_LOG_QUEUE_LINES, NO_DEADLINE, PHASE_HOOK,
    PHASE_SETUP, SOFT_MEMORY_LIMIT_BYTES,
};

use super::failure::{
    error_has_lost_refusal, error_has_refusal, failure_for_latch, internal_failure, lost_text,
    refusal_text,
};
use super::support::lock;

#[cfg(feature = "test-hooks")]
pub(super) struct TestClocks {
    pub(super) elapsed_ns: AtomicU64,
    pub(super) dispatch_budget_ns: AtomicU64,
    pub(super) waiting_for_completion: AtomicBool,
    pub(super) wait_token: AtomicU64,
    pub(super) user_move_intent_seq: AtomicU64,
    pub(super) test_walk_generation: AtomicU64,
}

#[cfg(feature = "test-hooks")]
impl TestClocks {
    fn new() -> Self {
        Self {
            elapsed_ns: AtomicU64::new(0),
            dispatch_budget_ns: AtomicU64::new(DISPATCH_BUDGET.as_nanos() as u64),
            waiting_for_completion: AtomicBool::new(false),
            wait_token: AtomicU64::new(0),
            user_move_intent_seq: AtomicU64::new(0),
            test_walk_generation: AtomicU64::new(0),
        }
    }
}

pub(crate) struct RunState {
    pub(super) started: Instant,
    pub(super) phase: AtomicU8,
    pub(super) latch: AtomicU8,
    deadline_ns: AtomicU64,
    pub(super) sequence: AtomicU64,
    pub(super) execution_active: AtomicBool,
    pub(super) paused: AtomicBool,
    pub(super) stopping: AtomicBool,
    pub(super) vm_broken_after_self_stop: AtomicBool,
    pub(super) current_tick: AtomicU64,
    pub(super) wait_armed: AtomicBool,
    /// The request id of the awaited `api.combat.neural`, `0` when none: its
    /// completion resumes with the neural outcome shape, not a fight's.
    #[cfg(feature = "neural-combat")]
    pub(super) neural_wait: AtomicU64,
    #[cfg(feature = "scenario-luau")]
    pub(super) extension_wait_sequence: AtomicU64,
    #[cfg(feature = "scenario-luau")]
    pub(super) extension_finish_pending: AtomicBool,
    failure: Mutex<Option<ScriptFailure>>,
    hook_failure: Mutex<Option<ScriptFailure>>,
    pub(super) stop_receipt: Mutex<Option<script::surface::ScriptStopReceipt>>,
    pub(super) settings: Mutex<Arc<SettingsBag>>,
    pub(super) logs: Mutex<LogBuffer>,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    pub(super) outcomes: Mutex<VecDeque<script::surface::TickOutcome>>,
    pub(super) client: Mutex<SeatClient>,
    #[cfg(feature = "test-hooks")]
    pub(super) test_clocks: TestClocks,
}

impl RunState {
    pub(crate) fn game_data(&self) -> Option<&api::game_data::SelectedGameData> {
        self.game_data.as_deref()
    }

    pub(super) fn new(
        settings: Arc<SettingsBag>,
        game_data: Option<Arc<api::game_data::SelectedGameData>>,
        client: SeatClient,
    ) -> Self {
        Self {
            started: Instant::now(),
            phase: AtomicU8::new(PHASE_SETUP),
            latch: AtomicU8::new(LATCH_EMPTY),
            deadline_ns: AtomicU64::new(NO_DEADLINE),
            sequence: AtomicU64::new(0),
            execution_active: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            vm_broken_after_self_stop: AtomicBool::new(false),
            current_tick: AtomicU64::new(0),
            wait_armed: AtomicBool::new(false),
            #[cfg(feature = "neural-combat")]
            neural_wait: AtomicU64::new(0),
            #[cfg(feature = "scenario-luau")]
            extension_wait_sequence: AtomicU64::new(0),
            #[cfg(feature = "scenario-luau")]
            extension_finish_pending: AtomicBool::new(false),
            failure: Mutex::new(None),
            hook_failure: Mutex::new(None),
            stop_receipt: Mutex::new(None),
            settings: Mutex::new(settings),
            game_data,
            logs: Mutex::new(LogBuffer::default()),
            outcomes: Mutex::new(VecDeque::new()),
            client: Mutex::new(client),
            #[cfg(feature = "test-hooks")]
            test_clocks: TestClocks::new(),
        }
    }

    pub(super) fn phase(&self) -> u8 {
        self.phase.load(Ordering::Relaxed)
    }

    fn now_ns(&self) -> u64 {
        let elapsed = self.started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        #[cfg(feature = "test-hooks")]
        {
            elapsed.saturating_add(self.test_clocks.elapsed_ns.load(Ordering::Relaxed))
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            elapsed
        }
    }

    pub(super) fn set_deadline(&self, budget: Duration) {
        let budget = budget.as_nanos().min(u64::MAX as u128) as u64;
        self.deadline_ns
            .store(self.now_ns().saturating_add(budget), Ordering::Relaxed);
    }

    pub(super) fn set_dispatch_deadline(&self) {
        #[cfg(feature = "test-hooks")]
        let budget =
            Duration::from_nanos(self.test_clocks.dispatch_budget_ns.load(Ordering::Relaxed));
        #[cfg(not(feature = "test-hooks"))]
        let budget = DISPATCH_BUDGET;
        self.set_deadline(budget);
    }

    pub(super) fn clear_deadline(&self) {
        self.deadline_ns.store(NO_DEADLINE, Ordering::Relaxed);
    }

    pub(super) fn begin_entry(&self, phase: u8) {
        lock(&self.logs).begin_entry();
        self.phase.store(phase, Ordering::Relaxed);
        self.sequence.fetch_add(1, Ordering::Relaxed);
        self.execution_active.store(true, Ordering::Relaxed);
        self.wait_armed.store(false, Ordering::Relaxed);
    }

    pub(super) fn end_entry(&self) {
        self.execution_active.store(false, Ordering::Relaxed);
        self.phase.store(PHASE_SETUP, Ordering::Relaxed);
    }

    pub(super) fn check_lua(&self, lua: &Lua) -> mlua::Result<()> {
        let phase = self.phase();
        let latch = self.latch.load(Ordering::Relaxed);
        if latch == LATCH_WATCHDOG || latch == LATCH_MEMORY || latch == LATCH_INTERNAL {
            return Err(Error::runtime("Luau entry stopped"));
        }
        if phase == PHASE_HOOK && lock(&self.hook_failure).is_some() {
            return Err(Error::runtime("Luau onStop hook stopped"));
        }
        if latch == LATCH_SELF_STOP && phase != PHASE_HOOK {
            return Err(Error::runtime("Luau script stopped itself"));
        }
        if latch == LATCH_STOP_REQUEST && phase != PHASE_HOOK {
            return Err(Error::runtime("Luau script is being stopped"));
        }
        self.check_memory(lua)?;
        self.check_deadline()?;
        Ok(())
    }

    fn check_memory(&self, lua: &Lua) -> mlua::Result<()> {
        let used = lua.used_memory();
        if used >= SOFT_MEMORY_LIMIT_BYTES {
            self.trip(LATCH_MEMORY);
            return Err(Error::runtime("Luau memory limit exceeded"));
        }
        Ok(())
    }

    fn check_deadline(&self) -> mlua::Result<()> {
        let deadline = self.deadline_ns.load(Ordering::Relaxed);
        if deadline != NO_DEADLINE && self.now_ns() >= deadline {
            self.trip(LATCH_WATCHDOG);
            return Err(Error::runtime("Luau execution deadline exceeded"));
        }
        Ok(())
    }

    pub(super) fn trip(&self, latch: u8) {
        if self.phase() == PHASE_HOOK {
            self.set_hook_failure(failure_for_latch(latch, PHASE_HOOK));
            return;
        }
        if self
            .latch
            .compare_exchange(LATCH_EMPTY, latch, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            *lock(&self.failure) = Some(failure_for_latch(latch, self.phase()));
        }
    }

    pub(super) fn internal_failure(&self) {
        if self.phase() == PHASE_HOOK {
            self.set_hook_failure(internal_failure());
        } else if entry_stop(self.latch.load(Ordering::Relaxed)) {
            self.vm_broken_after_self_stop
                .store(true, Ordering::Relaxed);
            self.set_hook_failure(internal_failure());
        } else {
            self.trip(LATCH_INTERNAL);
        }
    }

    /// Record what a VM error says about the run, at a place where the
    /// error ends: a host entry, a binding, or a guarded protected call
    /// (ADR 0023 item 12). A refused request is the memory verdict. An error
    /// that the VM put in the place of another error fails the run closed.
    pub(super) fn observe_error(&self, error: &Error) {
        if error_has_refusal(error) {
            self.trip(LATCH_MEMORY);
        } else if error_has_lost_refusal(error) {
            self.internal_failure();
        }
    }

    /// The same record for an error text that a protected call of the
    /// script caught.
    pub(super) fn observe_caught_text(&self, text: &[u8]) {
        if refusal_text(text) {
            self.trip(LATCH_MEMORY);
        } else if lost_text(text) {
            self.internal_failure();
        }
    }

    /// An error value of the VM library reached a protected call of the
    /// script. No function of this crate returns an error to that library
    /// (ADR 0023 item 30), so the value is a failed check of the run or a
    /// failed conversion of the library. The first leaves the run stopped.
    /// The second is a refused request or a defect, and each ends the run.
    pub(super) fn observe_caught_error(&self, lua: &Lua, error: &Error) {
        self.observe_error(error);
        if self.check_lua(lua).is_ok() {
            self.internal_failure();
        }
    }

    fn set_hook_failure(&self, failure: ScriptFailure) {
        let mut current = lock(&self.hook_failure);
        if current.is_none() {
            *current = Some(failure);
        }
    }

    pub(super) fn failure(&self) -> ScriptFailure {
        lock(&self.failure)
            .clone()
            .unwrap_or_else(|| failure_for_latch(self.latch.load(Ordering::Relaxed), self.phase()))
    }

    pub(super) fn hook_failure(&self) -> Option<ScriptFailure> {
        lock(&self.hook_failure).clone()
    }
}

/// A script stop call or a posted Stop request: each ends its Tick or Paint
/// entry at the next check and is no verdict.
pub(super) fn entry_stop(latch: u8) -> bool {
    latch == LATCH_SELF_STOP || latch == LATCH_STOP_REQUEST
}

impl script::surface::StopRequest for RunState {
    /// The posted Stop request of ADR 0023 item 29. A control thread writes
    /// it with no slot lock. An earlier cause keeps the latch.
    fn post(&self) {
        let _ = self.latch.compare_exchange(
            LATCH_EMPTY,
            LATCH_STOP_REQUEST,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
}

#[derive(Default)]
pub(super) struct LogBuffer {
    lines: VecDeque<String>,
    queue_bytes: usize,
    entry_lines: usize,
    entry_bytes: usize,
}

impl LogBuffer {
    fn begin_entry(&mut self) {
        self.entry_lines = 0;
        self.entry_bytes = 0;
    }

    pub(super) fn push(&mut self, line: String) -> Result<(), &'static str> {
        let bytes = line.len();
        if bytes > MAX_LOG_LINE_BYTES {
            return Err("log line exceeds 4096 bytes");
        }
        if self.entry_lines >= MAX_LOG_LINES_PER_ENTRY
            || self.entry_bytes.saturating_add(bytes) > MAX_LOG_BYTES_PER_ENTRY
        {
            return Err("log budget exceeds 256 lines or 65536 bytes per entry");
        }
        if self.lines.len() >= MAX_LOG_QUEUE_LINES
            || self.queue_bytes.saturating_add(bytes) > MAX_LOG_QUEUE_BYTES
        {
            return Err("log queue exceeds 1024 lines or 262144 bytes");
        }
        self.queue_bytes += bytes;
        self.entry_bytes += bytes;
        self.entry_lines += 1;
        self.lines.push_back(line);
        Ok(())
    }

    pub(super) fn drain(&mut self) -> Vec<String> {
        self.queue_bytes = 0;
        self.lines.drain(..).collect()
    }
}
