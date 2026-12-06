//! Bounded observations of applied `PLAYER_INFO` packets, never frame or poll counts.
//!
//! A receive observation is the monotonic instant after a client drain. It is
//! not a socket timestamp for each packet. A batch loses intermediate state
//! coverage, not packet count. No wall interval implies a missing-tick count.

use std::time::{Duration, Instant};

use serde::Serialize;

const CLEAN_SAMPLES: usize = 11;

/// One drain's packet coverage and this session's receive measurements.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq)]
pub struct TickHealthReceipt {
    /// Client session identity, replaced on logout or a successful login.
    pub session: u64,
    /// Raw lifetime `PLAYER_INFO` generation at the end of this drain.
    pub packet_generation: u64,
    /// Actual server tick packets applied in this drain.
    pub packet_delta: u64,
    /// Intermediate packet states not separately observed in this drain.
    pub coalesced_observations: u64,
    /// Actual server tick packets observed since this session's watermark.
    pub server_ticks: u64,
    /// Milliseconds between nonempty receive observations, absent at a baseline.
    pub drain_gap_ms: Option<u64>,
    /// Previous completed service's scheduling delay, not receive latency.
    /// This has one service of lag. `None` means no capacity measurement.
    pub host_service_delay_ms: Option<u64>,
    /// Nonempty receive intervals, including batched intervals.
    pub interval_samples: u64,
    /// Packets covered by those intervals, excluding the first observation.
    pub sampled_game_ticks: u64,
    /// Sum of monotonic receive intervals in milliseconds.
    pub elapsed_ms: u64,
    /// Mean receive interval per packet. This is not a declared server cadence.
    pub mean_tick_ms: Option<f64>,
    /// Minimum interval divided by that interval's packet delta.
    pub minimum_tick_ms: Option<f64>,
    /// Maximum interval divided by that interval's packet delta.
    pub maximum_tick_ms: Option<f64>,
    /// Median of the first eleven clean, one-packet receive intervals.
    pub median_ms: Option<u64>,
    /// Number of retained clean intervals, bounded by eleven.
    pub clean_interval_samples: usize,
    /// Intermediate observations lost to batches in this session.
    pub total_coalesced_observations: u64,
    /// Session replacements since this observer started, excluding its first.
    pub session_resets: u64,
}

/// Fixed storage for one receipt and eleven clean receive intervals.
/// Observation and receipt reads allocate nothing. Serialization is caller work.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TickHealth {
    #[serde(flatten)]
    receipt: TickHealthReceipt,
    #[serde(skip)]
    last: Option<(u64, u64)>,
    #[serde(skip)]
    received_at: Option<Instant>,
    #[serde(skip)]
    elapsed: Duration,
    #[serde(skip)]
    clean_ms: [u64; CLEAN_SAMPLES],
}

/// Packet count after the prior generation, or after the new session watermark.
/// A raw counter reset must also change the session identity. A wrap need not.
pub fn packet_delta(
    previous_session: u64,
    previous_generation: u64,
    session: u64,
    generation: u64,
    session_start_generation: u64,
) -> u64 {
    generation.wrapping_sub(if previous_session == session {
        previous_generation
    } else {
        session_start_generation
    })
}

impl TickHealth {
    /// Record the receive interval since the previous drain, updating the gap,
    /// mean/min/max tick times and the clean-sample median.
    fn observe_receive_interval(&mut self, received_at: Instant, delta: u64) {
        let Some(previous_at) = self.received_at.replace(received_at) else {
            return;
        };
        let gap = received_at.saturating_duration_since(previous_at);
        let gap_ms = milliseconds(gap);
        let receipt = &mut self.receipt;
        receipt.drain_gap_ms = Some(gap_ms);
        self.elapsed = self.elapsed.saturating_add(gap);
        receipt.elapsed_ms = milliseconds(self.elapsed);
        receipt.interval_samples = receipt.interval_samples.saturating_add(1);
        receipt.sampled_game_ticks = receipt.sampled_game_ticks.saturating_add(delta);
        let per_packet = gap.as_secs_f64() * 1000.0 / delta as f64;
        receipt.mean_tick_ms =
            Some(self.elapsed.as_secs_f64() * 1000.0 / receipt.sampled_game_ticks as f64);
        receipt.minimum_tick_ms = Some(
            receipt
                .minimum_tick_ms
                .map_or(per_packet, |old| old.min(per_packet)),
        );
        receipt.maximum_tick_ms = Some(
            receipt
                .maximum_tick_ms
                .map_or(per_packet, |old| old.max(per_packet)),
        );
        if delta == 1 && receipt.clean_interval_samples < CLEAN_SAMPLES {
            self.clean_ms[receipt.clean_interval_samples] = gap_ms;
            receipt.clean_interval_samples += 1;
            if receipt.clean_interval_samples == CLEAN_SAMPLES {
                let mut sorted = self.clean_ms;
                sorted.sort_unstable();
                receipt.median_ms = Some(sorted[CLEAN_SAMPLES / 2]);
            }
        }
    }

    /// Observe one drain after packets were applied. Empty drains do not move
    /// the receive baseline. A new session clears all rate and coverage totals.
    pub fn observe(
        &mut self,
        session: u64,
        generation: u64,
        session_start_generation: u64,
        received_at: Instant,
        host_service_delay: Option<Duration>,
    ) -> TickHealthReceipt {
        let changed = self.last.is_some_and(|(prior, _)| prior != session);
        let delta = self.last.map_or_else(
            || generation.wrapping_sub(session_start_generation),
            |(prior_session, prior_generation)| {
                packet_delta(
                    prior_session,
                    prior_generation,
                    session,
                    generation,
                    session_start_generation,
                )
            },
        );
        if changed {
            let resets = self.receipt.session_resets.saturating_add(1);
            *self = Self::default();
            self.receipt.session_resets = resets;
        }
        self.last = Some((session, generation));
        {
            let receipt = &mut self.receipt;
            receipt.session = session;
            receipt.packet_generation = generation;
            receipt.packet_delta = delta;
            receipt.coalesced_observations = delta.saturating_sub(1);
            receipt.server_ticks = receipt.server_ticks.saturating_add(delta);
            receipt.total_coalesced_observations = receipt
                .total_coalesced_observations
                .saturating_add(receipt.coalesced_observations);
            receipt.drain_gap_ms = None;
            receipt.host_service_delay_ms = (!changed)
                .then_some(host_service_delay)
                .flatten()
                .map(milliseconds);
        }
        if delta == 0 {
            return self.receipt;
        }
        self.observe_receive_interval(received_at, delta);
        self.receipt
    }

    /// Latest drain aggregate. Retain it before the next drain if needed.
    pub fn receipt(&self) -> TickHealthReceipt {
        self.receipt
    }
}

fn milliseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
