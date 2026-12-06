//! Hitmark onsets: which new Block or Damage marks one frame shows.
use super::{HITMARK_BLOCK, HITMARK_DAMAGE};
use api::snapshot::HitmarkView;

/// Shared stateful hitmark-onset consumer. It accepts only Block and Damage;
/// poison and unknown future hitmark kinds are consumed but never attributed.
#[derive(Debug, Clone, Copy)]
pub struct HitOnset {
    pub hit_seen: [i32; 4],
}

impl Default for HitOnset {
    fn default() -> Self {
        Self::new()
    }
}

impl HitOnset {
    pub const fn new() -> Self {
        Self { hit_seen: [-1; 4] }
    }

    pub fn observe(&mut self, hitmarks: &[HitmarkView; 4], loop_cycle: i32) -> HitOnsets {
        let mut events = HitOnsets::empty();
        for (slot, hitmark) in hitmarks.iter().enumerate() {
            let cycle = hitmark.cycle;
            if cycle <= loop_cycle || cycle == self.hit_seen[slot] {
                continue;
            }
            self.hit_seen[slot] = cycle;
            if matches!(hitmark.kind, HITMARK_BLOCK | HITMARK_DAMAGE) {
                events.push(slot as u8, hitmark.value, hitmark.kind);
            }
        }
        events
    }
}

#[derive(Debug, Clone, Copy)]
struct HitEvent {
    slot: u8,
    value: i32,
    kind: i32,
}

/// Owned, allocation-free iterator returned by [`HitOnset::observe`].
#[derive(Debug, Clone, Copy)]
pub struct HitOnsets {
    rows: [HitEvent; 4],
    len: u8,
    next: u8,
}

impl HitOnsets {
    const EMPTY_EVENT: HitEvent = HitEvent {
        slot: 0,
        value: 0,
        kind: -1,
    };

    const fn empty() -> Self {
        Self {
            rows: [Self::EMPTY_EVENT; 4],
            len: 0,
            next: 0,
        }
    }

    fn push(&mut self, slot: u8, value: i32, kind: i32) {
        let index = usize::from(self.len);
        self.rows[index] = HitEvent { slot, value, kind };
        self.len += 1;
    }
}

impl Iterator for HitOnsets {
    type Item = (usize, i32, i32);

    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.len {
            return None;
        }
        let event = self.rows[usize::from(self.next)];
        self.next += 1;
        Some((usize::from(event.slot), event.value, event.kind))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = usize::from(self.len - self.next);
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for HitOnsets {}
