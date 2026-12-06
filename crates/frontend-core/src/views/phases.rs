//! Lifecycle projection types: [`Phase`], [`QueuePlace`] and [`Light`].

use std::fmt::{self, Write as _};
use std::time::Instant;

use host::login_queue::AdmitBlocker;
use host_play::SlotStatus;

/// The [`Phase::label`] words, in discriminant order.
const PHASE_LABELS: [&str; 10] = [
    "offline",
    "preparing",
    "waiting",
    "queued",
    "logging in",
    "loading",
    "ready",
    "logged out",
    "login error",
    "failed",
];

/// Where a slot is in its lifecycle, from the host's published facts. One
/// derivation for both front ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Phase {
    /// No worker lifetime: not started yet, or its worker ended cleanly.
    #[default]
    Offline,
    /// Client asset startup.
    Preparing,
    /// Wants a login but holds no login-queue place (retry wait).
    Waiting,
    /// Holds a login-queue place ([`FleetRow::queue`]).
    Queued,
    /// Login handshake in flight.
    Connecting,
    /// Authenticated; the scene is still loading.
    Loading,
    /// Game-ready: scripts and walks may act.
    Ready,
    /// On the title screen without a login intent: an explicit Log out, or
    /// auto-login off (also when it was turned off while a failed login
    /// waited to retry: that error stays as the row's last error). Log in
    /// brings it back.
    LoggedOut,
    /// The last login attempt failed. The host retries it after its backoff
    /// while the slot still wants the login ([`FleetRow::retrying`]), or the
    /// error withdrew the login and holds it until the operator acts (a
    /// public world preference failure).
    LoginError,
    /// This worker lifetime ended (asset startup failure, exit or panic);
    /// only an explicit Log in recreates it.
    Failed,
}

impl Phase {
    /// Short label for tables and caps.
    pub const fn label(self) -> &'static str {
        PHASE_LABELS[self as usize]
    }

    /// A current (not historical) failure.
    pub const fn is_error(self) -> bool {
        matches!(self, Self::LoginError | Self::Failed)
    }
}

/// A login-queue place: `position` of `total`, 1-based, and at the head of
/// the login queue what keeps it from starting its login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuePlace {
    pub position: u32,
    pub total: u32,
    blocker: Option<AdmitBlocker>,
}

impl QueuePlace {
    /// A place with no admission reason (a start queue, or behind the head).
    pub const fn new(position: u32, total: u32) -> Self {
        Self {
            position,
            total,
            blocker: None,
        }
    }

    /// The place `status` publishes; `None` when it holds none (or the
    /// published pair is not a valid place).
    pub fn of(status: &SlotStatus) -> Option<Self> {
        let (position, total) = (status.queue_position, status.queue_total);
        (position >= 1 && total >= 1 && position <= total).then_some(Self {
            position: position as u32,
            total: total as u32,
            blocker: status.queue_blocker,
        })
    }

    /// Slots ahead of this one.
    pub fn ahead(self) -> u32 {
        self.position - 1
    }

    /// What keeps the login queue's head from starting its login.
    pub fn blocker(self) -> Option<AdmitBlocker> {
        self.blocker
    }

    /// The head's reason for waiting, with the time left when the host
    /// knows it: `another bot is logging in`, `login rate cooldown (29
    /// attempts), next try in 41 s`. Writes nothing and returns `false` when
    /// there is no such reason (behind the head, the bots ahead are it).
    pub fn write_wait(self, out: &mut String, now: Instant) -> bool {
        let Some(blocker) = self.blocker else {
            return false;
        };
        let _ = match blocker {
            AdmitBlocker::Handshake => write!(out, "another bot is logging in"),
            AdmitBlocker::Retiring => write!(out, "previous login is finishing"),
            AdmitBlocker::Spacing { .. } => write!(out, "pacing logins"),
            AdmitBlocker::AddressBudget {
                attempts,
                until: None,
            } => write!(
                out,
                "login rate cooldown ({attempts} attempts) after the current login"
            ),
            AdmitBlocker::AddressBudget { attempts, .. } => {
                write!(out, "login rate cooldown ({attempts} attempts)")
            }
            AdmitBlocker::DeviceBudget { .. } => write!(out, "device login limit"),
            AdmitBlocker::ServerHold { .. } => write!(out, "server: too many login attempts"),
        };
        if let Some(until) = blocker.until() {
            let left = until.saturating_duration_since(now).as_millis();
            let _ = write!(out, ", next try in {} s", left.div_ceil(1000));
        }
        true
    }
}

impl fmt::Display for QueuePlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} of {}", self.position, self.total)
    }
}

/// Compact state for a status dot: error, offline, busy or idle. Which
/// colour each is stays with the front end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    /// Not connected (offline, starting, queued, logging in, logged out).
    Grey,
    /// A current login error or failed worker lifetime.
    Red,
    /// Connected, no script running and no walk queued.
    Yellow,
    /// Connected with a running script or a queued walk.
    Green,
}
