//! Held seat batches: the guardian-hold fold that compacts repeated control
//! pages, the retained-batch carriers, and the paged hand-off to the seat.

use super::*;

/// The accumulators a held fold keeps while it folds repeated control pages
/// into one newest batch.
#[derive(Default)]
struct HeldFold {
    releases: Vec<crate::native::seat_rows::SeatInteractDecoded>,
    walk_releases: usize,
    lane: Vec<crate::native::seat_rows::SeatInteractDecoded>,
    replacements: Vec<crate::native::seat_rows::SeatInteractDecoded>,
    policy: Option<crate::native::seat_rows::SeatInteractDecoded>,
    waits: crate::native::seat_rows::HeldWaitFacts,
    refused_posts: Vec<u64>,
    dropped: usize,
}

impl HeldFold {
    /// Fold one decoded row: replacements keep the newest value per key,
    /// releases are carried once, wait facts fold to one summary, and the
    /// channel and inspect rows stay in one ordered lane.
    fn take_row(&mut self, row: crate::native::seat_rows::SeatInteractDecoded) {
        let Some(row) = self.take_replacement_row(row) else {
            return;
        };
        use crate::interact::InteractReq;
        match &row.request {
            InteractReq::AbortWalk { .. }
            | InteractReq::GatherStop { .. }
            | InteractReq::CombatStop { .. } => self.take_release_row(row),
            InteractReq::RunPolicyOverride { .. } => self.policy = Some(row),
            InteractReq::WaitEnqueued => self.waits.enqueue(),
            InteractReq::WaitSettled => self.waits.settle(),
            InteractReq::ChannelPost { channel_id, .. }
                if self.lane.len() + HeldReplacement::KEYS >= HELD_LIFECYCLE_ROWS =>
            {
                self.dropped += 1;
                if !self.refused_posts.contains(channel_id) {
                    self.refused_posts.push(*channel_id);
                }
            }
            _ if seat_interact_class(&row.request, row.lineage.or(row.mirror_owner)).0
                == api::script_contract::EmissionClass::Lifecycle =>
            {
                self.lane.push(row);
            }
            // Gameplay normally leaves before the fold. A row that
            // still reaches it is discarded here, and counted.
            _ => self.dropped += 1,
        }
    }

    /// Fold one release row: a repeated release is dropped, a walk abort
    /// counts against the per-walk release cap, and the rest are carried once.
    fn take_release_row(&mut self, row: crate::native::seat_rows::SeatInteractDecoded) {
        use crate::interact::InteractReq;
        if self.releases.iter().any(|kept| kept.request == row.request) {
            return;
        }
        if matches!(row.request, InteractReq::AbortWalk { .. }) {
            if self.walk_releases == api::script_contract::MAX_WALK_RELEASES {
                self.dropped += 1;
                return;
            }
            self.walk_releases += 1;
        }
        self.releases.push(row);
    }

    /// Fold a replacement row and keep the newest value per key; a row that
    /// is not a replacement is handed back untouched so the caller can fold
    /// it by request type.
    fn take_replacement_row(
        &mut self,
        row: crate::native::seat_rows::SeatInteractDecoded,
    ) -> Option<crate::native::seat_rows::SeatInteractDecoded> {
        let Some(key) = HeldReplacement::of(&row.request) else {
            return Some(row);
        };
        match self
            .replacements
            .iter_mut()
            .find(|kept| HeldReplacement::of(&kept.request) == Some(key))
        {
            Some(kept) => *kept = row,
            None => self.replacements.push(row),
        }
        None
    }
}

impl SlotScript {
    pub(super) fn compact_held_seat_batches(
        &mut self,
        mut batches: Vec<crate::native::seat_rows::QueuedSeatBatch>,
    ) -> Vec<crate::native::seat_rows::QueuedSeatBatch> {
        let Some(mut latest) = batches.pop() else {
            return batches;
        };
        // The isolate repeats unacknowledged starts, cancels, mirror revokes,
        // machine events and terminal watermarks; the newest batch supersedes
        // those pages. A batch still waiting in the seat keeps its controls
        // first, in order (`carry_waiting_controls`). Releases are never dropped
        // (a repeat of the same target and id is carried once), replacements
        // keep the newest value per key, and wait facts fold to one summary.
        // Channel and inspect rows stay in one ordered lane.
        for waiting in batches.iter_mut().rev().filter(|batch| batch.held_fold) {
            carry_waiting_controls(waiting, &mut latest);
        }
        let mut fold = HeldFold::default();
        for batch in batches.iter_mut().chain(std::iter::once(&mut latest)) {
            fold.waits = fold.waits.then(std::mem::take(&mut batch.held_waits));
            for row in batch.batch.reqs.drain(..) {
                fold.take_row(row);
            }
        }
        if let Some(seat) = &mut self.seat {
            seat.count_dropped(fold.dropped);
        }
        self.notify_held_channel_refusals(std::mem::take(&mut fold.refused_posts));
        latest.batch.reqs = assemble_folded_releases(&mut fold);
        latest.held_waits = fold.waits;
        latest.held_fold = true;
        vec![latest]
    }

    /// Hand a retained guardian-hold batch to the seat in pages. A page holds no
    /// more non-reserved rows than the next `take` moves, so `take` clears none.
    /// Releases and the policy row lead on the first page; replacements close
    /// the batch after the lane. Returns the rest when the seat has no room this
    /// frame.
    pub(super) fn consume_held_fold(
        &mut self,
        mut queued: crate::native::seat_rows::QueuedSeatBatch,
        nav: Option<&nav_planner::contract::NavLease>,
    ) -> Option<crate::native::seat_rows::QueuedSeatBatch> {
        if !self.admit_seat_batch(&queued.batch) {
            return None;
        }
        loop {
            let room = self.seat.as_ref().map_or(0, |seat| seat.take_room());
            let rows = &queued.batch.reqs;
            let unreserved = rows
                .iter()
                .filter(|row| !seat_reserved_row(&row.request))
                .count();
            if unreserved <= room {
                self.apply_seat_batch(
                    queued.batch,
                    queued.observed_walk_outcome_seq,
                    &queued.machine_events,
                    nav,
                );
                return None;
            }
            let replacements = rows
                .iter()
                .rev()
                .take_while(|row| HeldReplacement::of(&row.request).is_some())
                .count();
            // Every reserved row goes with this page; only the non-reserved
            // rows wait for room. The fold puts all reserved rows first.
            let page = room.min(unreserved - replacements);
            let cut = held_fold_page_cut(rows, page);
            if cut == 0 {
                return Some(queued);
            }
            self.push_seat_rows(
                queued.batch.reqs.drain(..cut),
                &queued.batch.starts,
                queued.observed_walk_outcome_seq,
            );
            self.dispatch_seat_rows();
        }
    }

    /// Tell each script channel whose post the hold refused, once in each
    /// hold, through the broker's status delivery path.
    fn notify_held_channel_refusals(&mut self, refused: Vec<u64>) {
        let mut statuses = Vec::new();
        for channel_id in refused {
            if self.held_channel_refusals.contains(&channel_id) {
                continue;
            }
            self.held_channel_refusals.push(channel_id);
            statuses.push(crate::interact::InteractReq::ChannelStatus {
                channel_id,
                message: HELD_CHANNEL_POST_REFUSED.into(),
            });
        }
        if !statuses.is_empty() {
            let _ = self.post_channel_events(&statuses);
        }
    }

    /// Hand a held batch's wait summary to the watchdog lane before the seat
    /// consumes it. Wait facts carry no authority and skip the seat's row limit.
    /// The hold ended, so its channel refusal notices end too.
    pub(super) fn release_held_fold(
        &mut self,
        batch: &mut crate::native::seat_rows::QueuedSeatBatch,
    ) {
        self.held_channel_refusals.clear();
        let waits = std::mem::take(&mut batch.held_waits);
        self.seat_lifecycle
            .reserve(usize::try_from(waits.rows()).unwrap_or(usize::MAX));
        self.seat_lifecycle.extend(waits.replay());
    }

    /// A Paused guardian frame still receives isolate batches. Fold their
    /// repeated control pages before the host resumes ordinary dispatch.
    pub fn retain_held_seat_batches(&mut self) {
        if !self.seat.as_ref().is_some_and(|seat| seat.held()) {
            return;
        }
        let Some(isolate) = &self.surface else {
            return;
        };
        let generation = isolate.generation();
        let batches = isolate.drain_seat_batches();
        if batches.is_empty() {
            return;
        }
        let run = self.seat.as_ref().expect("held seat").run();
        let mut carried = Vec::new();
        for mut queued in batches {
            if queued.generation != generation
                || queued
                    .batch
                    .starts
                    .iter()
                    .any(|start| start.run != run.run || start.session != run.session)
            {
                self.seat
                    .as_mut()
                    .expect("held seat")
                    .count_dropped(queued.rows());
                continue;
            }
            let before = queued.batch.reqs.len();
            queued.batch.reqs.retain(|row| {
                seat_interact_class(&row.request, row.lineage.or(row.mirror_owner)).0
                    != api::script_contract::EmissionClass::Gameplay
            });
            self.seat
                .as_mut()
                .expect("held seat")
                .count_dropped(before - queued.batch.reqs.len());
            carried.push(queued);
        }
        let carried = self.compact_held_seat_batches(carried);
        self.surface
            .as_ref()
            .expect("batch producer")
            .restore_seat_batches(carried);
    }

    #[cfg(feature = "test-hooks")]
    pub fn seat_batch_backlog(&self) -> usize {
        self.surface
            .as_ref()
            .map_or(0, |surface| surface.seat_batch_backlog())
    }

    /// Return the number of retained fold batches, not their row count.
    #[cfg(feature = "test-hooks")]
    pub fn held_fold_len(&self) -> usize {
        self.surface
            .as_ref()
            .map_or(0, |surface| surface.held_fold_len())
    }

    /// An expired hold makes its queued interaction stale: drop every
    /// undispatched row of the owners whose hold expired now, by identity, in
    /// the drained batches and in the seat's custody. The owner fails at its
    /// next step and its script's retry applies.
    pub(super) fn drop_expired_hold_rows(
        &mut self,
        batches: &mut [crate::native::seat_rows::QueuedSeatBatch],
    ) {
        let Some(surface) = self.surface.as_ref() else {
            return;
        };
        let owners = surface.expired_hold_owners(Instant::now());
        if owners == [None, None] {
            return;
        }
        let mut dropped = 0;
        for queued in batches.iter_mut() {
            let before = queued.batch.reqs.len();
            queued
                .batch
                .reqs
                .retain(|row| row.mirror_owner.is_none() || !owners.contains(&row.mirror_owner));
            dropped += before - queued.batch.reqs.len();
        }
        if let Some(seat) = self.seat.as_mut() {
            for owner in owners.into_iter().flatten() {
                seat.drop_expired_hold_rows(owner);
            }
            seat.count_dropped(dropped);
        }
        if dropped > 0 {
            self.pending_logs.push(format!(
                "dropped {dropped} queued row(s) whose interaction hold expired"
            ));
        }
    }

    pub(super) fn drop_batch_gameplay_rows(
        &mut self,
        queued: &mut crate::native::seat_rows::QueuedSeatBatch,
    ) {
        let before = queued.batch.reqs.len();
        queued.batch.reqs.retain(|row| {
            seat_interact_class(&row.request, row.lineage.or(row.mirror_owner)).0
                != api::script_contract::EmissionClass::Gameplay
        });
        if let Some(seat) = self.seat.as_mut() {
            seat.count_dropped(before - queued.batch.reqs.len());
        }
    }
}

/// The first `page` non-reserved rows plus every reserved row ahead of them.
fn held_fold_page_cut(
    rows: &[crate::native::seat_rows::SeatInteractDecoded],
    page: usize,
) -> usize {
    let mut cut = 0;
    let mut paged = 0;
    while let Some(row) = rows.get(cut) {
        if !seat_reserved_row(&row.request) {
            if paged == page {
                break;
            }
            paged += 1;
        }
        cut += 1;
    }
    cut
}

/// Releases lead, then the policy row, the lane and the replacements.
fn assemble_folded_releases(
    fold: &mut HeldFold,
) -> Vec<crate::native::seat_rows::SeatInteractDecoded> {
    let mut releases = std::mem::take(&mut fold.releases);
    releases.extend(fold.policy.take());
    releases.extend(std::mem::take(&mut fold.lane));
    releases.extend(std::mem::take(&mut fold.replacements));
    releases
}
