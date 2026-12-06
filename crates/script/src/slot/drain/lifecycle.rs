//! The lifecycle-fact drain: surface lifecycle facts plus the seat's queued
//! lifecycle rows (waits) collected by `dispatch_seat_rows`.

use super::*;

impl SlotScript {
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
