//! Seat batch custody: preflight, row push, and the admit-and-apply path
//! that moves one decoded batch through the real seat.

use super::*;
use crate::native::seat::StartFlags;

/// True when the seat holds no live, result or revoked/expired authority for
/// `id`: the row's owner is unknown to the seat.
fn unadmitted_authority(seat: &GameplaySeat<SeatEffect>, id: RequestId) -> bool {
    !seat.live().iter().any(|entry| entry.id == id)
        && !seat.results().iter().any(|result| result.id == id)
        && !matches!(
            seat.lookup(id),
            api::script_contract::AuthorityStatus::Revoked
                | api::script_contract::AuthorityStatus::Expired
        )
}

/// A start of `starts` the seat has not admitted yet: the row keeps
/// conditional custody until that start is admitted.
fn pending_start_for<'a>(
    seat: &GameplaySeat<SeatEffect>,
    starts: &'a [crate::native::seat_rows::SeatStartInput],
    id: RequestId,
) -> Option<&'a crate::native::seat_rows::SeatStartInput> {
    if !unadmitted_authority(seat, id) {
        return None;
    }
    starts.iter().find(|start| start.id == id)
}

/// Pin each row's push-time authority and classify its emission.
fn emission_source_for(
    seat: &GameplaySeat<SeatEffect>,
    starts: &[crate::native::seat_rows::SeatStartInput],
    row: &crate::native::seat_rows::SeatInteractDecoded,
) -> EmissionSource {
    match (row.lineage, row.mirror_owner) {
        (None, None) => EmissionSource::Root,
        (lineage, mirror) => {
            let pending = lineage.and_then(|id| pending_start_for(seat, starts, id));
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
                (Some(id), _, None) if unadmitted_authority(seat, id) => {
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
    }
}

impl SlotScript {
    /// One physical isolate batch is the custody unit: its generation and
    /// observed-walk stamp cannot be borrowed from a later producer tick.
    pub(super) fn consume_seat_batch(
        &mut self,
        batch: DecodedSeatBatch,
        observed_walk_outcome_seq: u64,
        machine_events: &[crate::native::seat_rows::SeatMachineEvent],
        nav: Option<&nav_planner::contract::NavLease>,
        incoming: &mut host::IncomingSeats,
    ) {
        if self.admit_seat_batch(&batch) {
            self.apply_seat_batch(
                batch,
                observed_walk_outcome_seq,
                machine_events,
                nav,
                incoming,
            );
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
        self.consume_seat_batch(
            batch,
            observed_walk_outcome_seq,
            machine_events,
            None,
            &mut host::IncomingSeats::default(),
        );
    }

    /// Preflight a batch before any of its rows reaches the seat. A
    /// malformed batch is dropped whole, and its rows are counted.
    pub(super) fn admit_seat_batch(&mut self, batch: &DecodedSeatBatch) -> bool {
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
    pub(super) fn apply_seat_batch(
        &mut self,
        mut batch: DecodedSeatBatch,
        observed_walk_outcome_seq: u64,
        machine_events: &[crate::native::seat_rows::SeatMachineEvent],
        nav: Option<&nav_planner::contract::NavLease>,
        incoming: &mut host::IncomingSeats,
    ) {
        let execution = self
            .seat_fence
            .current()
            .expect("an admitted batch has an execution fence");
        self.push_seat_rows(
            batch.reqs.drain(..),
            &batch.starts,
            observed_walk_outcome_seq,
        );
        let seat = self.seat.as_mut().expect("armed");
        seat.watermark(batch.consumed_terminal_seq);
        self.apply_seat_cancels(&batch);
        self.apply_seat_mirror_revokes(&batch);
        self.apply_seat_decisions(&mut batch, incoming);
        self.stop_cancelled_api_work();
        self.stop_cancelled_bank_work();
        self.apply_seat_starts(&mut batch, execution, nav, incoming);
        self.apply_seat_machine_events(machine_events);
        self.dispatch_seat_rows();
        self.settle_api_seat_terminals();
    }

    /// Apply the batch's cancels. A cancel of a carried pending start is
    /// part of that start, not a live-seat cancel.
    fn apply_seat_cancels(&mut self, batch: &DecodedSeatBatch) {
        let seat = self.seat.as_mut().expect("armed");
        for cancel in &batch.cancels {
            if !seat.live().iter().any(|entry| entry.id == cancel.of)
                && !seat.results().iter().any(|result| result.id == cancel.of)
                && batch.starts.iter().any(|start| start.id == cancel.of)
            {
                continue;
            }
            if let Err(error) = seat.cancel(cancel.of, cancel.reason) {
                self.pending_logs
                    .push(format!("seat cancel refused: {error:?}"));
            }
        }
    }

    fn apply_seat_mirror_revokes(&mut self, batch: &DecodedSeatBatch) {
        let seat = self.seat.as_mut().expect("armed");
        for revoke in &batch.mirror_revokes {
            if let Err(error) = seat.apply_mirror_revoke(revoke.owner, revoke.seq) {
                self.pending_logs
                    .push(format!("seat mirror revoke refused: {error:?}"));
            }
        }
    }

    fn apply_seat_decisions(
        &mut self,
        batch: &mut DecodedSeatBatch,
        incoming: &mut host::IncomingSeats,
    ) {
        use crate::native::seat::SeatDecisionStatus;
        let seat = self.seat.as_mut().expect("armed");
        for decision in &mut batch.decisions {
            match seat.decide_with_answer(
                decision.of,
                decision.sequence,
                std::mem::take(&mut decision.answer),
            ) {
                SeatDecisionStatus::Consumed => incoming.record(seat, decision.of),
                SeatDecisionStatus::Invalid => self.pending_logs.push(format!(
                    "seat decision did not match a live prompt: {} seq {}",
                    decision.of.get(),
                    decision.sequence.get()
                )),
                SeatDecisionStatus::Held | SeatDecisionStatus::Late => {}
            }
        }
    }

    /// Admit each carried start and dispatch its family request. A deferred
    /// admission stops the batch; the rest waits for the next frame.
    fn apply_seat_starts(
        &mut self,
        batch: &mut DecodedSeatBatch,
        execution: ExecutionId,
        nav: Option<&nav_planner::contract::NavLease>,
        incoming: &mut host::IncomingSeats,
    ) {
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
                .start_with_api_foreground(
                    stamp,
                    start.kind,
                    StartFlags {
                        cancelled,
                        api_foreground,
                    },
                ) {
                Ok(admission) => admission,
                Err(error) => {
                    self.pending_logs
                        .push(format!("seat start refused: {error:?}"));
                    break;
                }
            };
            match admission {
                Admission::Admitted => {
                    let typed = !matches!(start.args, SeatStartArgs::Empty);
                    self.dispatch_admitted_seat_start(&batch.cancels, start, nav);
                    if typed {
                        incoming.record(self.seat.as_ref().expect("armed"), start.id);
                    }
                }
                Admission::Deferred => break,
                Admission::Refused(_)
                | Admission::Cancelled
                | Admission::Duplicate
                | Admission::Stale => {}
            }
        }
    }

    /// One admitted start: a hook-throw cancel retires it, otherwise its
    /// family request starts.
    fn dispatch_admitted_seat_start(
        &mut self,
        cancels: &[crate::native::seat_rows::SeatCancelDecoded],
        start: &mut crate::native::seat_rows::SeatStartInput,
        nav: Option<&nav_planner::contract::NavLease>,
    ) {
        if has_hook_throw_cancel(cancels, start.id) {
            if let Err(error) = self.seat.as_mut().expect("armed").cancel(
                start.id,
                api::script_contract::CallbackCancelReason::HookThrew,
            ) {
                self.pending_logs
                    .push(format!("seat hook throw refused: {error:?}"));
            }
            return;
        }
        let args = std::mem::replace(&mut start.args, SeatStartArgs::Empty);
        self.dispatch_seat_start_args(start.id, args, nav);
    }

    fn dispatch_seat_start_args(
        &mut self,
        id: RequestId,
        args: SeatStartArgs,
        nav: Option<&nav_planner::contract::NavLease>,
    ) {
        match args {
            SeatStartArgs::Gather(settings) => {
                self.start_api_gather(id.get(), &Arc::new(settings));
            }
            SeatStartArgs::Combat(request) => {
                self.start_api_combat(id.get(), &Arc::new(request));
            }
            SeatStartArgs::CastNpc(request) => {
                self.start_api_cast_npc(id, request);
            }
            SeatStartArgs::QuestProgress { name, journal_only } => {
                self.start_api_progress(id.get(), &name, journal_only, nav.cloned());
            }
            SeatStartArgs::Bank(request) => self.start_bank(id, request),
            SeatStartArgs::Shop(request) => self.start_shop(id, request),
            SeatStartArgs::Acquire(request) => self.start_acquire(id, request),
            #[cfg(feature = "neural-combat")]
            SeatStartArgs::Neural(config) => self.start_api_neural(id.get(), config),
            SeatStartArgs::Empty => {}
        }
    }

    fn apply_seat_machine_events(
        &mut self,
        machine_events: &[crate::native::seat_rows::SeatMachineEvent],
    ) {
        for event in machine_events {
            use crate::native::seat_rows::SeatMachineEventKind as MachineEventKind;
            let seat = self.seat.as_mut().expect("armed");
            let result = match event.kind {
                MachineEventKind::Phase(phase) => seat.set_machine_phase(event.id, phase),
                MachineEventKind::Done => seat.complete(event.id, false),
                MachineEventKind::Failed => seat.complete(event.id, true),
                MachineEventKind::Aborted(reason) => seat.revoke(event.id, reason),
            };
            if let Err(error) = result {
                self.pending_logs
                    .push(format!("seat machine event refused: {error:?}"));
            }
        }
    }

    /// Pin each row's push-time authority and queue it in the seat. A row
    /// whose lineage names a start of `starts` that the seat has not
    /// admitted yet has conditional custody until that start is admitted.
    pub(super) fn push_seat_rows(
        &mut self,
        rows: impl Iterator<Item = crate::native::seat_rows::SeatInteractDecoded>,
        starts: &[crate::native::seat_rows::SeatStartInput],
        observed_walk_outcome_seq: u64,
    ) {
        use api::script_contract::EmissionClass;
        for row in rows {
            let source = {
                let seat = self.seat.as_ref().expect("armed");
                emission_source_for(seat, starts, &row)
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
}

fn has_hook_throw_cancel(
    cancels: &[crate::native::seat_rows::SeatCancelDecoded],
    id: RequestId,
) -> bool {
    cancels.iter().any(|cancel| {
        cancel.of == id && cancel.reason == api::script_contract::CallbackCancelReason::HookThrew
    })
}
