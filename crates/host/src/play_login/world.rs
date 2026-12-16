//! World choice for a slot's login: the endpoint it dials, the full-world
//! receipt, and the countdown shown while a transfer waits.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use client_adapter::client_types::LoginError;
use client_adapter::Client;

use crate::{clear_startup_progress, lock_statuses, public_worlds, Play, SlotStatus, StartupPhase};

use super::*;
impl Play {
    /// CLI-only preference for accounts whose stored world is auto.
    pub fn set_auto_world(&mut self, number: u16) -> Result<(), String> {
        let worlds = self
            .connection
            .profile()
            .and_then(|p| p.public_worlds())
            .ok_or("--world requires a public WSS server profile")?;
        if worlds.by_number(number).is_none() {
            return Err(format!(
                "world {number} is not in the configured public worlds"
            ));
        }
        self.auto_world = Some(number);
        Ok(())
    }
}

pub(crate) fn transfer_countdown_message(remaining: u64) -> String {
    format!("Your profile will be transferred in: {remaining} seconds")
}

pub(crate) fn publish_transfer_countdown(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    remaining: u64,
) {
    let mut all = lock_statuses(statuses);
    if let Some(s) = all.iter_mut().find(|s| s.username == name) {
        s.startup_phase = StartupPhase::Connecting;
        s.startup_phase_started = Instant::now();
        s.error = None;
        s.startup_progress_percent = None;
        s.startup_progress_message = transfer_countdown_message(remaining);
    }
}

/// Handle a typed response-21 cooldown before generic world/error policy.
/// `Some` means the response was consumed and the caller must retry the same
/// endpoint; `None` leaves non-21 or malformed errors to normal handling.
pub(crate) fn wait_for_transfer_response(
    error: &LoginError,
    arm: &SlotArm,
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    countdown: &Cell<Option<u64>>,
    frames: &mut WaitFrames<'_>,
) -> Option<bool> {
    if error.code != 21 {
        return None;
    }
    let delay = error.retry_after?;
    let mut remaining = delay.as_secs();
    loop {
        countdown.set(Some(remaining));
        publish_transfer_countdown(statuses, name, remaining);
        if !arm.wait_for_transfer(Duration::from_secs(1), frames) {
            clear_startup_progress(statuses, name);
            return Some(false);
        }
        if remaining == 0 {
            break;
        }
        remaining -= 1;
    }
    clear_startup_progress(statuses, name);
    Some(true)
}

pub(crate) fn refresh_slot_world_preference(
    round: &mut public_worlds::WorldRound,
    worlds: &public_worlds::PublicWorlds,
    arm: &SlotArm,
) -> Result<bool, String> {
    round.reselect_if_changed(worlds, arm.world_choice())
}

pub(crate) fn configure_slot_world(
    client: &mut Client,
    world: &public_worlds::PublicWorld,
    refresh: bool,
    stop: &AtomicBool,
) -> Result<(), String> {
    let modulus = public_worlds::modulus_for(world, refresh, |host, port| {
        Client::fetch_login_modulus_for(client_adapter::Transport::Wss, host, port)
    })?;
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    client.set_public_world(&world.host, world.port, world.node_id, &modulus)
}

/// Whether the refused world was the operator's pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorldChoice {
    /// The profile's world is Auto: the slot tries the other public worlds.
    Auto,
    /// The profile names a world: the slot keeps it.
    Pinned,
    /// A local server profile, which has no world list.
    Local,
}

/// A world number (public worlds only) and its game endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorldEndpoint<'a> {
    pub(crate) world: Option<u16>,
    pub(crate) host: &'a str,
    pub(crate) port: u16,
}

impl std::fmt::Display for WorldEndpoint<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(world) = self.world {
            write!(f, "w{world} ")?;
        }
        write!(f, "{}:{}", self.host, self.port)
    }
}

/// One line explaining a world-full refusal (response 7) and what the slot
/// does next. In the engine, 7 means the world has no room: more than
/// `maxConnected` players (`World.ts:2227-2229`) or no free player slot
/// (`World.ts:883-888`); the login server's own refusals map to 11 instead
/// (`World.ts:1873-1877`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorldFullReceipt<'a> {
    pub(crate) refused: WorldEndpoint<'a>,
    pub(crate) choice: WorldChoice,
    /// Auto only: every world refused this round, so the slot waits.
    pub(crate) round_full: bool,
    pub(crate) next: WorldEndpoint<'a>,
    /// `None`: the next world is tried at once (through the login queue).
    pub(crate) retry_in: Option<Duration>,
}

impl std::fmt::Display for WorldFullReceipt<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "world full (code 7) on {} (", self.refused)?;
        f.write_str(match self.choice {
            WorldChoice::Auto if self.round_full => "auto world; every world was full this round",
            WorldChoice::Auto => "auto world",
            WorldChoice::Pinned => "pinned world",
            WorldChoice::Local => "local server",
        })?;
        write!(f, "); next attempt {}", self.next)?;
        match self.retry_in {
            Some(delay) => write!(f, " in {:.1} s", delay.as_secs_f64()),
            None => f.write_str(" now, through the login queue"),
        }
    }
}
