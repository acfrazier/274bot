use api::run_policy::RunPolicyOverride;
use api::selected::RunKey;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct RunPolicyLeaseControl {
    current: AtomicU64,
}

impl RunPolicyLeaseControl {
    pub(crate) fn new() -> Self {
        Self {
            current: AtomicU64::new(0),
        }
    }

    pub(crate) fn activate(&self, lease_id: NonZeroU64) {
        self.current.store(lease_id.get(), Ordering::Release);
    }

    pub(crate) fn is_current(&self, lease_id: NonZeroU64) -> bool {
        self.current.load(Ordering::Acquire) == lease_id.get()
    }

    pub(crate) fn release(&self, lease_id: NonZeroU64) {
        let _ =
            self.current
                .compare_exchange(lease_id.get(), 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

/// RAII release for one native run-policy override. A later lease replaces an
/// earlier one; dropping a stale guard cannot release that newer lease.
pub struct RunPolicyLease {
    control: Arc<RunPolicyLeaseControl>,
    lease_id: NonZeroU64,
}

impl RunPolicyLease {
    pub(crate) fn new(control: Arc<RunPolicyLeaseControl>, lease_id: NonZeroU64) -> Self {
        Self { control, lease_id }
    }
}

impl Drop for RunPolicyLease {
    fn drop(&mut self) {
        self.control.release(self.lease_id);
    }
}

pub(crate) struct NativeRunPolicy {
    run: RunKey,
    lease_id: NonZeroU64,
    policy: RunPolicyOverride,
    deadline: super::WaitDeadline,
}

impl NativeRunPolicy {
    fn live(
        &self,
        control: &RunPolicyLeaseControl,
        current_run: Option<RunKey>,
        active_now: Duration,
        current_tick: Option<u64>,
    ) -> bool {
        let deadline_live = match self.deadline {
            super::WaitDeadline::AwaitingDispatch => false,
            super::WaitDeadline::Tick(deadline) => current_tick.is_none_or(|tick| tick < deadline),
            super::WaitDeadline::Active(deadline) => active_now < deadline,
        };
        current_run == Some(self.run) && control.is_current(self.lease_id) && deadline_live
    }
}

/// Lazily allocated state for native and compatibility run-policy ownership.
pub(crate) struct NativeRunPolicyState {
    control: Arc<RunPolicyLeaseControl>,
    next_lease_id: u64,
    current: Option<NativeRunPolicy>,
    current_tick: Option<u64>,
}

impl Default for NativeRunPolicyState {
    fn default() -> Self {
        Self {
            control: Arc::new(RunPolicyLeaseControl::new()),
            next_lease_id: 1,
            current: None,
            current_tick: None,
        }
    }
}

impl NativeRunPolicyState {
    pub(crate) fn hold(
        &mut self,
        run: RunKey,
        tick: u64,
        policy: RunPolicyOverride,
        deadline: super::WaitDeadline,
    ) -> Result<RunPolicyLease, super::ActionError> {
        let lease_id = NonZeroU64::new(self.next_lease_id).ok_or(super::ActionError::Cancelled)?;
        self.next_lease_id = lease_id.get().checked_add(1).unwrap_or(0);
        self.current_tick = Some(tick);
        self.current = Some(NativeRunPolicy {
            run,
            lease_id,
            policy,
            deadline,
        });
        self.control.activate(lease_id);
        Ok(RunPolicyLease::new(Arc::clone(&self.control), lease_id))
    }

    pub(crate) fn observe_tick(&mut self, tick: u64) {
        self.current_tick = Some(tick);
    }

    pub(crate) fn override_for(
        &mut self,
        current_run: Option<RunKey>,
        active_now: Duration,
    ) -> Option<RunPolicyOverride> {
        let lease = self.current.as_ref()?;
        let lease_id = lease.lease_id;
        if !lease.live(&self.control, current_run, active_now, self.current_tick) {
            self.control.release(lease_id);
            self.current = None;
            return None;
        }
        self.current.as_ref().map(|lease| lease.policy)
    }

    pub(crate) fn revoke(&mut self) {
        if let Some(lease) = self.current.take() {
            self.control.release(lease.lease_id);
        }
        self.current_tick = None;
    }
}

/// Compose field-level native precedence over the compatibility snapshot.
pub(crate) fn effective_policy(
    compatibility: Option<RunPolicyOverride>,
    native: Option<RunPolicyOverride>,
) -> Option<RunPolicyOverride> {
    match (compatibility, native) {
        (None, None) => None,
        (compatibility, native) => {
            let run_auto = native
                .and_then(|policy| policy.run_auto)
                .or_else(|| compatibility.and_then(|policy| policy.run_auto));
            let energy_min = native
                .and_then(|policy| policy.energy_min)
                .or_else(|| compatibility.and_then(|policy| policy.energy_min));
            if compatibility.is_none() && run_auto.is_none() && energy_min.is_none() {
                None
            } else {
                Some(RunPolicyOverride {
                    run_auto,
                    energy_min,
                })
            }
        }
    }
}
