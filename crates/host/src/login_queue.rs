//! Login FIFO: one login handshake at a time, paced, and under Lost City's
//! **production** login rate limits.
//!
//! Source of truth (local engine checkout, usually `$ENGINE_DIR`):
//! - `src/util/WorldConfig.ts:108-109` — `rateLimitAddressLogin: 30` (the
//!   engine rejects after incrementing to `>= 30`, so only 29 are admitted),
//!   `rateLimitDeviceLogin: 5` (`NODE_RATELIMIT_*` can override)
//! - `src/engine/World.ts:176-177` — `loginAddressAttempts` TTL **60 s**,
//!   refreshed on each attempt (`:2134-2144`), `loginDeviceAttempts` TTL
//!   **15 s** (`:2202-2212`); both counters run **only** when
//!   `node.production` is true. Local default is `production: false`, so a
//!   loopback engine does not apply these at all.
//! - `src/engine/World.ts:120,384,809-957` — the world admits new players
//!   in `processLogins`, once per 600 ms tick, and answers them there
//!   (response 2).
//! - `src/server/tcp/TcpServer.ts:19,61-67` — the engine destroys a socket
//!   that has been silent for 30 s.
//!
//! The host stays under the production numbers (so flipping
//! `NODE_PRODUCTION` does not 16 us), and it does not burst: at most one
//! handshake is in flight, attempts start at least [`LOGIN_START_SPACING`]
//! apart, and each started handshake has a [`HANDSHAKE_HOLD`] deadline.
//! Expiry produces one cancellation effect after [`LEASE_SLACK`], but its
//! flight remains `Retiring` and blocks admission until actual return.

mod backoff;
mod queue;
mod rate;

pub use backoff::LoginBackoff;
pub use queue::{
    AdmitBlocker, LoginQueue, Permit, PollResult, QueuePos, HANDSHAKE_HOLD, LEASE_SLACK,
    LOGIN_START_SPACING,
};
