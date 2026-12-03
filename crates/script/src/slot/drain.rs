//! Interact drains, seat batch admission, held folds and host dispatch.

use super::*;

impl SlotScript {
    /// Diagnostic/test drain without the observed-outcome stamp. Production
    /// host dispatch uses [`Self::drain_host_interacts`] so pre-takeover walking
    /// decisions cannot become fresh merely by passing through a raw queue.
    pub fn drain_interacts(&mut self) -> Vec<crate::interact::InteractReq> {
        if self.seat.is_some() {
            self.dispatch_seat_rows();
            return std::mem::take(&mut self.seat_interact_delivery)
                .into_iter()
                .map(|queued| queued.req)
                .collect();
        }
        self.drain_interacts_stamped()
            .into_iter()
            .map(|queued| queued.req)
            .collect()
    }

    fn drain_interacts_stamped(&mut self) -> Vec<crate::interact::QueuedInteract> {
        debug_assert!(
            !(self.compiled.is_some() && self.surface.is_some()),
            "a slot never owns both a compiled script and a Load isolate"
        );
        match &self.surface {
            Some(isolate) => isolate.drain_interacts_stamped(),
            None => {
                let reqs = std::mem::take(&mut self.compiled_interacts);
                let stamps = std::mem::take(&mut self.compiled_interact_outcome_seqs);
                debug_assert_eq!(reqs.len(), stamps.len());
                reqs.into_iter()
                    .zip(stamps)
                    .map(
                        |(req, observed_walk_outcome_seq)| crate::interact::QueuedInteract {
                            req,
                            observed_walk_outcome_seq,
                        },
                    )
                    .collect()
            }
        }
    }

    /// One physical isolate batch is the custody unit: its generation and
    /// observed-walk stamp cannot be borrowed from a later producer tick.
    pub(super) fn consume_seat_batch(
        &mut self,
        batch: DecodedSeatBatch,
        observed_walk_outcome_seq: u64,
        machine_events: &[crate::native::seat_rows::SeatMachineEvent],
        nav: Option<&nav_planner::contract::NavLease>,
    ) {
        if self.admit_seat_batch(&batch) {
            self.apply_seat_batch(batch, observed_walk_outcome_seq, machine_events, nav);
        }
    }

    /// Admit and apply one decoded batch through the real seat path.
    #[cfg(feature = "test-hooks")]
    pub fn consume_seat_batch_for_test(
        &mut self,
        batch: DecodedSeatBatch,
        observed_walk_outcome_seq: u64,
        machine_events: &[crate::native::seat_rows::SeatMachineEvent],
    ) {
        self.consume_seat_batch(batch, observed_walk_outcome_seq, machine_events, None);
    }

    /// Preflight a batch before any of its rows reaches the seat. A
    /// malformed batch is dropped whole, and its rows are counted.
    fn admit_seat_batch(&mut self, batch: &DecodedSeatBatch) -> bool {
        let Some(seat) = self.seat.as_ref() else {
            self.pending_logs
                .push("seat batch without an armed seat".into());
            return false;
        };
        let run = seat.run();
        let Some(execution) = self.seat_fence.current() else {
            self.pending_logs
                .push("seat batch without an execution fence".into());
            return false;
        };
        if batch.starts.iter().any(|start| {
            start.run != run.run
                || start.session != run.session
                || RequestStamp::new(start.id, start.parent, None, execution).is_err()
        }) {
            self.pending_logs
                .push("dropped malformed seat batch: start run or stamp".into());
            self.seat
                .as_mut()
                .expect("armed")
                .count_dropped(batch.reqs.len());
            return false;
        }
        if let Err(error) = seat
            .validate_mirror_revokes(batch.mirror_revokes.iter().map(|row| (row.owner, row.seq)))
        {
            // An ordered connection cannot skip an unacknowledged sequence:
            // the adapter carries a contiguous prefix until page receipt.
            self.pending_logs.push(format!(
                "dropped malformed seat batch: mirror sequence {error:?}"
            ));
            self.seat
                .as_mut()
                .expect("armed")
                .count_dropped(batch.reqs.len());
            return false;
        }
        true
    }

    /// Apply an admitted batch: push its rows, then its controls and
    /// starts, then take and dispatch.
    fn apply_seat_batch(
        &mut self,
        mut batch: DecodedSeatBatch,
        observed_walk_outcome_seq: u64,
        machine_events: &[crate::native::seat_rows::SeatMachineEvent],
        nav: Option<&nav_planner::contract::NavLease>,
    ) {
        let execution = self
            .seat_fence
            .current()
            .expect("an admitted batch has an execution fence");
        // The isolate emitted these rows before this host batch applied its
        // terminal controls. Pin push-time authority now; watermark, controls
        // and starts then settle or witness the rows before Take/Dispatch.
        self.push_seat_rows(
            batch.reqs.drain(..),
            &batch.starts,
            observed_walk_outcome_seq,
        );
        let seat = self.seat.as_mut().expect("armed");
        seat.watermark(batch.consumed_terminal_seq);
        for cancel in &batch.cancels {
            if !seat.live().iter().any(|entry| entry.id == cancel.of)
                && !seat.results().iter().any(|result| result.id == cancel.of)
                && batch.starts.iter().any(|start| start.id == cancel.of)
            {
                // The cancellation is part of the carried pending start.
                continue;
            }
            if let Err(error) = seat.cancel(cancel.of, cancel.reason) {
                self.pending_logs
                    .push(format!("seat cancel refused: {error:?}"));
            }
        }
        for revoke in &batch.mirror_revokes {
            if let Err(error) = seat.apply_mirror_revoke(revoke.owner, revoke.seq) {
                self.pending_logs
                    .push(format!("seat mirror revoke refused: {error:?}"));
            }
        }
        for decision in &mut batch.decisions {
            if seat.decide_with_answer(
                decision.of,
                decision.sequence,
                std::mem::take(&mut decision.answer),
            ) == crate::native::seat::SeatDecisionStatus::Invalid
            {
                self.pending_logs.push(format!(
                    "seat decision did not match a live prompt: {} seq {}",
                    decision.of.get(),
                    decision.sequence.get()
                ));
            }
        }
        self.stop_cancelled_api_work();
        self.stop_cancelled_bank_work();
        for start in &mut batch.starts {
            let stamp = RequestStamp::new(start.id, start.parent, None, execution)
                .expect("start stamp was preflighted");
            let cancelled = batch.cancels.iter().any(|cancel| {
                cancel.of == start.id
                    && cancel.reason == api::script_contract::CallbackCancelReason::ParentAborted
            });
            let api_foreground = self.api_owns_foreground();
            let admission = match self
                .seat
                .as_mut()
                .expect("armed")
                .start_with_api_foreground(stamp, start.kind, cancelled, api_foreground)
            {
                Ok(admission) => admission,
                Err(error) => {
                    self.pending_logs
                        .push(format!("seat start refused: {error:?}"));
                    break;
                }
            };
            match admission {
                Admission::Admitted => {
                    if batch.cancels.iter().any(|cancel| {
                        cancel.of == start.id
                            && cancel.reason
                                == api::script_contract::CallbackCancelReason::HookThrew
                    }) {
                        if let Err(error) = self.seat.as_mut().expect("armed").cancel(
                            start.id,
                            api::script_contract::CallbackCancelReason::HookThrew,
                        ) {
                            self.pending_logs
                                .push(format!("seat hook throw refused: {error:?}"));
                        }
                        continue;
                    }
                    match std::mem::replace(&mut start.args, SeatStartArgs::Empty) {
                        SeatStartArgs::Gather(settings) => {
                            self.start_api_gather(start.id.get(), &Arc::new(settings));
                        }
                        SeatStartArgs::Combat(request) => {
                            self.start_api_combat(start.id.get(), &Arc::new(request));
                        }
                        SeatStartArgs::CastNpc(request) => {
                            self.start_api_cast_npc(start.id, request);
                        }
                        SeatStartArgs::QuestProgress { name, journal_only } => {
                            self.start_api_progress(
                                start.id.get(),
                                &name,
                                journal_only,
                                nav.cloned(),
                            );
                        }
                        SeatStartArgs::Bank(request) => {
                            self.start_bank(start.id, request);
                        }
                        SeatStartArgs::Shop(request) => self.start_shop(start.id, request),
                        SeatStartArgs::Empty => {}
                    }
                }
                Admission::Deferred => break,
                Admission::Refused(_)
                | Admission::Cancelled
                | Admission::Duplicate
                | Admission::Stale => {}
            }
        }
        for event in machine_events {
            use crate::native::seat_rows::SeatMachineEventKind as MachineEventKind;
            let seat = self.seat.as_mut().expect("armed");
            let result = match event.kind {
                MachineEventKind::Phase(phase) => seat.set_machine_phase(event.id, phase),
                MachineEventKind::Done => seat.complete(event.id, false),
                MachineEventKind::Failed => seat.complete(event.id, true),
                MachineEventKind::Aborted(reason) => seat.revoke(event.id, reason),
                MachineEventKind::ManualWalk => seat.manual_walk(event.id),
            };
            if let Err(error) = result {
                self.pending_logs
                    .push(format!("seat machine event refused: {error:?}"));
            }
        }
        self.dispatch_seat_rows();
        self.settle_api_seat_terminals();
    }

    /// Pin each row's push-time authority and queue it in the seat. A row
    /// whose lineage names a start of `starts` that the seat has not
    /// admitted yet has conditional custody until that start is admitted.
    fn push_seat_rows(
        &mut self,
        rows: impl Iterator<Item = crate::native::seat_rows::SeatInteractDecoded>,
        starts: &[crate::native::seat_rows::SeatStartInput],
        observed_walk_outcome_seq: u64,
    ) {
        use api::script_contract::{AuthorityStatus, EmissionClass};
        for row in rows {
            let source = match (row.lineage, row.mirror_owner) {
                (None, None) => EmissionSource::Root,
                (lineage, mirror) => {
                    let pending = lineage.and_then(|id| {
                        let seat = self.seat.as_ref().expect("armed");
                        (!seat.live().iter().any(|entry| entry.id == id)
                            && !seat.results().iter().any(|result| result.id == id)
                            && !matches!(
                                seat.lookup(id),
                                AuthorityStatus::Revoked | AuthorityStatus::Expired
                            ))
                        .then(|| starts.iter().find(|start| start.id == id))
                        .flatten()
                    });
                    match (lineage, mirror, pending) {
                        (Some(id), None, Some(start)) => EmissionSource::Pending {
                            owner: id,
                            parent: start.parent,
                            kind: start.kind,
                        },
                        (Some(id), Some(owner), Some(start)) => EmissionSource::PendingMirror {
                            owner,
                            pending: id,
                            parent: start.parent,
                            kind: start.kind,
                        },
                        (Some(id), _, None)
                            if !self
                                .seat
                                .as_ref()
                                .expect("armed")
                                .live()
                                .iter()
                                .any(|entry| entry.id == id)
                                && !self
                                    .seat
                                    .as_ref()
                                    .expect("armed")
                                    .results()
                                    .iter()
                                    .any(|result| result.id == id)
                                && !matches!(
                                    self.seat.as_ref().expect("armed").lookup(id),
                                    AuthorityStatus::Revoked | AuthorityStatus::Expired
                                ) =>
                        {
                            EmissionSource::InvalidExternal(id)
                        }
                        (Some(id), None, None) => EmissionSource::Owner(id),
                        (parent, Some(owner), None) => EmissionSource::Mirror { owner, parent },
                        (None, Some(_), Some(_)) => {
                            unreachable!("a pending start requires a lineage id")
                        }
                        (None, None, _) => unreachable!("root handled above"),
                    }
                }
            };
            let (class, release) =
                seat_interact_class(&row.request, row.lineage.or(row.mirror_owner));
            let walk = seat_walk_id(&row.request, row.mirror_owner.or(row.lineage));
            let reserved_policy = matches!(
                row.request,
                crate::interact::InteractReq::RunPolicyOverride { .. }
            );
            let effect = SeatEffect::Interact(crate::interact::QueuedInteract {
                req: row.request,
                observed_walk_outcome_seq,
            });
            let result = match walk {
                Some(id) if class == EmissionClass::Gameplay => self
                    .seat
                    .as_mut()
                    .expect("armed")
                    .push_walk(effect, source, id),
                _ if reserved_policy => self
                    .seat
                    .as_mut()
                    .expect("armed")
                    .push_policy(effect, source),
                _ => self
                    .seat
                    .as_mut()
                    .expect("armed")
                    .push(effect, class, source, release),
            };
            if let Err(error) = result {
                self.pending_logs
                    .push(format!("seat isolate emission refused: {error:?}"));
            }
        }
    }

    fn compact_held_seat_batches(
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
        use crate::interact::InteractReq;
        for waiting in batches.iter_mut().rev().filter(|batch| batch.held_fold) {
            carry_waiting_controls(waiting, &mut latest);
        }
        let mut releases: Vec<crate::native::seat_rows::SeatInteractDecoded> = Vec::new();
        let mut walk_releases = 0;
        let mut lane: Vec<crate::native::seat_rows::SeatInteractDecoded> = Vec::new();
        let mut replacements: Vec<crate::native::seat_rows::SeatInteractDecoded> = Vec::new();
        let mut policy = None;
        let mut waits = crate::native::seat_rows::HeldWaitFacts::default();
        let mut refused_posts: Vec<u64> = Vec::new();
        let mut dropped = 0;
        for batch in batches.iter_mut().chain(std::iter::once(&mut latest)) {
            waits = waits.then(std::mem::take(&mut batch.held_waits));
            for row in batch.batch.reqs.drain(..) {
                if let Some(key) = HeldReplacement::of(&row.request) {
                    match replacements
                        .iter_mut()
                        .find(|kept| HeldReplacement::of(&kept.request) == Some(key))
                    {
                        Some(kept) => *kept = row,
                        None => replacements.push(row),
                    }
                    continue;
                }
                match &row.request {
                    InteractReq::AbortWalk { .. }
                    | InteractReq::GatherStop { .. }
                    | InteractReq::CombatStop { .. } => {
                        if releases.iter().any(|kept| kept.request == row.request) {
                            continue;
                        }
                        if matches!(row.request, InteractReq::AbortWalk { .. }) {
                            if walk_releases == api::script_contract::MAX_WALK_RELEASES {
                                dropped += 1;
                                continue;
                            }
                            walk_releases += 1;
                        }
                        releases.push(row);
                    }
                    InteractReq::RunPolicyOverride { .. } => policy = Some(row),
                    InteractReq::WaitEnqueued => waits.enqueue(),
                    InteractReq::WaitSettled => waits.settle(),
                    InteractReq::ChannelPost { channel_id, .. }
                        if lane.len() + HeldReplacement::KEYS >= HELD_LIFECYCLE_ROWS =>
                    {
                        dropped += 1;
                        if !refused_posts.contains(channel_id) {
                            refused_posts.push(*channel_id);
                        }
                    }
                    _ if seat_interact_class(&row.request, row.lineage.or(row.mirror_owner)).0
                        == api::script_contract::EmissionClass::Lifecycle =>
                    {
                        lane.push(row);
                    }
                    // Gameplay normally leaves before the fold. A row that
                    // still reaches it is discarded here, and counted.
                    _ => dropped += 1,
                }
            }
        }
        if let Some(seat) = &mut self.seat {
            seat.count_dropped(dropped);
        }
        self.notify_held_channel_refusals(refused_posts);
        releases.extend(policy);
        releases.extend(lane);
        releases.extend(replacements);
        latest.batch.reqs = releases;
        latest.held_waits = waits;
        latest.held_fold = true;
        vec![latest]
    }

    /// Hand a retained guardian-hold batch to the seat in pages. A page holds no
    /// more non-reserved rows than the next `take` moves, so `take` clears none.
    /// Releases and the policy row lead on the first page; replacements close
    /// the batch after the lane. Returns the rest when the seat has no room this
    /// frame.
    fn consume_held_fold(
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
    fn release_held_fold(&mut self, batch: &mut crate::native::seat_rows::QueuedSeatBatch) {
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
    fn drop_expired_hold_rows(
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

    fn run_policy_output_mut(&mut self) -> &mut RunPolicyOutput {
        let generation = self.runtime_generation;
        self.run_policy_output.get_or_insert_with(|| {
            Box::new(RunPolicyOutput {
                runtime_generation: generation,
                ..RunPolicyOutput::default()
            })
        })
    }

    fn take_held_policy(&mut self) -> Option<Option<api::run_policy::RunPolicyOverride>> {
        self.run_policy_output
            .as_mut()
            .and_then(|state| state.held_policy.take())
    }

    fn store_held_policy(&mut self, policy: Option<api::run_policy::RunPolicyOverride>) {
        self.run_policy_output_mut().held_policy = Some(policy);
    }

    pub(super) fn clear_held_policy(&mut self) {
        if let Some(state) = self.run_policy_output.as_mut() {
            state.held_policy = None;
        }
    }

    fn update_run_policy_output(
        &mut self,
        compatibility_update: Option<Option<api::run_policy::RunPolicyOverride>>,
        native: Option<api::run_policy::RunPolicyOverride>,
    ) -> Option<Option<api::run_policy::RunPolicyOverride>> {
        let generation = self.runtime_generation;
        let generation_changed = self
            .run_policy_output
            .as_ref()
            .is_some_and(|state| state.runtime_generation != generation);
        let previous_published = self
            .run_policy_output
            .as_ref()
            .is_some_and(|state| state.published.is_some());
        if self.run_policy_output.is_none() && compatibility_update.is_none() && native.is_none() {
            return None;
        }
        let state = self.run_policy_output_mut();
        if state.runtime_generation != generation {
            state.runtime_generation = generation;
            state.compatibility = None;
            state.published = None;
        }
        if let Some(update) = compatibility_update {
            state.compatibility = update;
        }
        let effective = crate::native::run_policy::effective_policy(state.compatibility, native);
        if compatibility_update.is_some() {
            state.published = Some(effective);
            return Some(effective);
        }
        if native.is_some() && state.published != Some(effective) {
            state.published = Some(effective);
            return Some(effective);
        }
        if state.published.is_some() && state.published != Some(effective) {
            state.published = Some(effective);
            return Some(effective);
        }
        if generation_changed && previous_published {
            state.published = Some(None);
            return Some(None);
        }
        None
    }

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
        let mut batches = self
            .surface
            .as_ref()
            .map_or_else(Vec::new, |surface| surface.drain_seat_batches());
        self.drop_expired_hold_rows(&mut batches);
        let mut carried = Vec::new();
        // Set when the retained guardian-hold batch still has pages that
        // the seat cannot take in this frame.
        let mut paging = false;
        // Reserved rows of batches that a watchdog recovery hold drops.
        let mut watchdog_kept = Vec::new();
        for mut queued in batches {
            let current_generation = self.surface.as_ref().expect("batch producer").generation();
            if queued.generation != current_generation {
                self.pending_logs
                    .push("dropped stale seat batch generation".into());
                if let Some(seat) = self.seat.as_mut() {
                    seat.count_dropped(queued.rows());
                }
                continue;
            }
            let run = self.seat.as_ref().map(|seat| seat.run());
            if run.is_none_or(|run| {
                queued
                    .batch
                    .starts
                    .iter()
                    .any(|start| start.run != run.run || start.session != run.session)
            }) {
                self.pending_logs
                    .push("dropped malformed seat batch run stamp".into());
                if let Some(seat) = self.seat.as_mut() {
                    seat.count_dropped(queued.rows());
                }
                continue;
            }
            if self.seat.as_ref().is_some_and(|seat| seat.held()) {
                self.drop_batch_gameplay_rows(&mut queued);
                // The carrier still owns starts, controls, watermark and
                // releases. Guardian-held gameplay is never replayed.
                carried.push(queued);
                continue;
            }
            if self.seat_host_held {
                // Held tick: drop and count this frame's gameplay. The seat is
                // not frozen, so controls and other rows apply now.
                self.drop_batch_gameplay_rows(&mut queued);
                if queued.held_fold {
                    // The guardian's retained pages wait for the hold to
                    // end, and later batches queue behind them.
                    paging = true;
                    carried.push(queued);
                    continue;
                }
            }
            if self.watchdog.holds_script_actions() {
                self.seat_held_tick();
                // A watchdog recovery hold keeps the batch's controls for
                // after the hold and drops its other rows. Aborts are never
                // dropped: releases and the run-policy row join this frame in
                // send order; walk aborts and the newest policy wait for the
                // first frame after the hold.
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
                carried.push(queued);
                continue;
            }
            if !self.dispatch_open() || paging {
                // Closed dispatch keeps the batch. So do retained pages that
                // wait: later batches queue behind them, in order.
                carried.push(queued);
                continue;
            }
            self.release_held_fold(&mut queued);
            if queued.held_fold {
                if let Some(rest) = self.consume_held_fold(queued, nav) {
                    paging = true;
                    carried.push(rest);
                }
                continue;
            }
            self.consume_seat_batch(
                queued.batch,
                queued.observed_walk_outcome_seq,
                &queued.machine_events,
                nav,
            );
        }
        if !carried.is_empty() {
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
        if self.dispatch_open() || self.completed_seat_dispatch_open() {
            self.dispatch_seat_rows();
        }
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
        self.keep_held_aborts(&mut policy, &mut reqs);
        let compatibility_update = policy;
        let native_policy = self
            .native_runtime
            .run_policy_override(self.native_run(), Instant::now());
        let policy = self.update_run_policy_output(compatibility_update, native_policy);
        (policy, reqs, self.api_owns_foreground())
    }

    fn drop_batch_gameplay_rows(&mut self, queued: &mut crate::native::seat_rows::QueuedSeatBatch) {
        let before = queued.batch.reqs.len();
        queued.batch.reqs.retain(|row| {
            seat_interact_class(&row.request, row.lineage.or(row.mirror_owner)).0
                != api::script_contract::EmissionClass::Gameplay
        });
        if let Some(seat) = self.seat.as_mut() {
            seat.count_dropped(before - queued.batch.reqs.len());
        }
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
            // A policy update of this frame is newer than the kept one.
            let kept = self.take_held_policy();
            if policy.is_none() {
                *policy = kept;
            }
            return;
        }
        if let Some(update) = policy.take() {
            // A policy row that still waits in the seat was sent before
            // this one. Only the newest is kept.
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
            // Only aborts are kept, so an equal row is the same walk's abort.
            if !kept.iter().any(|held| held.req == queued.req) {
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

    /// Diagnostic/test injection: stamps raw rows with the runtime's current
    /// observed outcome. Production Pause/restoration must retain the original
    /// stamp through [`Self::restore_host_interacts`].
    pub fn restore_interacts(&mut self, drained: Vec<crate::interact::InteractReq>) {
        debug_assert!(
            !(self.compiled.is_some() && self.surface.is_some()),
            "a slot never owns both a compiled script and a Load isolate"
        );
        match &self.surface {
            Some(surface) => surface.restore_interacts_stamped(
                drained
                    .into_iter()
                    .map(|req| crate::interact::QueuedInteract {
                        req,
                        observed_walk_outcome_seq: 0,
                    })
                    .collect(),
            ),
            None => {
                let seq = self.native_runtime.observed_walk_outcome.seq();
                self.restore_host_interacts(
                    drained
                        .into_iter()
                        .map(|req| crate::interact::QueuedInteract {
                            req,
                            observed_walk_outcome_seq: seq,
                        })
                        .collect(),
                );
            }
        }
    }

    pub fn restore_host_interacts(&mut self, drained: Vec<crate::interact::QueuedInteract>) {
        match &self.surface {
            Some(isolate) => isolate.restore_interacts_stamped(drained),
            None => {
                let (mut reqs, mut stamps): (Vec<_>, Vec<_>) = drained
                    .into_iter()
                    .map(|queued| (queued.req, queued.observed_walk_outcome_seq))
                    .unzip();
                reqs.append(&mut self.compiled_interacts);
                stamps.append(&mut self.compiled_interact_outcome_seqs);
                self.compiled_interacts = reqs;
                self.compiled_interact_outcome_seqs = stamps;
            }
        }
    }

    pub fn drain_lifecycle(&mut self) -> Vec<crate::interact::InteractReq> {
        let mut facts = self
            .surface
            .as_ref()
            .map_or_else(Vec::new, |surface| surface.drain_lifecycle());
        // Production surface clients carry lifecycle facts in their seat
        // batches. Those rows reach this drain through dispatch_seat_rows,
        // rather than the surface's separate (empty) drain_lifecycle.
        #[cfg(feature = "test-hooks")]
        if self.surface_family() == Some(SurfaceFamily::LuauV2) {
            for fact in &self.seat_lifecycle {
                match fact {
                    crate::interact::InteractReq::WaitEnqueued => {
                        self.surface_wait_drained_for_test.0 += 1;
                    }
                    crate::interact::InteractReq::WaitSettled => {
                        self.surface_wait_drained_for_test.1 += 1;
                    }
                    _ => {}
                }
            }
        }
        facts.append(&mut self.seat_lifecycle);
        facts
    }
}
