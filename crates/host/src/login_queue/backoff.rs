//! One slot's escalating retry delays after a failed or refused login.

use std::time::Duration;

/// First retry after a transport failure or a world-full refusal.
const RETRY_BASE: Duration = Duration::from_secs(5);
/// Longest retry delay: the engine's address login-attempt TTL
/// (`World.ts:176`, 60 s). After that much quiet the server has forgotten
/// this address's earlier attempts.
const RETRY_CAP: Duration = Duration::from_secs(60);

/// One slot's escalating retry delays. Reset after a successful login.
#[derive(Debug, Default)]
pub struct LoginBackoff {
    throttle_hits: u32,
    retry_hits: u32,
}

impl LoginBackoff {
    pub fn new() -> Self {
        Self::default()
    }

    /// Delay after a response-16 (too many login attempts) rejection:
    /// 20 s + 45 s per prior hit.
    pub fn throttle_delay(&mut self) -> Duration {
        let delay = self.next_throttle_delay();
        self.throttle_hits += 1;
        delay
    }

    /// What the next [`Self::throttle_delay`] returns, without counting a
    /// hit: the shared hold a response 16 publishes when its login returns.
    pub fn next_throttle_delay(&self) -> Duration {
        Duration::from_secs(20) + Duration::from_secs(45 * u64::from(self.throttle_hits))
    }

    /// Delay after a failed connection or a full world: 5, 10, 20, 40, then
    /// 60 s, each scaled by a jitter of 80–120 % taken from `entropy` and
    /// never above 60 s, so slots that failed together retry apart.
    pub fn retry_delay(&mut self, entropy: u32) -> Duration {
        let doublings = self.retry_hits.min(4);
        self.retry_hits = self.retry_hits.saturating_add(1);
        let nominal = (RETRY_BASE * (1 << doublings)).min(RETRY_CAP);
        let permille = 800 + u64::from(entropy) % 401;
        let jittered = Duration::from_millis(nominal.as_millis() as u64 * permille / 1000);
        jittered.min(RETRY_CAP)
    }

    pub fn reset(&mut self) {
        self.throttle_hits = 0;
        self.retry_hits = 0;
    }
}
