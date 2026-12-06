//! The dock state machine: staging, dispatch commit, host take and completion,
//! fault latching and the typed end record. Every entry checks its run binding.

use super::*;
use std::sync::atomic::Ordering;

impl ExtensionDock {
    /// Create an empty dock for one future Start claim.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(DockState {
                binding: None,
                claimed: false,
                sealed: false,
                finished: false,
                closed: false,
                next_sequence: 1,
                sequence_exhausted: false,
                staged: VecDeque::with_capacity(EXTENSION_QUEUE_CAPACITY),
                queued: VecDeque::with_capacity(EXTENSION_QUEUE_CAPACITY),
                handles: VecDeque::with_capacity(EXTENSION_MAX_HANDLES),
                staged_awaiting: None,
                staged_await_handle: None,
                awaiting: None,
                await_delivered: false,
                completion: None,
                staged_finish: false,
                disposed: ExtensionDisposalCounts::default(),
                first_fault: None,
                end: None,
            }),
            fenced: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
        }
    }

    /// Claim this dock for exactly one runtime Start.
    pub fn claim(&self, binding: RunBinding) -> Result<(), ExtensionError> {
        let mut state = self.state.lock();
        if state.binding.is_none() {
            state.binding = Some(binding);
        }
        if state.binding != Some(binding) {
            Self::fault_locked(
                &mut state,
                binding,
                None,
                ExtensionEntry::Setup,
                ExtensionFaultCode::WrongBinding,
                "dock claim used a different run binding",
            );
            return Err(ExtensionError::WrongBinding);
        }
        if state.claimed || state.closed {
            Self::fault_locked(
                &mut state,
                binding,
                None,
                ExtensionEntry::Setup,
                ExtensionFaultCode::AlreadyClaimed,
                "this Start already ran",
            );
            return Err(ExtensionError::AlreadyClaimed);
        }
        if self.is_revoked() || state.sealed {
            Self::fault_locked(
                &mut state,
                binding,
                None,
                ExtensionEntry::Setup,
                ExtensionFaultCode::Revoked,
                "dock was revoked before this Start claim",
            );
            return Err(ExtensionError::Revoked);
        }
        state.claimed = true;
        Ok(())
    }

    /// Read the bound identity without consuming dock state.
    pub fn binding(&self) -> Option<RunBinding> {
        self.state.lock().binding
    }

    /// Read the lock-free entry/egress fence.
    pub fn is_fenced(&self) -> bool {
        self.fenced.load(Ordering::Acquire)
    }

    /// Read whether the slot owner revoked this dock.
    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }

    /// Fence VM entries and egress without revoking a successful subject.
    pub fn publish_fence(&self) {
        self.fenced.store(true, Ordering::Release);
    }

    /// Publish the owner fence without taking the dock lock or disposing work.
    pub fn publish_revocation(&self) {
        self.revoked.store(true, Ordering::Release);
        self.publish_fence();
    }

    /// Read whether the scenario staged and committed terminal Finish.
    pub fn is_finished(&self) -> bool {
        self.state.lock().finished
    }

    /// Check whether one delivered await has a payload ready for resume.
    pub fn completion_ready(&self, binding: RunBinding, sequence: u64) -> bool {
        if self.is_revoked() {
            return false;
        }
        let mut state = self.state.lock();
        Self::check_binding(&mut state, binding, ExtensionEntry::Tick)
            && state.awaiting == Some(sequence)
            && state.await_delivered
            && state
                .completion
                .is_some_and(|(completed, _)| completed == sequence)
    }
    /// Read the delivered await that owns the empty completion slot.
    pub fn pending_await(&self, binding: RunBinding) -> Option<u64> {
        if self.is_revoked() {
            return None;
        }
        let mut state = self.state.lock();
        if !Self::check_binding(&mut state, binding, ExtensionEntry::Tick) {
            return None;
        }
        let sequence = state.awaiting?;
        (state.await_delivered && state.completion.is_none()).then_some(sequence)
    }

    /// Await one request handle after the host has taken it.
    pub fn begin_await(&self, binding: RunBinding, sequence: u64) -> Result<(), ExtensionError> {
        let mut state = self.state.lock();
        if !Self::check_binding(&mut state, binding, ExtensionEntry::Tick) {
            return Err(ExtensionError::WrongBinding);
        }
        if !state.claimed {
            return Err(ExtensionError::NotClaimed);
        }
        if state.closed || self.is_revoked() {
            return Err(ExtensionError::Revoked);
        }
        if state.awaiting.is_some()
            || state.staged_awaiting.is_some()
            || state.staged_await_handle.is_some()
            || state.completion.is_some()
            || !state.handles.iter().any(|handle| {
                handle.sequence == sequence && handle.state == ExtensionHandleState::Taken
            })
        {
            Self::fault_locked(
                &mut state,
                binding,
                Some(sequence),
                ExtensionEntry::Tick,
                ExtensionFaultCode::Protocol,
                "await does not own a taken request handle",
            );
            return Err(ExtensionError::CompletionMismatch);
        }
        state.staged_await_handle = Some(sequence);
        Ok(())
    }

    /// Finish one taken request without reserving an awaited completion.
    pub fn finish_request(&self, binding: RunBinding, sequence: u64) -> Result<(), ExtensionError> {
        let mut state = self.state.lock();
        if !Self::check_binding(&mut state, binding, ExtensionEntry::Tick) {
            return Err(ExtensionError::WrongBinding);
        }
        let Some(index) = state.handles.iter().position(|handle| {
            handle.sequence == sequence && handle.state == ExtensionHandleState::Taken
        }) else {
            Self::fault_locked(
                &mut state,
                binding,
                Some(sequence),
                ExtensionEntry::Tick,
                ExtensionFaultCode::HostProtocol,
                "host finished a request it did not own",
            );
            return Err(ExtensionError::Protocol);
        };
        if state.awaiting == Some(sequence) {
            Self::fault_locked(
                &mut state,
                binding,
                Some(sequence),
                ExtensionEntry::Tick,
                ExtensionFaultCode::HostProtocol,
                "host finished a request while its await was active",
            );
            return Err(ExtensionError::Protocol);
        }
        state.handles.remove(index);
        Ok(())
    }

    fn discard_staged(state: &mut DockState) {
        state.disposed.staged = state.disposed.staged.saturating_add(state.staged.len());
        if let (Some(first), Some(last)) = (state.staged.front(), state.staged.back()) {
            let first = first.sequence;
            let last = last.sequence;
            state
                .handles
                .retain(|handle| handle.sequence < first || handle.sequence > last);
        }
        state.staged.clear();
        state.staged_awaiting = None;
        state.staged_await_handle = None;
        state.staged_finish = false;
    }

    /// Stage one bounded call for the current synchronous surface dispatch.
    ///
    /// The host cannot take the call until `finish_dispatch` accepts the Tick.
    pub fn stage(
        &self,
        binding: RunBinding,
        entry: ExtensionEntry,
        name: &'static str,
        mode: ExtensionMode,
        arguments: ExtensionValue,
    ) -> Result<u64, ExtensionError> {
        let mut state = self.state.lock();
        self.check_stage_gate(&mut state, binding, entry)?;
        Self::check_stage_value(&mut state, binding, entry, name, &arguments)?;
        Self::check_stage_capacity(&mut state, binding, entry, mode)?;
        let sequence = state.next_sequence;
        match sequence.checked_add(1) {
            Some(next) => state.next_sequence = next,
            None => state.sequence_exhausted = true,
        }
        if mode != ExtensionMode::Finish {
            state.handles.push_back(ExtensionHandle {
                sequence,
                state: ExtensionHandleState::Staged,
            });
        }
        state.staged.push_back(ExtensionCall {
            binding,
            sequence,
            entry,
            name,
            mode,
            arguments,
        });
        if mode == ExtensionMode::Await {
            state.staged_awaiting = Some(sequence);
        }
        if mode == ExtensionMode::Finish {
            state.staged_finish = true;
        }
        Ok(sequence)
    }

    /// The checks a staged call meets before its shape is judged: its binding,
    /// the dock claim, close or revocation, the seal, and the Tick entry.
    fn check_stage_gate(
        &self,
        state: &mut DockState,
        binding: RunBinding,
        entry: ExtensionEntry,
    ) -> Result<(), ExtensionError> {
        if !Self::check_binding(state, binding, entry) {
            return Err(ExtensionError::WrongBinding);
        }
        if !state.claimed {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::Protocol,
                "call arrived before the dock claim",
            );
            return Err(ExtensionError::NotClaimed);
        }
        if state.closed || self.is_revoked() {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::Revoked,
                "call arrived after revocation or close",
            );
            return Err(ExtensionError::Revoked);
        }
        if state.sealed || state.staged_finish {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::PostSeal,
                "call arrived after extension requests were sealed",
            );
            return Err(ExtensionError::Sealed);
        }
        if entry != ExtensionEntry::Tick {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::WrongEntry,
                "extension calls are allowed only during Tick",
            );
            return Err(ExtensionError::Protocol);
        }
        Ok(())
    }

    /// The checks on a staged call's name and plain-value arguments.
    fn check_stage_value(
        state: &mut DockState,
        binding: RunBinding,
        entry: ExtensionEntry,
        name: &'static str,
        arguments: &ExtensionValue,
    ) -> Result<(), ExtensionError> {
        if !valid_function_name(name) {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::Conversion,
                "extension function name is invalid",
            );
            return Err(ExtensionError::InvalidValue);
        }
        if arguments.validate_bounded().is_err() {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::Conversion,
                "extension arguments exceed plain-value bounds",
            );
            return Err(ExtensionError::InvalidValue);
        }
        Ok(())
    }

    /// The capacity and sequencing checks a staged call meets last: the queue,
    /// one awaited call at a time, the handle table, and the request sequence.
    fn check_stage_capacity(
        state: &mut DockState,
        binding: RunBinding,
        entry: ExtensionEntry,
        mode: ExtensionMode,
    ) -> Result<(), ExtensionError> {
        if state.queued.len() + state.staged.len() >= EXTENSION_QUEUE_CAPACITY {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::Capacity,
                "extension queue is full",
            );
            return Err(ExtensionError::Capacity);
        }
        if mode == ExtensionMode::Await
            && (state.awaiting.is_some()
                || state.staged_awaiting.is_some()
                || state.staged_await_handle.is_some())
        {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::Protocol,
                "a second awaited extension call is already owned",
            );
            return Err(ExtensionError::Protocol);
        }
        if mode != ExtensionMode::Finish && state.handles.len() >= EXTENSION_MAX_HANDLES {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::Capacity,
                "request handle capacity is full",
            );
            return Err(ExtensionError::Capacity);
        }
        if state.sequence_exhausted {
            Self::fault_locked(
                state,
                binding,
                None,
                entry,
                ExtensionFaultCode::Protocol,
                "extension request sequence is exhausted",
            );
            return Err(ExtensionError::Protocol);
        }
        Ok(())
    }

    /// Commit or discard every call staged by one dispatch.
    pub fn finish_dispatch(
        &self,
        binding: RunBinding,
        accepted: bool,
    ) -> Result<(), ExtensionError> {
        let mut state = self.state.lock();
        if !Self::check_binding(&mut state, binding, ExtensionEntry::Tick) {
            return Err(ExtensionError::WrongBinding);
        }
        if !state.claimed {
            Self::fault_locked(
                &mut state,
                binding,
                None,
                ExtensionEntry::Tick,
                ExtensionFaultCode::Protocol,
                "dispatch ended before the dock claim",
            );
            return Err(ExtensionError::NotClaimed);
        }
        if !accepted {
            Self::discard_staged(&mut state);
            return Ok(());
        }
        if self.is_revoked() || state.closed {
            return Err(ExtensionError::Revoked);
        }
        let state = &mut *state;
        for call in &state.staged {
            if let Some(handle) = state
                .handles
                .iter_mut()
                .find(|handle| handle.sequence == call.sequence)
            {
                handle.state = ExtensionHandleState::Queued;
            }
        }
        state.queued.append(&mut state.staged);
        if let Some(sequence) = state.staged_awaiting.take() {
            state.awaiting = Some(sequence);
            state.await_delivered = false;
        }
        if let Some(sequence) = state.staged_await_handle.take() {
            if let Some(handle) = state
                .handles
                .iter_mut()
                .find(|handle| handle.sequence == sequence)
            {
                handle.state = ExtensionHandleState::Awaiting;
            }
            state.awaiting = Some(sequence);
            state.await_delivered = true;
        }
        if state.staged_finish {
            state.sealed = true;
            state.finished = true;
            self.fenced.store(true, Ordering::Release);
            state.staged_finish = false;
        }
        Ok(())
    }

    /// Take the next committed call for the matching run.
    pub fn take(&self, binding: RunBinding) -> Result<Option<ExtensionCall>, ExtensionError> {
        let mut state = self.state.lock();
        if !Self::check_binding(&mut state, binding, ExtensionEntry::Tick) {
            return Err(ExtensionError::WrongBinding);
        }
        if !state.claimed {
            Self::fault_locked(
                &mut state,
                binding,
                None,
                ExtensionEntry::Tick,
                ExtensionFaultCode::HostProtocol,
                "host took a call before the dock claim",
            );
            return Err(ExtensionError::NotClaimed);
        }
        if state.closed || self.is_revoked() {
            return Ok(None);
        }
        let Some(call) = state.queued.pop_front() else {
            return Ok(None);
        };
        if state.awaiting == Some(call.sequence) {
            state.await_delivered = true;
        }
        let awaiting = state.awaiting == Some(call.sequence);
        if let Some(handle) = state
            .handles
            .iter_mut()
            .find(|handle| handle.sequence == call.sequence)
        {
            handle.state = if awaiting {
                ExtensionHandleState::Awaiting
            } else {
                ExtensionHandleState::Taken
            };
        }
        Ok(Some(call))
    }

    /// Complete the one matching awaited call without overwriting a payload.
    pub fn complete(
        &self,
        binding: RunBinding,
        sequence: u64,
        payload: ExtensionPayload,
    ) -> Result<(), ExtensionError> {
        let mut state = self.state.lock();
        if !Self::check_binding(&mut state, binding, ExtensionEntry::Tick) {
            return Err(ExtensionError::WrongBinding);
        }
        if state.closed
            || self.is_revoked()
            || state.awaiting != Some(sequence)
            || !state.await_delivered
            || !state.handles.iter().any(|handle| {
                handle.sequence == sequence && handle.state == ExtensionHandleState::Awaiting
            })
            || state.completion.is_some()
        {
            Self::fault_locked(
                &mut state,
                binding,
                Some(sequence),
                ExtensionEntry::Tick,
                ExtensionFaultCode::HostProtocol,
                "host completion does not own the pending await",
            );
            return Err(ExtensionError::CompletionMismatch);
        }
        state.completion = Some((sequence, payload));
        Ok(())
    }

    /// Consume the matching completion only when the VM owner accepts a resume.
    pub fn take_completion(
        &self,
        binding: RunBinding,
        sequence: u64,
    ) -> Result<Option<ExtensionPayload>, ExtensionError> {
        let mut state = self.state.lock();
        if !Self::check_binding(&mut state, binding, ExtensionEntry::Tick) {
            return Err(ExtensionError::WrongBinding);
        }
        if state.closed || self.is_revoked() {
            return Err(ExtensionError::Revoked);
        }
        if state.awaiting != Some(sequence)
            || !state.await_delivered
            || !state.handles.iter().any(|handle| {
                handle.sequence == sequence && handle.state == ExtensionHandleState::Awaiting
            })
        {
            Self::fault_locked(
                &mut state,
                binding,
                Some(sequence),
                ExtensionEntry::Tick,
                ExtensionFaultCode::Protocol,
                "VM resume does not own the pending await",
            );
            return Err(ExtensionError::CompletionMismatch);
        }
        match state.completion.take() {
            Some((completed, payload)) if completed == sequence => {
                state.await_delivered = false;
                state.awaiting = None;
                if let Some(index) = state
                    .handles
                    .iter()
                    .position(|handle| handle.sequence == sequence)
                {
                    state.handles.remove(index);
                }
                Ok(Some(payload))
            }
            Some((completed, payload)) => {
                state.completion = Some((completed, payload));
                Self::fault_locked(
                    &mut state,
                    binding,
                    Some(sequence),
                    ExtensionEntry::Tick,
                    ExtensionFaultCode::Protocol,
                    "completion slot contains a different sequence",
                );
                Err(ExtensionError::CompletionMismatch)
            }
            None => Ok(None),
        }
    }

    /// Close new call admissions while preserving already committed host work.
    pub fn seal(&self, binding: RunBinding) -> Result<(), ExtensionError> {
        let mut state = self.state.lock();
        if !Self::check_binding(&mut state, binding, ExtensionEntry::Tick) {
            return Err(ExtensionError::WrongBinding);
        }
        if state.closed || self.is_revoked() {
            return Err(ExtensionError::Revoked);
        }
        state.sealed = true;
        Ok(())
    }

    /// Revoke admissions and dispose queued work while retaining the first fault.
    pub fn revoke(&self) {
        self.publish_revocation();
        let mut state = self.state.lock();
        state.sealed = true;
        state.disposed.staged = state.disposed.staged.saturating_add(state.staged.len());
        state.disposed.queued = state.disposed.queued.saturating_add(state.queued.len());
        state.disposed.completion |= state.completion.is_some();
        state.disposed.handles = state.disposed.handles.saturating_add(state.handles.len());
        state.staged.clear();
        state.queued.clear();
        state.handles.clear();
        state.staged_awaiting = None;
        state.staged_await_handle = None;
        state.awaiting = None;
        state.await_delivered = false;
        state.completion = None;
        state.staged_finish = false;
    }

    /// Record the first refusal before its Lua callback returns an error.
    pub fn latch_fault(
        &self,
        binding: RunBinding,
        sequence: Option<u64>,
        entry: ExtensionEntry,
        code: ExtensionFaultCode,
        detail: &str,
    ) {
        let mut state = self.state.lock();
        Self::fault_locked(&mut state, binding, sequence, entry, code, detail);
    }

    /// Read the immutable first fault, if one exists.
    pub fn fault(&self) -> Option<ExtensionFault> {
        self.state.lock().first_fault.clone()
    }

    /// Close the dock and retain its typed terminal record.
    pub fn close(&self, mut end: ExtensionEnd) {
        let mut state = self.state.lock();
        if let Some(binding) = state.binding {
            if end.binding != binding {
                Self::fault_locked(
                    &mut state,
                    binding,
                    None,
                    ExtensionEntry::Hook,
                    ExtensionFaultCode::WrongBinding,
                    "extension end used a different run binding",
                );
                end.binding = binding;
            }
        } else {
            state.binding = Some(end.binding);
        }
        if state.end.is_some() {
            Self::fault_locked(
                &mut state,
                end.binding,
                None,
                ExtensionEntry::Hook,
                ExtensionFaultCode::Protocol,
                "extension dock already has an end record",
            );
            return;
        }
        state.disposed.staged = state.disposed.staged.saturating_add(state.staged.len());
        state.disposed.queued = state.disposed.queued.saturating_add(state.queued.len());
        state.disposed.completion |= state.completion.is_some();
        state.disposed.handles = state.disposed.handles.saturating_add(state.handles.len());
        end.first_fault.clone_from(&state.first_fault);
        end.disposal_counts = state.disposed;
        state.staged.clear();
        state.queued.clear();
        state.handles.clear();
        state.staged_awaiting = None;
        state.staged_await_handle = None;
        state.awaiting = None;
        state.await_delivered = false;
        state.completion = None;
        state.staged_finish = false;
        state.sealed = true;
        state.closed = true;
        self.fenced.store(true, Ordering::Release);
        state.end = Some(end);
    }

    /// Read the typed end after close.
    pub fn end(&self) -> Option<ExtensionEnd> {
        self.state.lock().end.clone()
    }

    fn check_binding(state: &mut DockState, binding: RunBinding, entry: ExtensionEntry) -> bool {
        match state.binding {
            Some(expected) if expected == binding => true,
            Some(expected) => {
                Self::fault_locked(
                    state,
                    expected,
                    None,
                    entry,
                    ExtensionFaultCode::WrongBinding,
                    "operation used a different run binding",
                );
                false
            }
            None => {
                Self::fault_locked(
                    state,
                    binding,
                    None,
                    entry,
                    ExtensionFaultCode::Protocol,
                    "operation arrived before a run binding was claimed",
                );
                false
            }
        }
    }

    fn fault_locked(
        state: &mut DockState,
        binding: RunBinding,
        sequence: Option<u64>,
        entry: ExtensionEntry,
        code: ExtensionFaultCode,
        detail: &str,
    ) {
        if state.first_fault.is_some() {
            return;
        }
        let owner = state.binding.unwrap_or(binding);
        state.first_fault = Some(ExtensionFault {
            binding: owner,
            sequence,
            entry,
            code,
            detail: BoundedText::new(detail),
        });
    }
}

fn valid_function_name(name: &str) -> bool {
    if name.is_empty() || name.len() > EXTENSION_MAX_TEXT_BYTES {
        return false;
    }
    name.split('.').all(valid_name_segment)
}

/// One dotted segment of a function name: an ASCII identifier that does not
/// start with a digit.
fn valid_name_segment(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}
