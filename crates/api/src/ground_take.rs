//! Pure exact-ground Take settlement shared by snapshot consumers.
//!
//! Capture pack and identical-row baselines when queuing a Take, then start
//! settlement with its actual dispatch receipt. This core owns no wall clock,
//! scene copy, action emission, or per-run failure policy.

use crate::quest_progress::EvidenceStamp;
use crate::WorldTile;

/// Exact item identity at one world tile, including the plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GroundKey {
    /// The exact object/item ID selected for Take.
    pub id: i32,
    /// Absolute tile and plane of the selected ground row.
    pub tile: WorldTile,
}

/// A typed refusal reported by the ground-pickup content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundRefusal {
    /// The inventory has no free capacity for the item.
    Capacity,
    /// This item cannot be picked up because a copy is already owned.
    AlreadyOwned {
        /// The item ID whose duplicate pickup was refused.
        id: i32,
    },
}

/// The settled result of one exact-ground Take attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeOutcome {
    /// The exact-ID pack count increased by this many units.
    Picked {
        /// Confirmed increase in the exact-ID inventory count.
        units: i32,
    },
    /// The bound row was taken elsewhere or otherwise disappeared.
    LostRace,
    /// The attempt reached its observed-tick bound with the row still present.
    FailedKey,
    /// The attempt was invalidated or its settlement evidence was unavailable.
    Cancelled,
}

/// Number of later observed player-info edges allowed after dispatch.
pub const SETTLEMENT_TICKS: u64 = 4;

/// Evidence-only state for one dispatched exact-ground Take.
///
/// The pack and row baselines are captured at queue emission. `dispatch_stamp`
/// must come from the receipt for the actual Take dispatch: no deadline runs
/// while the request is merely queued. Evaluation is allocation-free. A
/// returned outcome is consumed exactly once; later evaluations return
/// `None`.
#[derive(Debug)]
pub struct TakeSettlement {
    key: GroundKey,
    pack_baseline: i32,
    last_rows: usize,
    dispatch_stamp: EvidenceStamp,
    last_tick: u64,
    last_sequence: u64,
    first_zero_rows_tick: Option<u64>,
    row_decrease_observed: bool,
    settled: bool,
}

impl TakeSettlement {
    /// Start settlement from emission-time baselines and the actual dispatch.
    pub const fn new(
        key: GroundKey,
        pack_baseline: i32,
        identical_rows: usize,
        dispatch_stamp: EvidenceStamp,
    ) -> Self {
        Self {
            key,
            pack_baseline,
            last_rows: identical_rows,
            dispatch_stamp,
            last_tick: dispatch_stamp.tick,
            last_sequence: dispatch_stamp.sequence,
            first_zero_rows_tick: None,
            row_decrease_observed: false,
            settled: false,
        }
    }

    /// Exact object identity for this attempt.
    pub const fn key(&self) -> GroundKey {
        self.key
    }

    /// Actual dispatch receipt stamp, not the queued-emission tick.
    pub const fn dispatch_stamp(&self) -> EvidenceStamp {
        self.dispatch_stamp
    }

    /// Whether any valid observed row count decreased during this attempt.
    pub const fn row_decrease_observed(&self) -> bool {
        self.row_decrease_observed
    }

    /// Evaluate currently observed evidence, returning a terminal outcome once.
    ///
    /// `ready_scene` must be false when the scene is invalid or rebuilding.
    /// Missing counts are unknown, never zero. A positive pack delta takes
    /// precedence over every row observation. Only `EvidenceStamp::tick`
    /// advances the four-edge bound; repeated polls and wall time do not.
    pub fn evaluate(
        &mut self,
        evidence: EvidenceStamp,
        ready_scene: bool,
        pack_count: Option<i32>,
        identical_rows: Option<usize>,
    ) -> Option<TakeOutcome> {
        if self.settled {
            return None;
        }
        if !ready_scene || evidence.run != self.dispatch_stamp.run {
            return self.finish(TakeOutcome::Cancelled);
        }
        // Ignore pre-dispatch or out-of-order evidence. A same-tick snapshot
        // after the dispatch sequence is valid for an immediate floor pickup.
        if !evidence.meets(self.dispatch_stamp)
            || evidence.tick < self.last_tick
            || (evidence.tick == self.last_tick && evidence.sequence < self.last_sequence)
        {
            return None;
        }
        self.last_tick = evidence.tick;
        self.last_sequence = evidence.sequence;

        // OBJ_TAKEITEM updates inventory before removing the object. This must
        // precede row-loss handling, including on the final fence edge.
        if let Some(pack_count) = pack_count.filter(|count| *count > self.pack_baseline) {
            return self.finish(TakeOutcome::Picked {
                units: pack_count.saturating_sub(self.pack_baseline),
            });
        }

        if let Some(rows) = identical_rows {
            self.note_rows(rows, evidence.tick);
        }

        let pack_unchanged = pack_count == Some(self.pack_baseline);
        if pack_unchanged
            && self
                .first_zero_rows_tick
                .is_some_and(|zero_tick| evidence.tick > zero_tick)
        {
            return self.finish(TakeOutcome::LostRace);
        }

        let ticks_after_dispatch = evidence.tick.saturating_sub(self.dispatch_stamp.tick);
        if ticks_after_dispatch < SETTLEMENT_TICKS {
            None
        } else {
            // The fourth later edge is the final inventory fence. At that point an
            // observed decrease is a penalty-free race; an unchanged positive row
            // is a true failed key. Missing or changed evidence cancels neutrally.
            self.final_outcome(pack_count, identical_rows)
        }
    }

    /// Record an observed identical-row count and its first zero crossing.
    fn note_rows(&mut self, rows: usize, tick: u64) {
        let decreased = rows < self.last_rows;
        self.last_rows = rows;
        if decreased {
            self.row_decrease_observed = true;
        }
        if decreased && rows == 0 && self.first_zero_rows_tick.is_none() {
            self.first_zero_rows_tick = Some(tick);
        }
    }

    /// The terminal outcome at the final inventory fence: a penalty-free race
    /// on an observed decrease, a true failed key on an unchanged positive row,
    /// and a neutral cancel otherwise.
    fn final_outcome(
        &mut self,
        pack_count: Option<i32>,
        identical_rows: Option<usize>,
    ) -> Option<TakeOutcome> {
        match (pack_count, identical_rows) {
            (Some(pack), Some(rows)) if pack == self.pack_baseline => {
                if self.row_decrease_observed {
                    self.finish(TakeOutcome::LostRace)
                } else if rows > 0 {
                    self.finish(TakeOutcome::FailedKey)
                } else {
                    self.finish(TakeOutcome::Cancelled)
                }
            }
            _ => self.finish(TakeOutcome::Cancelled),
        }
    }

    fn finish(&mut self, outcome: TakeOutcome) -> Option<TakeOutcome> {
        self.settled = true;
        Some(outcome)
    }
}
