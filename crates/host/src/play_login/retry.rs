//! Login retry: the backoff a failed attempt waits out, the plan that picks
//! the next attempt's world, and the waits that run the title frames meanwhile.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::login_queue::LoginBackoff;
use api::lifecycle::IntentCommand;
use client_adapter::client_types::LoginError;

use super::world::{WorldChoice, WorldEndpoint, WorldFullReceipt};
use crate::{lock_statuses, public_worlds, SlotStatus};

#[cfg(test)]
use super::lifecycle::RetryRaceGate;
use super::*;
/// Delay before the next attempt after a failed login. A failed connection
/// and a full world back off with the slot's escalating, jittered delay
/// (`entropy` picks the jitter); response 16 escalates on its own schedule
/// and waits out the same delay [`server_hold`] published to its siblings.
pub(crate) fn login_retry_wait(
    backoff: &mut LoginBackoff,
    error: &LoginError,
    entropy: u32,
) -> Duration {
    match error.code {
        1 => Duration::from_secs(2),
        16 => backoff.throttle_delay(),
        5 => Duration::from_secs(60),
        7 => backoff.retry_delay(entropy),
        _ if error.transport.is_some() => backoff.retry_delay(entropy),
        _ => Duration::from_secs(5),
    }
}

/// What a slot does after a failed login (response 21 is consumed by the
/// transfer countdown before this).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RetryPlan<'a> {
    /// Configure the round's next world before the next attempt.
    pub(crate) switch_world: bool,
    /// Wait before re-entering the login queue; `None` re-enters at once.
    pub(crate) wait: Option<Duration>,
    /// Present for response 7.
    pub(crate) world_full: Option<WorldFullReceipt<'a>>,
}

/// Plan the retry after `error`. `round` and `worlds` are the slot's public
/// world rotation (absent for a local profile, whose endpoint is `local`).
/// An Auto profile moves on to the next world at once and waits only after a
/// full round; a pinned or local profile keeps its endpoint and waits.
pub(crate) fn plan_login_retry<'a>(
    error: &LoginError,
    public: Option<(
        &mut public_worlds::WorldRound,
        &'a public_worlds::PublicWorlds,
    )>,
    local: (&'a str, u16),
    backoff: &mut LoginBackoff,
    entropy: u32,
) -> RetryPlan<'a> {
    let endpoint = |world: &'a public_worlds::PublicWorld| WorldEndpoint {
        world: Some(world.number),
        host: &world.host,
        port: world.port,
    };
    let (step, choice, refused, next) = match public {
        Some((round, worlds)) => {
            let refused = endpoint(&worlds.worlds[round.index]);
            let choice = if round.preference().is_some() {
                WorldChoice::Pinned
            } else {
                WorldChoice::Auto
            };
            let step = round.on_login_error(error.code, worlds.worlds.len());
            (step, choice, refused, endpoint(&worlds.worlds[round.index]))
        }
        None => {
            let local = WorldEndpoint {
                world: None,
                host: local.0,
                port: local.1,
            };
            (
                public_worlds::WorldErrorStep::Stay,
                WorldChoice::Local,
                local,
                local,
            )
        }
    };
    let switch_world = step != public_worlds::WorldErrorStep::Stay;
    let wait = (step != public_worlds::WorldErrorStep::SwitchNow)
        .then(|| login_retry_wait(backoff, error, entropy));
    RetryPlan {
        switch_world,
        wait,
        world_full: (error.code == 7).then_some(WorldFullReceipt {
            refused,
            choice,
            round_full: step == public_worlds::WorldErrorStep::SwitchAfterWait,
            next,
            retry_in: wait,
        }),
    }
}

/// Publish the current login latch and its reason onto the slot's status row.
/// A latch supersedes queue and retry activity until explicit Log in.
pub(crate) fn publish_login_latched(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    reason: Option<LoginLatchReason>,
) {
    if let Some(s) = lock_statuses(statuses)
        .iter_mut()
        .find(|s| s.username == name)
    {
        s.login_latched = reason.is_some();
        s.login_latch_reason = reason;
        if reason.is_some() {
            s.error = None;
            s.login_refusal = None;
            s.login_started = None;
            s.queue_position = -1;
            s.queue_total = -1;
            s.queue_blocker = None;
            s.startup_progress_percent = None;
            s.startup_progress_message.clear();
        }
    }
}

pub(crate) fn publish_login_latched_from_arm(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    arm: &SlotArm,
) {
    publish_login_latched(statuses, name, arm.login_latch_reason());
}

impl SlotArm {
    #[cfg(test)]
    pub(crate) fn wait_at_retry_race_gate(gate: &parking_lot::Mutex<Option<RetryRaceGate>>) {
        let taken = gate.lock().take();
        if let Some((entered, release)) = taken {
            entered.send(()).unwrap();
            release.recv().unwrap();
        }
    }

    pub(crate) fn wait_for_retry(
        &self,
        timeout: Duration,
        attempt: Option<(IntentCommand, u64)>,
        frames: &mut WaitFrames<'_>,
    ) -> bool {
        #[cfg(test)]
        {
            *self.retry_wait_timeout.lock() = Some(timeout);
        }
        self.wait_for_retry_inner(timeout, true, attempt, frames)
    }

    pub(crate) fn wait_for_transfer(&self, timeout: Duration, frames: &mut WaitFrames<'_>) -> bool {
        self.wait_for_retry_inner(timeout, false, None, frames)
    }

    pub(crate) fn wait_for_retry_inner(
        &self,
        timeout: Duration,
        interrupt_on_world_change: bool,
        attempt: Option<(IntentCommand, u64)>,
        frames: &mut WaitFrames<'_>,
    ) -> bool {
        let mut lifecycle = self.lifecycle.lock();
        let initial = lifecycle.mailbox.snapshot();
        let world_generation = attempt.map_or(initial.world_generation(), |(_, world)| world);
        let cancellation = attempt.map_or(initial.cancellation(), |(command, _)| {
            command.cancellation()
        });
        let deadline = Instant::now() + timeout;
        loop {
            let next_frame = parking_lot::MutexGuard::unlocked(&mut lifecycle, &mut *frames);
            let snapshot = lifecycle.mailbox.snapshot();
            if self.stop.load(Ordering::Acquire) || !snapshot.login_wanted() {
                return false;
            }
            if interrupt_on_world_change
                && (snapshot.world_generation() != world_generation
                    || snapshot.cancellation() != cancellation)
            {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            #[cfg(test)]
            Self::wait_at_retry_race_gate(&self.retry_wait_gate);
            self.retry_wake
                .wait_for(&mut lifecycle, left.min(next_frame));
        }
    }
}
