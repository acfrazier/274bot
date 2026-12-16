//! Per-slot login control: the slot arm the panel and the scripts drive, the
//! lifecycle it owns, login attempts and their retries, queue placement, and
//! the world each attempt logs in to.
//!
//! Submodules: `slot_arm` (the control arm and its live toggles), `session`
//! (scene and session events), `lifecycle` (the locked lifecycle state),
//! `attempt` (one handshake and its clean release), `retry` (retry plans and
//! waits), `world` (world choice and transfer waits), `login` (the client
//! session and its exit), `grant` (a granted permit's reservation), `queue`
//! (the login FIFO place), and `testing` (test seams).

use std::sync::Arc;
use std::time::Duration;

use crate::login_queue::LoginQueue;
use parking_lot::Mutex as QueueMutex;

mod attempt;
mod grant;
mod lifecycle;
mod login;
mod queue;
mod retry;
mod session;
mod slot_arm;
#[cfg(any(test, feature = "test-support"))]
mod testing;
mod world;

pub(crate) use grant::GrantedReservation;
pub(crate) use login::{
    capture_login_authorization, granted_permit_world_is_current, observe_client_session_exit,
    should_handshake, sync_profile_arm, terminal_login_refusal, tick_flags, SlotLogin,
};
pub(crate) use queue::{
    drop_queue_place, enqueue_queue_place, publish_queue_place, wait_for_permit, PermitWait,
    QueuePlaceRetirement,
};
pub(crate) use retry::{plan_login_retry, publish_login_latched_from_arm};
pub(crate) use session::SessionObservation;
pub use slot_arm::SlotArm;
pub(crate) use world::{
    configure_slot_world, refresh_slot_world_preference, transfer_countdown_message,
    wait_for_transfer_response,
};

/// Three independent unexpected exits inside ten minutes are unlikely to be
/// a transient network blip, but still bound an accidental reconnect storm.
/// The operator can always clear the guard with an explicit Log in.
pub const UNEXPECTED_LOGOUT_THRESHOLD: usize = 3;
pub const UNEXPECTED_LOGOUT_WINDOW: Duration = Duration::from_secs(10 * 60);

// World.ts:795-803 retries an unacknowledged player_logout every 15 s;
// LoginServer.ts:415-455 saves before releasing ownership. The 30 s host
// budget covers the initial post plus one 15 s retry, not two retries.
// WorldConfig.ts:108-109 and World.ts:177,2202-2212 reject the fifth device
// attempt with a refreshed 15 s idle TTL. The 5 s host probe cadence avoids
// bursts; normal queue admission still enforces four grants then 15 s idle.
pub(super) const CLEAN_RELEASE_BUDGET: Duration = Duration::from_secs(30);
pub(super) const CLEAN_RELEASE_CADENCE: Duration = Duration::from_secs(5);

/// Title frames a slot owner runs while it waits outside its client pump
/// (queue, retry backoff, transfer countdown). Each call runs the frame that
/// is due, if any, and returns how long the waiter may block before the
/// next one.
pub(super) type WaitFrames<'a> = dyn FnMut() -> Duration + 'a;

pub(super) type SharedLoginQueue = Arc<QueueMutex<LoginQueue>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginLatchReason {
    OperatorLogout,
    PersistedLogout,
    RepeatedUnexpectedLogouts { count: u8, window_seconds: u64 },
}

impl std::fmt::Display for LoginLatchReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OperatorLogout => f.write_str("operator logout"),
            Self::PersistedLogout => f.write_str("saved logged-out state"),
            Self::RepeatedUnexpectedLogouts {
                count,
                window_seconds,
            } => write!(
                f,
                "repeat guard: {count} unexpected logouts in {window_seconds}s"
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct UnexpectedLogoutRecord {
    pub(super) count: usize,
    pub(super) latched: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RelogParkReason {
    NoIntent,
    OperatorLogout,
    PersistedLogout,
    RepeatGuard,
    WorldError,
    ServerRefusal,
}

impl std::fmt::Display for RelogParkReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoIntent => "no_intent",
            Self::OperatorLogout => "operator_logout",
            Self::PersistedLogout => "persisted_logout",
            Self::RepeatGuard => "repeat_guard",
            Self::WorldError => "world_error",
            Self::ServerRefusal => "server_refusal",
        })
    }
}
