//! The login FIFO place: enqueue, withdraw and retire a slot owner's place,
//! publish it on the slot's status row, and wait for the handshake permit.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::Deadline;
use api::lifecycle::{QueueBlocker, SessionEventOut};
use host::login_queue::{AdmitBlocker, LoginQueue, Permit, PollResult, QueuePos};

use super::grant::GrantedReservation;
use crate::{lock_statuses, SlotStatus, StartupPhase};

#[cfg(test)]
use super::lifecycle::K1CancelGuard;
use super::*;
pub(crate) fn publish_queue_place(
    q: &LoginQueue,
    rows: &mut [SlotStatus],
    name: &str,
    owner: u64,
) -> Option<SessionEventOut> {
    let pos = q.status_owner(owner);
    let blocker = pos.and_then(|_| q.head_blocker(owner, Instant::now()));
    apply_queue_wait(rows, name, pos);
    for s in rows.iter_mut().filter(|s| s.username == name) {
        s.queue_blocker = blocker;
    }
    pos.map(|pos| SessionEventOut::Queued {
        place: u16::try_from(pos.position).expect("queue place exceeds lifecycle vocabulary"),
        total: u16::try_from(pos.total).expect("queue size exceeds lifecycle vocabulary"),
        blocker: blocker.map(queue_blocker_event),
    })
}

/// The lifecycle vocabulary of one admission blocker.
pub(crate) fn queue_blocker_event(blocker: AdmitBlocker) -> QueueBlocker {
    match blocker {
        AdmitBlocker::Handshake => QueueBlocker::Handshake,
        AdmitBlocker::Retiring => QueueBlocker::Retiring,
        AdmitBlocker::Spacing { until } => QueueBlocker::Spacing {
            until: Deadline::at(until),
        },
        AdmitBlocker::AddressBudget { attempts, until } => QueueBlocker::AddressBudget {
            attempts,
            until: until.map(Deadline::at),
        },
        AdmitBlocker::DeviceBudget { until } => QueueBlocker::DeviceBudget {
            until: until.map(Deadline::at),
        },
        AdmitBlocker::ServerHold { until } => QueueBlocker::ServerHold {
            until: Deadline::at(until),
        },
    }
}

/// Publish a FIFO place (`None` clears it). The head's admission blocker is
/// cleared too; [`publish_queue_place`] republishes it from the queue.
pub(crate) fn apply_queue_wait(rows: &mut [SlotStatus], name: &str, pos: Option<QueuePos>) {
    let (position, total) =
        match pos.filter(|p| p.position >= 1 && p.total >= 1 && p.position <= p.total) {
            Some(p) => (p.position as i32, p.total as i32),
            None => (-1, -1),
        };
    for s in rows.iter_mut().filter(|s| s.username == name) {
        s.queue_position = position;
        s.queue_total = total;
        s.queue_blocker = None;
    }
}

/// Refresh cadence for a waiting slot's published place. A window-blocked
/// head can sleep a whole 60 s deadline in one wait, so the card would
/// otherwise miss members that queue behind it. Read-only: the refresh
/// re-reads `status(uid)` and never requests a permit.
pub(crate) const QUEUE_PUBLISH: Duration = Duration::from_millis(200);

/// Outcome of [`wait_for_permit`]. `Granted` carries the reservation, owned
/// from the granting poll on: the caller passes it into `client.login`
/// ([`GrantedReservation::attempt`]) or drops it to give the grant back.
/// `Cancelled` owns no reservation: the request was withdrawn before a grant
/// and neither its FIFO place nor its published `k of n` survives.
#[derive(Debug)]
pub(crate) enum PermitWait {
    Granted(GrantedReservation),
    Cancelled,
}

/// Enter this slot owner once and publish its authoritative place while the
/// queue lock prevents a concurrent grant/leave from overtaking the row
/// update.
pub(crate) fn enqueue_queue_place(
    queue: &SharedLoginQueue,
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    username: &str,
    uid: i32,
    arm: &SlotArm,
) {
    let event = {
        let mut q = queue.lock();
        q.enqueue_owner(arm.queue_owner, uid);
        let mut rows = lock_statuses(statuses);
        for s in rows.iter_mut().filter(|s| s.username == username) {
            if s.login_refusal.is_some() {
                s.login_refusal = None;
                s.error = None;
                if s.startup_phase == StartupPhase::Error {
                    s.startup_phase = StartupPhase::Queueing;
                }
            }
        }
        publish_queue_place(&q, &mut rows, username, arm.queue_owner)
    };
    if let Some(event) = event {
        arm.publish_queued(event);
    }
}

/// Drop one slot owner's login-FIFO place and always clear this slot's
/// published `k of n`.
pub(crate) fn drop_queue_place(
    queue: &SharedLoginQueue,
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    username: &str,
    owner: u64,
) {
    let mut q = queue.lock();
    q.leave_owner(owner);
    apply_queue_wait(&mut lock_statuses(statuses), username, None);
}

/// Retire a slot owner's queue eligibility and published place. This is
/// idempotent so explicit Stop cleanup and the worker exit guard may race.
pub(crate) fn retire_queue_place(
    queue: &SharedLoginQueue,
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    username: &str,
    arm: &SlotArm,
) {
    queue.lock().leave_owner(arm.queue_owner);
    let mut rows = lock_statuses(statuses);
    apply_queue_wait(&mut rows, username, None);
}

/// Worker-scope guard: every return and unwind retires this worker's FIFO
/// owner, including panics in preparation, maininit, and permit waiting.
pub(crate) struct QueuePlaceRetirement<'a> {
    pub(crate) queue: &'a SharedLoginQueue,
    pub(crate) statuses: &'a Arc<Mutex<Vec<SlotStatus>>>,
    pub(crate) username: &'a str,
    pub(crate) arm: &'a SlotArm,
}

impl Drop for QueuePlaceRetirement<'_> {
    fn drop(&mut self) {
        retire_queue_place(self.queue, self.statuses, self.username, self.arm);
    }
}

/// A withdrawn intent never keeps a FIFO place. The mailbox, rather than a
/// second auto/script policy calculation in the queue waiter, owns the want.
pub(crate) fn permit_wait_cancelled(arm: &SlotArm) -> bool {
    !arm.login_wanted()
}

/// One queued slot owner's wait for its permit: the FIFO owner and the status
/// row its place is mirrored onto.
pub(crate) struct PermitWaiter<'a> {
    queue: &'a SharedLoginQueue,
    statuses: &'a Arc<Mutex<Vec<SlotStatus>>>,
    username: &'a str,
    uid: i32,
    arm: &'a SlotArm,
    identity: i32,
    world_generation: u64,
}

impl PermitWaiter<'_> {
    pub(crate) fn withdraw(&self) {
        drop_queue_place(
            self.queue,
            self.statuses,
            self.username,
            self.arm.queue_owner,
        );
        host_log!(
            Category::Login,
            Level::Info,
            slot = self.username,
            "permit wait withdrawn"
        );
    }

    /// Whether the slot's uid or world changed since this wait began.
    pub(crate) fn replaced(&self) -> bool {
        self.arm.uid.load(Ordering::Relaxed) != self.identity
            || self.arm.world_generation() != self.world_generation
    }

    /// Poll the FIFO owner under the queue lock. The place it returns is
    /// published only while the owner still waits.
    pub(crate) fn poll(&self) -> (PollResult, Option<SessionEventOut>) {
        #[cfg(test)]
        let mut q = K1CancelGuard::new(
            self.queue.lock(),
            self.arm.assert_cancel_order.load(Ordering::Relaxed),
        );
        #[cfg(not(test))]
        let mut q = self.queue.lock();
        let polled = q.poll_owner(self.arm.queue_owner, self.uid, Instant::now());
        #[cfg(test)]
        q.watch(&polled.cancels);
        let event = if matches!(polled.permit, Permit::Wait(_)) {
            publish_queue_place(
                &q,
                &mut lock_statuses(self.statuses),
                self.username,
                self.arm.queue_owner,
            )
        } else {
            None
        };
        (polled, event)
    }

    pub(crate) fn publish(&self, event: Option<SessionEventOut>) {
        if let Some(event) = event {
            self.arm.publish_queued(event);
        }
    }

    /// Refresh this slot's published place without requesting a permit.
    pub(crate) fn refresh_place(&self) {
        let event = {
            let q = self.queue.lock();
            publish_queue_place(
                &q,
                &mut lock_statuses(self.statuses),
                self.username,
                self.arm.queue_owner,
            )
        };
        self.publish(event);
    }

    /// Wait at most until `deadline`, refreshing the place every
    /// [`QUEUE_PUBLISH`] and running the title frames that come due meanwhile.
    pub(crate) fn wait_slice(
        &self,
        deadline: Instant,
        release_wait: bool,
        frames: &mut WaitFrames<'_>,
    ) {
        let mut next_publish = Instant::now() + QUEUE_PUBLISH;
        while Instant::now() < deadline
            && !permit_wait_cancelled(self.arm)
            && !self.replaced()
            && (!release_wait || self.arm.has_clean_release())
        {
            let now = Instant::now();
            if now >= next_publish {
                self.refresh_place();
                next_publish = now + QUEUE_PUBLISH;
            }
            let next_frame = frames();
            let left = deadline.saturating_duration_since(Instant::now());
            thread::sleep(left.min(Duration::from_millis(20)).min(next_frame));
        }
    }
}

/// Block until the already-enqueued slot owner receives a handshake permit,
/// mirroring the queue position onto the slot's status row while it waits
/// and keeping the logged-out title live through `frames`.
/// Withdrawal is observed before every poll, so a dropped place is never
/// recreated by this waiter.
pub(crate) fn wait_for_permit(
    queue: &SharedLoginQueue,
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    username: &str,
    uid: i32,
    arm: &SlotArm,
    frames: &mut WaitFrames<'_>,
) -> PermitWait {
    let waiter = PermitWaiter {
        queue,
        statuses,
        username,
        uid,
        arm,
        identity: arm.uid.load(Ordering::Relaxed),
        world_generation: arm.world_generation(),
    };
    loop {
        // Retire the old FIFO wait without withdrawing its replacement intent.
        if waiter.replaced() {
            drop_queue_place(queue, statuses, username, arm.queue_owner);
            return PermitWait::Cancelled;
        }
        if permit_wait_cancelled(arm) {
            waiter.withdraw();
            return PermitWait::Cancelled;
        }
        // A cancelled release observation drops only its pacing, not the
        // slot's FIFO place. Reaffirming login/password edits keep both.
        let release_wait = arm.has_clean_release();
        if !release_wait {
            queue.lock().clear_owner_defer(arm.queue_owner);
        }
        let (polled, event) = waiter.poll();
        waiter.publish(event);
        // LoginCancel can close a socket and must never run under the queue
        // mutex; the retiring flight keeps admission occupied until return.
        for cancel in polled.cancels {
            cancel.cancel();
        }
        let wait = match polled.permit {
            Permit::Grant => {
                let permit = GrantedReservation::new(queue, arm.queue_owner);
                apply_queue_wait(&mut lock_statuses(statuses), username, None);
                return PermitWait::Granted(permit);
            }
            Permit::Wait(wait) => wait,
        };
        // A window-blocked head can sleep a whole deadline. Wake in short
        // intervals for cancellation and refresh its published place.
        waiter.wait_slice(Instant::now() + wait, release_wait, frames);
    }
}
