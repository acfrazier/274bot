//! Sparse per-run failed-key policy for exact ground Takes.
//!
//! The shared evidence-only settlement lives in [`api::ground_take`].
//! This ledger owns only temporary avoidance and terminal run exclusions.

use api::ground_take::GroundKey;

/// Observed game ticks to avoid a key after a true failed attempt.
pub use crate::quester::families::reach::AVOID_TICKS;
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
