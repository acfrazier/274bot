//! Per-bot inspection ledger: pending slots, publication and acknowledgements.

use crate::script_runtime::route_inspect::capture::InspectCapture;
use crate::script_runtime::route_inspect::job::InspectJob;
use crate::script_runtime::route_inspect::submission::InspectSubmission;
use crate::script_runtime::route_inspect::terminal::InspectTerminal;
use crate::script_runtime::route_inspect::{InspectTicketRef, InspectWorkFamily, CAPACITY};
use nav_planner::world::NavWorld;
use script::work_admission::cancellation::WorkCancellation;
use std::sync::{Arc, Weak};

pub(super) struct PendingInspect {
    // Taken only during submission, then restored on refusal. Keeping the
    // allocation across Full retries avoids allocating on every slot turn.
    pub(in crate::script_runtime::route_inspect) job: Option<InspectJob>,
    pub(in crate::script_runtime::route_inspect) submission: InspectSubmission,
}

impl PendingInspect {
    pub(in crate::script_runtime::route_inspect) fn capture_ref(&self) -> &InspectCapture {
        self.job
            .as_ref()
            .expect("pending inspection retains its unsubmitted job")
            .capture_ref()
    }
}

#[derive(Default)]
pub(crate) struct InspectNav {
    pub generation: u64,
    pub(in crate::script_runtime::route_inspect) active_ticket: Option<InspectTicketRef>,
    pub(in crate::script_runtime::route_inspect) cancellation:
        Option<WorkCancellation<InspectWorkFamily>>,
    pub active_world: Option<Weak<NavWorld>>,
    pub active_generation: Option<u64>,
    pub polling: bool,
    pub submitting: bool,
    pub submitting_id: u64,
    // The phase union and preflights belong to a request, not every idle bot.
    pub(in crate::script_runtime::route_inspect) pending: Option<Box<PendingInspect>>,
    pub running_id: u64,
    pub pending_id: u64,
    pub accepted_id: u64,
    pub replaced_id: u64,
    pub replaced_prev_id: u64,
    pub refused: [u64; 3],
    pub latest: Option<InspectTerminal>,
    pub prev: Option<InspectTerminal>,
    pub held: Option<InspectTerminal>,
    pub observed_seq: u64,
    pub executing: bool,
    pub live_world: Option<Arc<NavWorld>>,
    pub(in crate::script_runtime::route_inspect) next_revision: u64,
}

impl InspectNav {
    pub(in crate::script_runtime::route_inspect) fn next_revision(
        &mut self,
    ) -> Option<api::work::InputRevision> {
        let revision = api::work::InputRevision::new(self.next_revision);
        self.next_revision = self.next_revision.checked_add(1)?;
        Some(revision)
    }
}
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Clone, Default)]
pub(crate) struct PostedInspect {
    pub(in crate::script_runtime) latest: Option<InspectTerminal>,
    pub(in crate::script_runtime) prev: Option<InspectTerminal>,
    pub(in crate::script_runtime) running_id: u64,
    pub(in crate::script_runtime) pending_id: u64,
    pub(in crate::script_runtime) accepted_id: u64,
    pub(in crate::script_runtime) replaced_id: u64,
    pub(in crate::script_runtime) replaced_prev_id: u64,
    pub(in crate::script_runtime) refused_id: u64,
    pub(in crate::script_runtime) refused_id_2: u64,
    pub(in crate::script_runtime) refused_id_3: u64,
    pub(in crate::script_runtime) unobserved: u64,
}

impl InspectNav {
    /// Read-only copy of the slot inspect generation and, when present, the
    /// already-published latest terminal. Callers invoke this only for the
    /// active inspect case. `reset_inspect` bumps generation and clears
    /// terminals; a missing terminal must not be treated as generation 0.
    pub(crate) fn published_core_facts(&self) -> crate::catalog_core::RouteInspectPublished {
        match self.latest.as_ref() {
            Some(latest) => crate::catalog_core::RouteInspectPublished {
                live_generation: self.generation,
                has_terminal: true,
                seq: latest.seq,
                generation: latest.generation,
                request_id: latest.request_id,
                ok: latest.ok,
                reason: latest.reason.as_str().to_owned(),
                hop_loc_names: latest
                    .hops
                    .iter()
                    .map(|hop| hop.loc_name.to_owned())
                    .collect(),
            },
            None => crate::catalog_core::RouteInspectPublished {
                live_generation: self.generation,
                has_terminal: false,
                ..Default::default()
            },
        }
    }

    pub(in crate::script_runtime::route_inspect) fn next_seq(&self) -> u64 {
        let cur = self.latest.as_ref().map(|t| t.seq).unwrap_or(0);
        if cur == u64::MAX {
            1
        } else {
            cur + 1
        }
    }

    pub(in crate::script_runtime::route_inspect) fn note_replaced(&mut self, id: u64) {
        if id == 0 {
            return;
        }
        self.replaced_prev_id = self.replaced_id;
        self.replaced_id = id;
    }

    pub(in crate::script_runtime::route_inspect) fn slot_unobserved(
        term: Option<&InspectTerminal>,
        observed_seq: u64,
    ) -> bool {
        term.is_some_and(|t| t.seq > observed_seq)
    }

    pub(in crate::script_runtime::route_inspect) fn unobserved_count(&self) -> usize {
        usize::from(Self::slot_unobserved(
            self.latest.as_ref(),
            self.observed_seq,
        )) + usize::from(Self::slot_unobserved(self.prev.as_ref(), self.observed_seq))
            + usize::from(self.held.is_some())
    }

    /// Count only unobserved retention plus the jobs that will still
    /// produce a terminal. Observed ring history is not capacity.
    pub(in crate::script_runtime::route_inspect) fn can_admit(
        &self,
        replacing_pending: bool,
    ) -> bool {
        let reserved = usize::from(self.executing) + usize::from(replacing_pending) + 1;
        self.unobserved_count() + reserved <= CAPACITY
    }

    pub(in crate::script_runtime::route_inspect) fn is_duplicate(&self, request_id: u64) -> bool {
        request_id != 0
            && (self.running_id == request_id
                || self.submitting_id == request_id
                || self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.capture_ref().request_id == request_id))
    }

    pub(in crate::script_runtime::route_inspect) fn note_refused(&mut self, id: u64) {
        if id == 0 || self.refused.contains(&id) {
            return;
        }
        if let Some(slot) = self.refused.iter_mut().find(|slot| **slot == 0) {
            *slot = id;
            return;
        }
        self.refused[0] = self.refused[1];
        self.refused[1] = self.refused[2];
        self.refused[2] = id;
    }

    /// Registered token that cannot reserve storage: identity-only refuse.
    /// Does not overwrite unobserved ring/held terminals. Snapshot-only 0
    /// has no waiter and leaves the previous published latest in place.
    pub(in crate::script_runtime::route_inspect) fn refuse_unreserved(&mut self, request_id: u64) {
        self.note_refused(request_id);
    }

    pub(in crate::script_runtime::route_inspect) fn max_ackable_seq(&self) -> u64 {
        self.latest
            .as_ref()
            .map(|t| t.seq)
            .unwrap_or(0)
            .max(self.prev.as_ref().map(|t| t.seq).unwrap_or(0))
    }

    pub(in crate::script_runtime::route_inspect) fn publish(&mut self, mut term: InspectTerminal) {
        if term.seq == 0 {
            term.seq = self.next_seq();
        }
        if self.latest.is_none() {
            self.latest = Some(term);
            return;
        }
        if self.prev.is_none() {
            self.prev = self.latest.take();
            self.latest = Some(term);
            return;
        }
        if !self.can_wrap() {
            assert!(
                self.held.is_none(),
                "inspect publish overflow: accepted terminal with wrap blocked and held occupied"
            );
            self.held = Some(term);
            return;
        }
        self.prev = self.latest.take();
        self.latest = Some(term);
    }

    pub(in crate::script_runtime::route_inspect) fn can_wrap(&self) -> bool {
        let Some(prev) = self.prev.as_ref() else {
            return true;
        };
        self.observed_seq >= prev.seq
    }

    pub(in crate::script_runtime) fn apply_ack(&mut self, seq: u64, generation: u64) {
        if generation != self.generation || seq == 0 {
            return;
        }
        if seq > self.max_ackable_seq() {
            return;
        }
        if seq > self.observed_seq {
            self.observed_seq = seq;
        }
        if self.held.is_some() && self.can_wrap() {
            if let Some(held) = self.held.take() {
                self.publish(held);
            }
        }
    }

    #[cfg(feature = "js")]
    pub(in crate::script_runtime) fn posted(&self) -> PostedInspect {
        PostedInspect {
            latest: self.latest.clone(),
            prev: self.prev.clone(),
            running_id: self.running_id,
            pending_id: self.pending_id,
            accepted_id: self.accepted_id,
            replaced_id: self.replaced_id,
            replaced_prev_id: self.replaced_prev_id,
            refused_id: self.refused[0],
            refused_id_2: self.refused[1],
            refused_id_3: self.refused[2],
            unobserved: self.unobserved_count() as u64,
        }
    }

    pub(in crate::script_runtime) fn clear_published(&mut self) {
        self.latest = None;
        self.prev = None;
        self.held = None;
        self.running_id = 0;
        self.pending_id = 0;
        self.accepted_id = 0;
        self.replaced_id = 0;
        self.replaced_prev_id = 0;
        self.refused = [0; 3];
        self.observed_seq = 0;
    }
}
