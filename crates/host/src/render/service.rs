use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{Deadline, Fence, Notifier, Publication, PublishSequence, Scope, SlotKey};

use super::protocol::{
    cancel_locked, consume_locked, process_due, record_fault_locked, request_locked, retire_inner,
    unregister_pump_inner, ProtocolCtx,
};
use super::*;

/// The process-wide bounded render reservation service.
///
/// `grant_ttl` must be positive and finite. F0 tests use a 20-ms fixture; this
/// constructor has no implicit production default because M3 owns that qualification.
pub struct RenderService {
    inner: Arc<ServiceInner>,
}

impl RenderService {
    /// Create a service with the caller-qualified positive finite grant lifetime.
    ///
    /// The consumed quantum intentionally remains unset until explicitly
    /// configured before the first head attaches.
    pub fn new(grant_ttl: Duration) -> Result<Self, RenderError> {
        if grant_ttl.is_zero() {
            return Err(RenderError::ZeroGrantTtl);
        }
        if Instant::now().checked_add(grant_ttl).is_none() {
            return Err(RenderError::DeadlineOverflow);
        }
        Ok(Self {
            inner: Arc::new(ServiceInner {
                grant_ttl,
                state: Mutex::new(ServiceState::new()),
            }),
        })
    }

    /// Configure the positive finite consumed-scene quantum exactly once,
    /// before any head attaches or workspace becomes active.
    pub fn set_consumed_quantum(&self, quantum: Duration) -> Result<(), RenderError> {
        if quantum.is_zero() {
            return Err(RenderError::ZeroQuantum);
        }
        if Instant::now().checked_add(quantum).is_none() {
            return Err(RenderError::DeadlineOverflow);
        }
        let mut state = lock_unpoisoned(&self.inner.state);
        if state.configuration_locked
            || state.consumed_quantum.is_some()
            || state.workspace.is_some()
        {
            return Err(RenderError::ConfigurationLocked);
        }
        state.consumed_quantum = Some(quantum);
        Ok(())
    }

    /// Record one fault for the live consumed workspace reservation.
    ///
    /// Fault totals saturate; incident sequence exhaustion is reported without
    /// changing the counters or replacing the latest incident.
    /// Resource-limit repeats still count, but log only once per head until
    /// that head publishes a successful scene. Other fault kinds log each incident.
    pub fn record_fault(
        &self,
        reservation: ReservationIdentity,
        kind: RenderFaultKind,
        now: Instant,
    ) -> Result<(), RenderError> {
        let fault = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let fault = record_fault_locked(&mut state, reservation, kind, now)?;
            let repeated = kind == RenderFaultKind::ResourceLimit
                && state
                    .heads
                    .iter_mut()
                    .flatten()
                    .find(|entry| entry.identity == reservation.head)
                    .is_some_and(|entry| std::mem::replace(&mut entry.resource_fault_logged, true));
            (!repeated).then_some(fault)
        };
        if let Some(fault) = fault {
            log_fault(fault);
        }
        Ok(())
    }

    /// Return a copy of the service's bounded fault snapshot.
    pub fn fault_stats(&self) -> RenderFaultStats {
        lock_unpoisoned(&self.inner.state).faults
    }

    /// Acknowledge the supplied issued incident without hiding a still-active
    /// fault or acknowledging any newer incident.
    pub fn acknowledge_fault(&self, sequence: u64) -> Result<(), RenderError> {
        let acknowledged = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let latest_sequence = state.faults.latest.map(|fault| fault.sequence);
            if sequence == 0 || latest_sequence.is_none_or(|latest| sequence > latest) {
                return Err(RenderError::UnknownFaultSequence);
            }
            state.faults.acknowledged_sequence = state.faults.acknowledged_sequence.max(sequence);
            state.faults.acknowledged_sequence
        };
        host_log!(
            Category::Lifecycle,
            Level::Info,
            "render fault acknowledged through incident #{}",
            acknowledged
        );
        Ok(())
    }

    /// Register the one independent process/window pump required before attach.
    pub fn register_pump(&self) -> Result<RenderPumpLease, RenderError> {
        let mut state = lock_unpoisoned(&self.inner.state);
        if state.pump_registered {
            return Err(RenderRefusal::PumpAlreadyRegistered.into());
        }
        state.pump_registered = true;
        Ok(RenderPumpLease {
            service: Arc::clone(&self.inner),
            active: true,
        })
    }

    /// Attach one headed slot, refusing when the finite table is full.
    ///
    /// Attach is available only while the independent monotonic pump is live.
    pub fn attach(
        &self,
        pump: &RenderPumpLease,
        slot: SlotKey,
        notifier: Arc<dyn Notifier>,
    ) -> Result<HeadLease, RenderError> {
        if !Arc::ptr_eq(&self.inner, &pump.service) {
            return Err(RenderError::WrongService);
        }
        if !pump.active {
            return Err(RenderRefusal::NoLivePump.into());
        }
        let mut state = lock_unpoisoned(&self.inner.state);
        if !state.pump_registered {
            return Err(RenderRefusal::NoLivePump.into());
        }
        if state
            .heads
            .iter()
            .flatten()
            .any(|entry| entry.identity.slot == slot)
        {
            return Err(RenderRefusal::SlotAlreadyAttached.into());
        }
        let index = free_head_slot(&state).ok_or(RenderRefusal::HeadCap {
            cap: RENDER_HEAD_CAP,
        })?;
        let (identity, cell) = install_head(&mut state, index, slot, notifier)?;
        Ok(HeadLease {
            service: Arc::clone(&self.inner),
            cell,
            identity,
            active: true,
        })
    }

    /// Publish/coalesce due demand, arbitrate it and return Busy rather than
    /// waiting for the workspace. Re-requests after expiry get a fresh identity
    /// and cannot restore a due time earlier than the expired grant's deadline.
    pub fn request_frame(
        &self,
        head: &HeadLease,
        due_at: Deadline,
        now: Instant,
    ) -> Result<RequestOutcome, RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let mut ctx = ProtocolCtx {
                service: &self.inner,
                state: &mut state,
                notices: &mut notices,
            };
            request_locked(&mut ctx, head, due_at, now)
        };
        notices.dispatch();
        result
    }

    /// Poll the authoritative per-head cell and process any due grant expiry.
    pub fn poll(
        &self,
        head: &HeadLease,
        now: Instant,
    ) -> Result<(PublishSequence, HeadSnapshot), RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let check = require_head(&state, head)
                .and_then(|_| process_due(&self.inner, &mut state, now, &mut notices));
            check.map(|()| head.snapshot())
        };
        notices.dispatch();
        result
    }

    /// Atomically consume a live, identity-matching grant exactly once.
    pub fn try_consume(
        &self,
        head: &HeadLease,
        identity: ReservationIdentity,
        now: Instant,
    ) -> Result<FrameLease, RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let mut ctx = ProtocolCtx {
                service: &self.inner,
                state: &mut state,
                notices: &mut notices,
            };
            consume_locked(&mut ctx, head, identity, now)
        };
        notices.dispatch();
        result.map(|()| FrameLease {
            service: Arc::clone(&self.inner),
            cell: Arc::clone(&head.cell),
            identity,
            active: true,
        })
    }

    /// Cancel this head's current request for Stop or draw-policy disable.
    /// Detach uses `retire` or `HeadLease` drop. A consumed frame remains charged
    /// until its `FrameLease` is dropped or finished.
    pub fn cancel_request(&self, head: &HeadLease, now: Instant) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            cancel_locked(&self.inner, &mut state, head, now, &mut notices)
        };
        notices.dispatch();
        result
    }

    /// Change focus priority without changing an existing request's due time
    /// or insertion sequence.
    pub fn set_focused(
        &self,
        head: &HeadLease,
        focused: bool,
        now: Instant,
    ) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let result = require_head_mut(&mut state, head).map(|entry| entry.focused = focused);
            result.and_then(|()| process_due(&self.inner, &mut state, now, &mut notices))
        };
        notices.dispatch();
        result
    }

    /// Retire an attached head. Pending/granted demand is cancelled and
    /// released; a consumed workspace remains charged until its frame drains.
    pub fn retire(&self, head: &mut HeadLease, now: Instant) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let result = retire_inner(&self.inner, &head.identity, &head.cell, now);
        let remains_attached = lock_unpoisoned(&self.inner.state)
            .heads
            .iter()
            .flatten()
            .any(|entry| entry.identity == head.identity && Arc::ptr_eq(&entry.cell, &head.cell));
        if !remains_attached {
            head.active = false;
        }
        result
    }

    /// Run the independent monotonic pump and return its next deadline.
    ///
    /// A consumed frame has no expiry deadline: its workspace is never
    /// reclaimed while borrowed. Releasing it immediately arbitrates pending
    /// demand, and a device stall must be surfaced by the backend.
    pub fn pump(
        &self,
        pump: &RenderPumpLease,
        now: Instant,
    ) -> Result<Option<Deadline>, RenderError> {
        if !Arc::ptr_eq(&self.inner, &pump.service) {
            return Err(RenderError::WrongService);
        }
        if !pump.active {
            return Err(RenderRefusal::NoLivePump.into());
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            if state.pump_registered {
                process_due(&self.inner, &mut state, now, &mut notices)
                    .map(|()| next_deadline(&state))
            } else {
                Err(RenderRefusal::NoLivePump.into())
            }
        };
        notices.dispatch();
        result
    }

    /// Unregister the independent pump and retire every attached head.
    pub fn unregister_pump(&self, pump: &mut RenderPumpLease) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.inner, &pump.service) {
            return Err(RenderError::WrongService);
        }
        let result = unregister_pump_inner(&self.inner);
        if result.is_ok() {
            pump.active = false;
        }
        result
    }
}

fn free_head_slot(state: &ServiceState) -> Option<usize> {
    state.heads.iter().position(Option::is_none)
}

fn install_head(
    state: &mut ServiceState,
    index: usize,
    slot: SlotKey,
    notifier: Arc<dyn Notifier>,
) -> Result<(HeadIdentity, Arc<HeadCell>), RenderError> {
    let generation = HeadGeneration(take_next(
        &mut state.next_head_generation,
        RenderError::HeadGenerationExhausted,
    )?);
    let identity = HeadIdentity { slot, generation };
    let cell = Arc::new(HeadCell {
        publication: Publication::new(Scope::Slot(slot), HeadSnapshot::idle(identity)),
    });
    let mut fence = Fence::new();
    fence.arm(identity);
    state.heads[index] = Some(HeadEntry {
        identity,
        fence,
        cell: Arc::clone(&cell),
        notifier,
        request: RequestState::Idle,
        focused: false,
        resource_fault_logged: false,
        retained_scene: None,
    });
    state.configuration_locked = true;
    Ok((identity, cell))
}

#[cfg(feature = "render-test-hooks")]
pub(crate) fn arc_allocation_bytes<T>() -> usize {
    std::alloc::Layout::new::<(
        std::sync::atomic::AtomicUsize,
        std::sync::atomic::AtomicUsize,
    )>()
    .extend(std::alloc::Layout::new::<T>())
    .expect("render Arc allocation layout is representable")
    .0
    .pad_to_align()
    .size()
}

/// The single process service's Arc allocation, including its reservation table.
#[cfg(feature = "render-test-hooks")]
pub(crate) fn service_arc_allocation_bytes() -> usize {
    arc_allocation_bytes::<ServiceInner>()
}

/// One attached head's publication cell Arc allocation.
#[cfg(feature = "render-test-hooks")]
pub(crate) fn head_cell_arc_allocation_bytes() -> usize {
    arc_allocation_bytes::<HeadCell>()
}
