//! Exact-ground Take settlement and per-run failed-key policy.
//!
//! [`TakeSettlement`] is the evidence-only settlement shared by snapshot
//! consumers; [`FailureLedger`] owns only temporary avoidance and terminal run
//! exclusions.

use api::quest_progress::EvidenceStamp;
use api::WorldTile;

/// Observed game ticks to avoid a key after a true failed attempt.
pub use crate::reach::AVOID_TICKS;
/// True failed attempts that permanently exclude a key for this run.
pub const MAX_KEY_FAILURES: u8 = 3;

/// Per-key disposition without allocating a diagnostic string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureStatus {
    /// The key is currently cooling down after this many failures.
    Avoided {
        /// Number of true failed attempts recorded for this key.
        failures: u8,
        /// First tick at which the key is eligible again, if representable.
        expires_at: Option<u64>,
    },
    /// The key has a nonterminal record but its cooldown has expired.
    Eligible {
        /// Number of true failed attempts recorded for this key.
        failures: u8,
    },
    /// The third true failure excluded this key for the rest of the run.
    Excluded {
        /// Number of true failed attempts recorded for this key.
        failures: u8,
    },
}

/// One sparse true-failure record for an exact ID/tile/plane key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureRecord {
    /// Failed object identity, including its tile and plane.
    pub key: GroundKey,
    /// Observed tick of the latest true failed attempt.
    pub last_failure_tick: u64,
    /// Number of true failed attempts, capped at [`MAX_KEY_FAILURES`].
    pub failures: u8,
    /// Whether this key is permanently excluded for this run.
    pub excluded: bool,
}

impl FailureRecord {
    fn expires_at(self) -> Option<u64> {
        self.last_failure_tick.checked_add(AVOID_TICKS)
    }

    fn is_avoided(self, tick: u64) -> bool {
        !self.excluded && tick.saturating_sub(self.last_failure_tick) < AVOID_TICKS
    }
}

/// Sparse failed-key ledger. It allocates storage only after a true failure.
///
/// Keep one ledger for a run and create a fresh one only when the caller starts
/// a new run. Lost races, refusals, and cancellations must not be recorded.
#[derive(Debug, Default)]
pub struct FailureLedger {
    records: Vec<FailureRecord>,
}

impl FailureLedger {
    /// Record one true failed-key outcome at its observed settlement tick.
    ///
    /// Returns the resulting status. A permanently excluded key is unchanged.
    pub fn record_failure(&mut self, key: GroundKey, tick: u64) -> FailureStatus {
        if let Some(record) = self.records.iter_mut().find(|record| record.key == key) {
            if record.excluded {
                return FailureStatus::Excluded {
                    failures: record.failures,
                };
            }
            record.failures = record.failures.saturating_add(1).min(MAX_KEY_FAILURES);
            record.last_failure_tick = tick;
            record.excluded = record.failures >= MAX_KEY_FAILURES;
            return if record.excluded {
                FailureStatus::Excluded {
                    failures: record.failures,
                }
            } else {
                FailureStatus::Avoided {
                    failures: record.failures,
                    expires_at: record.last_failure_tick.checked_add(AVOID_TICKS),
                }
            };
        }

        self.records.push(FailureRecord {
            key,
            failures: 1,
            last_failure_tick: tick,
            excluded: false,
        });
        FailureStatus::Avoided {
            failures: 1,
            expires_at: tick.checked_add(AVOID_TICKS),
        }
    }

    /// Whether a key may be selected at this observed tick.
    pub fn is_eligible(&self, key: GroundKey, tick: u64) -> bool {
        self.records
            .iter()
            .find(|record| record.key == key)
            .is_none_or(|record| !record.excluded && !record.is_avoided(tick))
    }

    /// Earliest future cooldown expiry, excluding terminal keys.
    pub fn next_expiry(&self, tick: u64) -> Option<u64> {
        self.records
            .iter()
            .filter(|record| record.is_avoided(tick))
            .filter_map(|record| record.expires_at())
            .filter(|expires_at| *expires_at > tick)
            .min()
    }

    /// Current sparse records, borrowed without allocation.
    pub fn records(&self) -> &[FailureRecord] {
        &self.records
    }

    /// Current reason/status for a key, if a true failure record exists.
    pub fn status(&self, key: GroundKey, tick: u64) -> Option<FailureStatus> {
        let record = self.records.iter().find(|record| record.key == key)?;
        Some(if record.excluded {
            FailureStatus::Excluded {
                failures: record.failures,
            }
        } else if record.is_avoided(tick) {
            FailureStatus::Avoided {
                failures: record.failures,
                expires_at: record.expires_at(),
            }
        } else {
            FailureStatus::Eligible {
                failures: record.failures,
            }
        })
    }

    /// Clear a successful key's nonterminal failure record.
    ///
    /// A terminal exclusion is retained for the rest of this run.
    pub fn record_success(&mut self, key: GroundKey) -> bool {
        let Some(index) = self.records.iter().position(|record| record.key == key) else {
            return false;
        };
        if self.records[index].excluded {
            return false;
        }
        self.records.swap_remove(index);
        true
    }
}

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
        if !evidence.meets(self.dispatch_stamp)
            || evidence.tick < self.last_tick
            || (evidence.tick == self.last_tick && evidence.sequence < self.last_sequence)
        {
            return None;
        }
        self.last_tick = evidence.tick;
        self.last_sequence = evidence.sequence;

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
