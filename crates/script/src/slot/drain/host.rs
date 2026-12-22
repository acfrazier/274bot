//! Host-frame drain: one frame's decoded isolate seat batches become the
//! frame's interact list and run-policy output.

use super::*;

#[derive(Default)]
pub(super) struct IncomingSeats([Option<RequestId>; api::script_contract::MAX_LIVE]);

impl IncomingSeats {
    pub(super) fn record(&mut self, seat: &GameplaySeat<SeatEffect>, id: RequestId) {
        use api::script_contract::AuthorityStatus;
        if seat.lookup(id) != AuthorityStatus::Live || self.0.contains(&Some(id)) {
            return;
        }
        let free = self
            .0
            .iter_mut()
            .find(|entry| match entry {
                Some(old) => seat.lookup(*old) != AuthorityStatus::Live,
                None => true,
            })
            .expect("incoming owners are bounded by the live seat");
        *free = Some(id);
    }
}

pub type HostDrainWithIncoming = (
    Option<Option<api::run_policy::RunPolicyOverride>>,
    Vec<crate::interact::QueuedInteract>,
    bool,
    [Option<RequestId>; api::script_contract::MAX_LIVE],
);

impl SlotScript {
    /// Drain one host frame's decoded isolate messages, separating the latest
    /// run-policy replacement from game/lifecycle interacts. The outer option
    /// is "an update was sent"; the inner option is replace versus clear.
    pub fn drain_host_interacts(
        &mut self,
        nav: Option<&nav_planner::contract::NavLease>,
    ) -> (
        Option<Option<api::run_policy::RunPolicyOverride>>,
        Vec<crate::interact::QueuedInteract>,
        bool,
    ) {
        let (policy, reqs, owned, _) = self.drain_host_interacts_with_incoming(nav);
        (policy, reqs, owned)
    }

    pub fn drain_host_interacts_with_incoming(
        &mut self,
        nav: Option<&nav_planner::contract::NavLease>,
    ) -> HostDrainWithIncoming {
        let mut batches = self
            .surface
            .as_ref()
            .map_or_else(Vec::new, |surface| surface.drain_seat_batches());
        self.drop_expired_hold_rows(&mut batches);
        let mut carry = HostDrainCarry::default();
        self.drain_host_seat_batches(batches, nav, &mut carry);
        self.restore_carried_host_batches(carry.carried);
        if self.dispatch_open() || self.completed_seat_dispatch_open() {
            self.dispatch_seat_rows();
        }
        let (mut reqs, mut policy) = self.host_dispatched_reqs(carry.watchdog_kept);
        self.keep_held_aborts(&mut policy, &mut reqs);
        let compatibility_update = policy;
        let native_policy = self
            .native_runtime
            .run_policy_override(self.native_run(), Instant::now());
        let policy = self.update_run_policy_output(compatibility_update, native_policy);
        (policy, reqs, self.api_owns_foreground(), carry.incoming.0)
    }

    /// Drain one frame's seat batches into the carry state: reject stale or
    /// malformed batches, carry held and watchdog batches, and consume the rest.
    fn drain_host_seat_batches(
        &mut self,
        batches: Vec<crate::native::seat_rows::QueuedSeatBatch>,
        nav: Option<&nav_planner::contract::NavLease>,
        carry: &mut HostDrainCarry,
    ) {
        let mut paging = false;
        for mut queued in batches {
            if self.reject_stale_host_batch(&queued) {
                continue;
            }
            if self.seat.as_ref().is_some_and(|seat| seat.held()) {
                self.drop_batch_gameplay_rows(&mut queued);
                carry.carried.push(queued);
                continue;
            }
            if self.seat_host_held {
                self.drop_batch_gameplay_rows(&mut queued);
                if queued.held_fold {
                    paging = true;
                    carry.carried.push(queued);
                    continue;
                }
            }
            if self.watchdog.holds_script_actions() {
                self.seat_held_tick();
                self.keep_watchdog_rows(&mut queued, &mut carry.watchdog_kept);
                carry.carried.push(queued);
                continue;
            }
            if !self.dispatch_open() || paging {
                carry.carried.push(queued);
                continue;
            }
            self.release_held_fold(&mut queued);
            if queued.held_fold {
                if let Some(rest) = self.consume_held_fold(queued, nav, &mut carry.incoming) {
                    paging = true;
                    carry.carried.push(rest);
                }
                continue;
            }
            self.consume_seat_batch(
                queued.batch,
                queued.observed_walk_outcome_seq,
                &queued.machine_events,
                nav,
                &mut carry.incoming,
            );
        }
    }

    /// A batch from a stale generation or a run stamp that does not match the
    /// seat's current run is rejected, and its rows are counted.
    fn reject_stale_host_batch(
        &mut self,
        queued: &crate::native::seat_rows::QueuedSeatBatch,
    ) -> bool {
        let current_generation = self.surface.as_ref().expect("batch producer").generation();
        if queued.generation != current_generation {
            self.reject_host_batch(queued, "dropped stale seat batch generation");
            return true;
        }
        let run = self.seat.as_ref().map(|seat| seat.run());
        if batch_run_stamp_mismatched(run, &queued.batch.starts) {
            self.reject_host_batch(queued, "dropped malformed seat batch run stamp");
            return true;
        }
        false
    }

    /// A rejected batch counts every row it carried.
    fn reject_host_batch(
        &mut self,
        queued: &crate::native::seat_rows::QueuedSeatBatch,
        reason: &str,
    ) {
        self.pending_logs.push(reason.into());
        if let Some(seat) = self.seat.as_mut() {
            seat.count_dropped(queued.rows());
        }
    }

    /// A watchdog recovery hold keeps the batch's controls for after the
    /// hold and drops its other rows. Aborts are never dropped: releases
    /// and the run-policy row join this frame in send order; walk aborts
    /// and the newest policy wait for the first frame after the hold.
    fn keep_watchdog_rows(
        &mut self,
        queued: &mut crate::native::seat_rows::QueuedSeatBatch,
        watchdog_kept: &mut Vec<crate::interact::QueuedInteract>,
    ) {
        let mut dropped = queued.rows();
        let observed_walk_outcome_seq = queued.observed_walk_outcome_seq;
        for row in queued.batch.reqs.drain(..) {
            if seat_reserved_row(&row.request) {
                dropped -= 1;
                watchdog_kept.push(crate::interact::QueuedInteract {
                    req: row.request,
                    observed_walk_outcome_seq,
                });
            }
        }
        queued.held_waits = crate::native::seat_rows::HeldWaitFacts::default();
        self.seat.as_mut().expect("armed").count_dropped(dropped);
    }

    /// Guardian-held batches compact into one retained fold; every other
    /// carried batch goes back to the producer in order.
    fn restore_carried_host_batches(
        &mut self,
        carried: Vec<crate::native::seat_rows::QueuedSeatBatch>,
    ) {
        if carried.is_empty() {
            return;
        }
        let carried = if self.seat.as_ref().is_some_and(|seat| seat.held()) {
            self.compact_held_seat_batches(carried)
        } else {
            carried
        };
        self.surface
            .as_ref()
            .expect("batch producer")
            .restore_seat_batches(carried);
    }

    /// This frame's dispatched rows: the stamped interact drain, the seat's
    /// pending delivery, and the watchdog's kept rows. The newest run-policy
    /// replacement leaves the list for the caller to publish.
    fn host_dispatched_reqs(
        &mut self,
        watchdog_kept: Vec<crate::interact::QueuedInteract>,
    ) -> (
        Vec<crate::interact::QueuedInteract>,
        Option<Option<api::run_policy::RunPolicyOverride>>,
    ) {
        let mut reqs = self.drain_interacts_stamped();
        if self.dispatch_open() || self.completed_seat_dispatch_open() {
            reqs.extend(std::mem::take(&mut self.seat_interact_delivery));
        }
        reqs.extend(watchdog_kept);
        let mut policy = None;
        reqs.retain(|queued| match &queued.req {
            crate::interact::InteractReq::RunPolicyOverride { policy: update } => {
                policy = Some(*update);
                false
            }
            crate::interact::InteractReq::GatherStop { .. }
            | crate::interact::InteractReq::CombatStop { .. } => {
                self.consume_api_release(&queued.req);
                false
            }
            crate::interact::InteractReq::GatherRun { .. }
            | crate::interact::InteractReq::CombatFight { .. }
            | crate::interact::InteractReq::ProgressRead { .. } => {
                self.pending_logs
                    .push("dropped malformed legacy API start outside typed seat".into());
                if let Some(seat) = self.seat.as_mut() {
                    seat.count_dropped(1);
                }
                false
            }
            _ => true,
        });
        (reqs, policy)
    }

    /// While the frame is held, no script row dispatches, so keep each walk
    /// abort and the newest run policy for the first frame after the hold;
    /// aborts are never dropped. The seat reserves one release slot per walk.
    fn keep_held_aborts(
        &mut self,
        policy: &mut Option<Option<api::run_policy::RunPolicyOverride>>,
        reqs: &mut Vec<crate::interact::QueuedInteract>,
    ) {
        let held = self.guardian_held
            || self.seat_host_held
            || (self.watchdog.holds_script_actions() && !self.api_owns_foreground());
        if !held {
            if !self.held_aborts.is_empty() {
                reqs.splice(0..0, self.held_aborts.drain(..));
            }
            let kept = self.take_held_policy();
            if policy.is_none() {
                *policy = kept;
            }
            return;
        }
        if let Some(update) = policy.take() {
            if let Some(seat) = self.seat.as_mut() {
                seat.discard_policy();
            }
            self.store_held_policy(update);
        }
        let mut dropped = 0;
        let kept = &mut self.held_aborts;
        reqs.retain(|queued| {
            if !matches!(queued.req, crate::interact::InteractReq::AbortWalk { .. }) {
                return true;
            }
            if !held_abort_is_duplicate(kept, queued) {
                if kept.len() < api::script_contract::MAX_WALK_RELEASES {
                    kept.push(queued.clone());
                } else {
                    dropped += 1;
                }
            }
            false
        });
        if let Some(seat) = self.seat.as_mut() {
            seat.count_dropped(dropped);
        }
    }
}

/// A retained row equal to this abort is the same walk's abort already held.
fn held_abort_is_duplicate(
    kept: &[crate::interact::QueuedInteract],
    queued: &crate::interact::QueuedInteract,
) -> bool {
    kept.iter().any(|held| held.req == queued.req)
}

/// The carried batches and watchdog rows one host frame's seat drain
/// accumulates.
#[derive(Default)]
struct HostDrainCarry {
    incoming: IncomingSeats,
    carried: Vec<crate::native::seat_rows::QueuedSeatBatch>,
    /// Reserved rows of batches that a watchdog recovery hold drops.
    watchdog_kept: Vec<crate::interact::QueuedInteract>,
}

/// A batch run stamp that does not match the seat's current run is malformed.
fn batch_run_stamp_mismatched(
    run: Option<api::selected::RunKey>,
    starts: &[crate::native::seat_rows::SeatStartInput],
) -> bool {
    match run {
        None => true,
        Some(run) => starts
            .iter()
            .any(|start| start.run != run.run || start.session != run.session),
    }
}
