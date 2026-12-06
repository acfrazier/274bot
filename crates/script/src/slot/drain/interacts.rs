//! The interact drains and the restoration paths that put queued rows back.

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

    pub(super) fn drain_interacts_stamped(&mut self) -> Vec<crate::interact::QueuedInteract> {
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

    /// Put drained rows back: the isolate keeps their original stamps; the
    /// compiled path re-queues them ahead of anything compiled since.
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
}
