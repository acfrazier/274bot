use std::fmt;

use crate::play_status::lock_statuses;
use api::interact::Driver;
use api::snapshot::{GameSnapshot, WorldTile};

use super::Play;

/// One operator interaction queued from a view (the TUI) onto a slot.
/// The slot thread drains the queue in its observe hook through
/// [`api::interact::Interactions`] on its own `Client` — the same wire
/// path the scenario runner and the guardian use, so a queued send
/// respects the same preconditions and lands on the slot's live socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireCmd {
    /// `Interactions::continue_dialog`: press the chat modal's Continue
    /// button. Unsticks NPC dialogue the guardian is not handling.
    Continue,
    /// `Interactions::answer_choice(option)`: press the chat modal's
    /// `option`-th BUTTON_OK choice (1-based).
    Answer(i32),
    /// `Interactions::walk` to an adjacent world tile (WASD one-step, a
    /// direct `try_move` — not a routed walk arm).
    Walk { x: i32, z: i32, level: i32 },
    /// Write the client's orbit camera (`Driver::set_orbit_camera_yaw` and
    /// `set_orbit_camera_pitch`, the host-side writes a script's camera
    /// request uses). The TUI viewport mirrors the client's camera, so an
    /// operator orbit goes through the client rather than a view-local copy.
    Camera { yaw: i32, pitch: i32 },
}

/// Run the queued [`WireCmd`]s through `Interactions` on the slot's own
/// Driver. `hold` freezes WASD walks (the guardian's hold freezes the
/// follow too); chat sends and camera writes still go out so the operator
/// can unstick a dialog the guardian is not talking through and look
/// around. The last camera write of a batch wins.
pub(super) fn dispatch_wires(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    cmds: Vec<WireCmd>,
    hold: bool,
) {
    let mut camera = None;
    let mut ix = api::interact::Interactions::new(snapshot, driver);
    for cmd in cmds {
        match cmd {
            WireCmd::Continue => {
                ix.continue_dialog(None);
            }
            WireCmd::Answer(option) => {
                ix.answer_choice(option);
            }
            WireCmd::Walk { x, z, level } => {
                if !hold {
                    ix.walk(WorldTile { x, z, level });
                }
            }
            WireCmd::Camera { yaw, pitch } => camera = Some((yaw, pitch)),
        }
    }
    if let Some((yaw, pitch)) = camera {
        driver.set_orbit_camera_yaw(yaw);
        driver.set_orbit_camera_pitch(pitch);
    }
}

/// Why a queued debug command was refused before it reached the slot queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheatRefusal {
    /// The bound profile or revision does not permit host bot operations.
    Unauthorized,
    /// The command is empty, non-ASCII, contains controls, or exceeds 80
    /// bytes.
    InvalidBody,
    /// No running slot is registered for the requested username.
    UnknownBot,
    /// The slot exists but has not reached an in-game state.
    NotInGame,
    /// The slot status exists but its command queue has already been removed.
    QueueUnavailable,
}

impl fmt::Display for CheatRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Unauthorized => "requires an authorized Local loopback profile",
            Self::InvalidBody => {
                "body must be non-empty, ASCII, control-free, and at most 80 bytes"
            }
            Self::UnknownBot => "bot is not running",
            Self::NotInGame => "bot is not in game",
            Self::QueueUnavailable => "bot command queue is unavailable",
        };
        f.write_str(message)
    }
}

impl Play {
    /// A private queue marker for host-owned cheats. `Play::cheat` rejects
    /// control bytes, so this cannot collide with an operator command.
    pub(crate) const INTERNAL_CHEAT_PREFIX: char = '\u{1}';

    /// Queue `cmd` for a running local-profile slot, returning the admission
    /// reason when it cannot be queued. The slot's client performs the final
    /// admission at the encoder.
    pub fn cheat(&self, user: &str, cmd: &str) -> Result<(), CheatRefusal> {
        self.queue_cheat(user, cmd, true)
    }

    /// Queue a host-owned cheat without making it a Debug-tab reply probe.
    /// This is used for login/session bookkeeping, not operator commands.
    pub fn cheat_internal(&self, user: &str, cmd: &str) -> Result<(), CheatRefusal> {
        self.queue_cheat(user, cmd, false)
    }

    /// The cheats queued for `user`'s slot and not yet sent, in order,
    /// host-owned ones without their marker (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn queued_cheats_for_test(&self, user: &str) -> Vec<String> {
        let cheats = self.scripting.cheats.lock().expect("cheats mutex poisoned");
        let Some(queue) = cheats.get(user) else {
            return Vec::new();
        };
        queue
            .iter()
            .map(|cmd| {
                cmd.trim_start_matches(Self::INTERNAL_CHEAT_PREFIX)
                    .to_owned()
            })
            .collect()
    }

    fn queue_cheat(
        &self,
        user: &str,
        cmd: &str,
        observe_replies: bool,
    ) -> Result<(), CheatRefusal> {
        if self.connection.require_bot_operation().is_err() || !self.map_teleport_authorized() {
            return Err(CheatRefusal::Unauthorized);
        }
        if !is_valid_cheat_body(cmd) {
            return Err(CheatRefusal::InvalidBody);
        }
        let statuses = lock_statuses(&self.statuses);
        let known = statuses.iter().any(|status| status.username == user);
        if !known {
            return Err(CheatRefusal::UnknownBot);
        }
        if !statuses
            .iter()
            .any(|status| status.username == user && status.ingame)
        {
            return Err(CheatRefusal::NotInGame);
        }
        let queued = queued_cheat_text(cmd, observe_replies);
        if let Some(q) = self
            .scripting
            .cheats
            .lock()
            .expect("cheats mutex poisoned")
            .get_mut(user)
        {
            q.push_back(queued);
        } else {
            return Err(CheatRefusal::QueueUnavailable);
        }
        drop(statuses);
        self.wake(user);
        Ok(())
    }

    /// Queue a chat or one-tile movement command for a connected slot.
    /// Hold the published-session lock through enqueue so a disconnect reset
    /// cannot clear the queue and then receive an old producer's command.
    pub fn queue_wire(&self, user: &str, cmd: WireCmd) {
        if self.connection.require_bot_operation().is_err() {
            return;
        }
        let statuses = lock_statuses(&self.statuses);
        if !statuses
            .iter()
            .any(|status| status.username == user && status.ingame)
        {
            return;
        }
        if let Some(q) = self
            .scripting
            .wires
            .lock()
            .expect("wires mutex poisoned")
            .get_mut(user)
        {
            q.push_back(cmd);
        }
        drop(statuses);
        self.wake(user);
    }
}

/// Whether `cmd` may be queued as a cheat: non-empty, at most 80 bytes, ASCII,
/// and free of control characters.
fn is_valid_cheat_body(cmd: &str) -> bool {
    !cmd.is_empty()
        && cmd.len() <= 80
        && cmd.is_ascii()
        && !cmd.bytes().any(|byte| byte.is_ascii_control())
}

/// The text queued for a cheat. Host-owned cheats carry the internal marker
/// unless their replies are observed.
fn queued_cheat_text(cmd: &str, observe_replies: bool) -> String {
    if observe_replies {
        return cmd.to_string();
    }
    let mut queued = String::with_capacity(cmd.len() + Play::INTERNAL_CHEAT_PREFIX.len_utf8());
    queued.push(Play::INTERNAL_CHEAT_PREFIX);
    queued.push_str(cmd);
    queued
}

#[cfg(test)]
#[path = "play_wires_tests.rs"]
mod tests;
