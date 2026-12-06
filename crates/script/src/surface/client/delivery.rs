//! Applies one native delivery to the seat client: it retires the rows the page
//! has settled, re-arms a reconnected wait and stores the awaited completion.

use super::observation::WalkObservation;
use super::{Awaited, SeatClient, SeatCompletion, StoredCompletion, WalkCompletion};
use crate::api_progress::ProgressPage;
use crate::interact::InteractReq;
use crate::native::request::NativeKind;
use crate::native::seat::{SeatEntry, SeatResult, SeatTerminal};
use crate::native::seat_rows::{SeatInteractDecoded, SeatPageInput};
use crate::native::snapshot_source::{NativeFactsInput, SnapshotInput};
use crate::native::walk_wait::{HostOutcome, Observation};
use crate::native::WalkCancelReason;
use api::identity::RequestId;
use std::num::NonZeroU64;

impl SeatClient {
    /// Copy the one matching terminal while the lent page is borrowed. A
    /// family Done/Failed cannot settle with a bare terminal: its typed page
    /// must match the token. Refused/Aborted do not require a family page.
    /// `release_floor` excludes results already seen before this SeatPage.
    pub fn accept_delivery(
        &mut self,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
        release_floor: u64,
        tick: bool,
    ) {
        if self.reconnect_held && !tick {
            return;
        }
        self.retire_seat_rows(native);
        if native.walk_outcome_seq > self.observed_walk_outcome_seq {
            self.observed_walk_outcome_seq = native.walk_outcome_seq;
        }
        self.observe_route_inspect(native);
        if self.reconnect_held {
            self.rearm_reconnected(input, native);
        }
        if self.stored.is_some() {
            return;
        }
        match self.awaiting {
            Some(Awaited::NextTick) if tick => {
                self.stored = Some(StoredCompletion {
                    value: SeatCompletion::NextTick,
                    terminal_seq: 0,
                });
            }
            Some(Awaited::Walk { id }) => self.settle_walk(input, native, id),
            Some(Awaited::Seat { id, kind }) => self.settle_seat(native, id, kind, release_floor),
            _ => {}
        }
    }

    /// Retire the start and cancel rows the page has settled, and advance the
    /// acknowledged and consumed terminal sequences.
    fn retire_seat_rows(&mut self, native: &NativeFactsInput<'_>) {
        let Some(page) = native.seat_page else {
            return;
        };
        let live = page.live();
        let results = page.results();
        self.starts
            .retain(|start| !has_live(live, start.id) && !has_result(results, start.id));
        self.cancels
            .retain(|cancel| !has_result(results, cancel.of));
        if self.sent_terminal_seq > self.acknowledged_terminal_seq
            && !results.iter().any(|row| row.seq <= self.sent_terminal_seq)
        {
            self.acknowledged_terminal_seq = self.sent_terminal_seq;
        }
        for row in results {
            self.consumed_terminal_seq = self.consumed_terminal_seq.max(row.seq);
        }
    }

    /// Keep the newest route-inspection identity by `(generation, sequence)`
    /// and queue its acknowledgement when it changed.
    fn observe_route_inspect(&mut self, native: &NativeFactsInput<'_>) {
        let mut best_inspect_gen = self.observed_inspect_generation;
        let mut best_inspect_seq = self.observed_inspect_seq;
        for term in [native.route_inspect.prev, native.route_inspect.latest] {
            if term.seq != 0
                && (term.generation > best_inspect_gen
                    || (term.generation == best_inspect_gen && term.seq > best_inspect_seq))
            {
                best_inspect_gen = term.generation;
                best_inspect_seq = term.seq;
            }
        }
        if (best_inspect_gen, best_inspect_seq)
            != (self.observed_inspect_generation, self.observed_inspect_seq)
        {
            self.observed_inspect_generation = best_inspect_gen;
            self.observed_inspect_seq = best_inspect_seq;
            self.pending_inspect_ack = Some((best_inspect_seq, best_inspect_gen));
        }
    }

    /// Re-arm the awaited wait after a reconnect, when no completion is stored yet.
    fn rearm_reconnected(&mut self, input: &SnapshotInput<'_>, native: &NativeFactsInput<'_>) {
        self.reconnect_held = false;
        if self.stored.is_some() {
            return;
        }
        match self.awaiting {
            Some(Awaited::Seat { .. }) => {
                if let Some(start) = &self.awaited_start {
                    self.starts.push(start.clone());
                }
                self.lifecycle.push(InteractReq::WaitEnqueued);
            }
            Some(Awaited::Walk { .. }) => self.rearm_walk(input, native),
            Some(Awaited::NextTick) => self.lifecycle.push(InteractReq::WaitEnqueued),
            None => {}
        }
    }

    /// Re-arm the pending walk under its host baseline, resending its request
    /// on the next tick when it was never sent.
    fn rearm_walk(&mut self, input: &SnapshotInput<'_>, native: &NativeFactsInput<'_>) {
        if let Some((token, key)) = self.walk.request() {
            self.walk.begin(
                NonZeroU64::new(token).expect("pending Walk has nonzero token"),
                key,
                HostOutcome {
                    seq: native.walk_outcome_seq,
                    ..HostOutcome::empty()
                },
            );
        }
        self.walk_generation = native.walk_outcome_generation;
        self.walk_intent_baseline = input.user_move_intent_seq;
        if self.rearm_walk_on_tick && self.reqs.is_empty() {
            if let Some(request) = &self.walk_request {
                self.reqs.push(SeatInteractDecoded {
                    lineage: None,
                    mirror_owner: None,
                    request: request.clone(),
                });
            }
        }
        self.rearm_walk_on_tick = false;
        self.lifecycle.push(InteractReq::WaitEnqueued);
    }

    /// Observe the awaited walk and store its completion once it settles.
    fn settle_walk(
        &mut self,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
        id: RequestId,
    ) {
        let observation = WalkObservation {
            input,
            native,
            token: id,
            intent_baseline: self.walk_intent_baseline,
            manual_takeover_seq: self.manual_takeover_seq,
        };
        let outcome = observation.outcome();
        self.walk.observe_outcome(outcome);
        if !self.walk.poll(id.get(), &observation) {
            return;
        }
        let key = self.walk.request().expect("pending Walk owns its key").1;
        let matched = outcome.seq != 0 && outcome.request_id == id.get();
        self.stored = Some(StoredCompletion {
            value: SeatCompletion::Walk(WalkCompletion {
                id,
                generation: if matched {
                    outcome.generation
                } else {
                    self.walk_generation
                },
                sequence: if matched { outcome.seq } else { 0 },
                failed: !self.walk.value(id.get()),
                x: key.tile.x,
                z: key.tile.z,
                level: key.tile.level,
                radius: key.radius,
                blocked: self.walk.blocked(id.get()),
                no_path: self.walk.no_path(id.get()),
                allow_teleports: key.allow_teleports.unwrap_or(false),
                cancel_reason: if observation.cancelled() {
                    WalkCancelReason::UserInput
                } else {
                    WalkCancelReason::None
                },
            }),
            terminal_seq: 0,
        });
    }

    /// Store the awaited seat completion once its terminal row shows on the page.
    fn settle_seat(
        &mut self,
        native: &NativeFactsInput<'_>,
        id: RequestId,
        kind: NativeKind,
        release_floor: u64,
    ) {
        let Some(page) = native.seat_page else {
            return;
        };
        let Some(result) = page
            .results()
            .iter()
            .find(|result| result.id == id && result.seq > release_floor)
        else {
            return;
        };
        if let Some(value) = seat_value(native, page, *result, id, kind) {
            self.stored = Some(StoredCompletion {
                value,
                terminal_seq: result.seq,
            });
        }
    }
}

fn has_live(live: &[SeatEntry], id: RequestId) -> bool {
    live.iter().any(|row| row.id == id)
}

fn has_result(results: &[SeatResult], id: RequestId) -> bool {
    results.iter().any(|row| row.id == id)
}

/// The family value for a terminal of `kind`, or the bare terminal when the
/// family page does not carry one.
fn seat_value(
    native: &NativeFactsInput<'_>,
    seat_page: SeatPageInput<'_>,
    result: SeatResult,
    id: RequestId,
    kind: NativeKind,
) -> Option<SeatCompletion> {
    match (kind, result.outcome) {
        (NativeKind::Gather, SeatTerminal::Done | SeatTerminal::Failed) => native
            .api_gather_outcome
            .filter(|end| end.token() == id.get())
            .cloned()
            .map(SeatCompletion::Gather),
        (NativeKind::Combat, SeatTerminal::Done | SeatTerminal::Failed) => native
            .api_combat_outcome
            .filter(|end| end.token() == id.get())
            .cloned()
            .map(SeatCompletion::Combat),
        (NativeKind::QuestProgress, SeatTerminal::Done | SeatTerminal::Failed) => native
            .api_progress
            .filter(|page| {
                page.token() == id.get() && !matches!(page, ProgressPage::Reading { .. })
            })
            .cloned()
            .map(SeatCompletion::Progress),
        (NativeKind::QuestProgress, SeatTerminal::Refused(_)) => native
            .api_progress
            .filter(|page| page.token() == id.get() && matches!(page, ProgressPage::Refused { .. }))
            .cloned()
            .map(SeatCompletion::Progress)
            .or_else(|| Some(terminal_completion(seat_page, result, id))),
        _ => Some(terminal_completion(seat_page, result, id)),
    }
}

fn terminal_completion(
    seat_page: SeatPageInput<'_>,
    result: SeatResult,
    id: RequestId,
) -> SeatCompletion {
    SeatCompletion::Terminal {
        result,
        value: seat_page
            .result_values()
            .iter()
            .find(|value| value.id == id)
            .map(|value| value.value.to_vec()),
    }
}
