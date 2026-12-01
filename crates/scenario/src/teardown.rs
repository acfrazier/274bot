//! Fixture-only escape from an engine combat logout refusal, after script Stop.
//!
//! R289 `content/scripts/login_logout/logout.rs2:26-30` locks logout for 16
//! game ticks. `skill_combat/scripts/player/auto_retaliate.rs2:1-7` renews it
//! on NPC hits even when the bot script has stopped. Only a fresh exact system
//! refusal permits this helper to move its own account to the mainland landing
//! tile. It never changes the world, HP, NPCs, or the completed cell's result.

use std::time::Instant;

use api::interact::{cheat, tele_args, Driver};
use api::snapshot::{GameSnapshot, WorldTile};

pub const COMBAT_LOGOUT_TICKS: u32 = 16;
pub const COMBAT_LOGOUT_REFUSAL: &str =
    "You can't log out until 10 seconds after the end of combat.";
pub const LOGOUT_SAFE_TILE: WorldTile = WorldTile {
    x: 3220,
    z: 3220,
    level: 0,
};

#[derive(Debug)]
enum Escape {
    Unneeded,
    Pending,
    Sent,
    Arrived(u32),
    Refused,
}

/// Construct after Stop acknowledgement and immediately before the first logout.
/// The caller retains its original deadline and logout retry schedule. Both
/// TUI live cells and the Quester host cells use this same escape gate.
#[derive(Debug)]
pub struct CombatLogout {
    chat_baseline: i32,
    refusal_sequence: Option<i32>,
    escape: Escape,
    deadline: Instant,
}

impl CombatLogout {
    pub fn new(snapshot: &GameSnapshot, deadline: Instant) -> Self {
        Self {
            chat_baseline: crate::tutorial::chat_baseline(snapshot),
            refusal_sequence: None,
            escape: Escape::Unneeded,
            deadline,
        }
    }

    /// Observe the engine reply and the actual safe-tile arrival. Render polls
    /// and wall time cannot consume any of the content's 16 game ticks.
    pub fn allows_retry(&mut self, snapshot: &GameSnapshot, now: Instant) -> bool {
        if now >= self.deadline {
            return false;
        }
        if matches!(self.escape, Escape::Unneeded) {
            if let Some(line) = snapshot.chat_lines().iter().find(|line| {
                line.sequence > self.chat_baseline
                    && line.type_ == 0
                    && line.username.is_none()
                    && line.text == COMBAT_LOGOUT_REFUSAL
            }) {
                self.refusal_sequence = Some(line.sequence);
                self.escape = Escape::Pending;
                api::host_log!(
                    api::hostlog::Category::Login,
                    api::hostlog::Level::Info,
                    "[live-logout] fresh combat refusal tick={} chat_sequence={}",
                    snapshot.tick(),
                    line.sequence
                );
            }
        }
        if matches!(self.escape, Escape::Sent)
            && snapshot.tile()
                == Some((
                    LOGOUT_SAFE_TILE.x,
                    LOGOUT_SAFE_TILE.z,
                    LOGOUT_SAFE_TILE.level,
                ))
        {
            self.escape = Escape::Arrived(snapshot.tick());
            api::host_log!(
                api::hostlog::Category::Login,
                api::hostlog::Level::Info,
                "[live-logout] safe tile observed tick={} wait_game_ticks={COMBAT_LOGOUT_TICKS}",
                snapshot.tick()
            );
        }
        match self.escape {
            Escape::Unneeded => true,
            Escape::Pending | Escape::Sent | Escape::Refused => false,
            Escape::Arrived(tick) => snapshot.tick().wrapping_sub(tick) >= COMBAT_LOGOUT_TICKS,
        }
    }

    /// Run only on this account's client thread. A refused cheat is a fixture
    /// failure, not permission to bypass the provider's admission check.
    pub fn send_escape<D: Driver>(&mut self, driver: &mut D, now: Instant) -> Result<bool, String> {
        if now >= self.deadline || !matches!(self.escape, Escape::Pending) {
            return Ok(false);
        }
        let sent = cheat(
            driver,
            &tele_args(
                LOGOUT_SAFE_TILE.level,
                LOGOUT_SAFE_TILE.x,
                LOGOUT_SAFE_TILE.z,
            ),
        );
        if !sent.is_sent() {
            self.escape = Escape::Refused;
            return Err(format!("fixture combat logout escape refused: {sent:?}"));
        }
        self.escape = Escape::Sent;
        Ok(true)
    }

    pub fn refusal_sequence(&self) -> Option<i32> {
        self.refusal_sequence
    }

    pub fn escape_sent(&self) -> bool {
        matches!(self.escape, Escape::Sent | Escape::Arrived(_))
    }

    pub fn safe_arrival_tick(&self) -> Option<u32> {
        match self.escape {
            Escape::Arrived(tick) => Some(tick),
            _ => None,
        }
    }
}
