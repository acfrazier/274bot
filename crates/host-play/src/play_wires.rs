use std::fmt;

use crate::play_status::lock_statuses;
use api::interact::{ActionSpec, Driver, Interactions, OpTarget, SendReason, SendResult};
use api::snapshot::{GameSnapshot, GroundItemView, LocView, NpcView, PlayerView, WorldTile};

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
    /// `Interactions::interact` on the target `target` names in the slot's
    /// current snapshot, with the 1-based menu slot `operation`. A target
    /// that left, changed or cannot be reached is refused
    /// ([`Play::take_wire_refusals`]).
    Op { target: OpRef, operation: u8 },
    /// `Interactions::walk_nearest`: the client's scene walk, settling at
    /// the nearest reachable tile when the tile itself is solid.
    WalkNearest { x: i32, z: i32, level: i32 },
}

impl WireCmd {
    /// Whether the command is the operator moving or acting through the
    /// bot: it counts as manual input for the frame, so a script's walk is
    /// cancelled (and the script paused, when so configured).
    pub(crate) fn is_manual_move(self) -> bool {
        matches!(
            self,
            Self::Walk { .. } | Self::WalkNearest { .. } | Self::Op { .. }
        )
    }
}

/// The identity of a world target, as the client's own menu entries carry
/// it (`MenuTargetView`): resolved against the slot's current snapshot when
/// the command runs, so a view a frame old cannot act on a replacement.
/// Tile coordinates are absolute world tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpRef {
    Npc { index: i32, type_id: Option<i32> },
    Player { index: i32 },
    Loc { typecode: i32, x: i32, z: i32 },
    GroundItem { id: i32, x: i32, z: i32 },
}

/// Run the queued [`WireCmd`]s through `Interactions` on the slot's own
/// Driver. `hold` freezes walks and target actions (the guardian's hold
/// freezes the follow too); chat sends and camera writes still go out so the
/// operator can unstick a dialog the guardian is not talking through and look
/// around. The last camera write of a batch wins. The returned lines say why
/// a target action or a scene walk was refused.
pub(super) fn dispatch_wires(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    cmds: Vec<WireCmd>,
    hold: bool,
) -> Vec<String> {
    let mut camera = None;
    let mut refusals = Vec::new();
    let mut ix = Interactions::new(snapshot, driver);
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
            WireCmd::WalkNearest { x, z, level } => {
                let sent = if hold {
                    Err(HELD)
                } else {
                    refusal_of(ix.walk_nearest(WorldTile { x, z, level }))
                };
                refusals.extend(sent.err().map(|why| refused("Walk here", why)));
            }
            WireCmd::Op { target, operation } => {
                refusals.extend(run_op(&mut ix, snapshot, hold, target, operation));
            }
            WireCmd::Camera { yaw, pitch } => camera = Some((yaw, pitch)),
        }
    }
    if let Some((yaw, pitch)) = camera {
        driver.set_orbit_camera_yaw(yaw);
        driver.set_orbit_camera_pitch(pitch);
    }
    refusals
}

const HELD: &str = "the guardian is holding the bot";
const GONE: &str = "the target left or changed";

fn refused(what: &str, why: &str) -> String {
    format!("{what} refused: {why}")
}

fn refusal_of(result: SendResult<'_>) -> Result<(), &'static str> {
    match result {
        SendResult::Sent { .. } => Ok(()),
        SendResult::Refused { reason, .. } => Err(reason_text(reason)),
    }
}

fn run_op(
    ix: &mut Interactions<'_>,
    snapshot: &GameSnapshot,
    hold: bool,
    target: OpRef,
    operation: u8,
) -> Option<String> {
    let found = resolve(snapshot, target);
    let what = found
        .as_ref()
        .and_then(|found| action_label(found, operation))
        .map_or_else(|| format!("Option {operation}"), str::to_owned);
    if hold {
        return Some(refused(&what, HELD));
    }
    let Some(found) = found else {
        return Some(refused(&what, GONE));
    };
    refusal_of(ix.interact(found, ActionSpec::Operation(i32::from(operation))))
        .err()
        .map(|why| refused(&what, why))
}

fn resolve(snapshot: &GameSnapshot, target: OpRef) -> Option<OpTarget<'_>> {
    match target {
        OpRef::Npc { index, type_id } => npc_of(snapshot, index, type_id).map(OpTarget::Npc),
        OpRef::Player { index } => player_of(snapshot, index).map(OpTarget::Player),
        OpRef::Loc { typecode, x, z } => loc_of(snapshot, typecode, (x, z)).map(OpTarget::Loc),
        OpRef::GroundItem { id, x, z } => {
            ground_item_of(snapshot, id, (x, z)).map(OpTarget::GroundItem)
        }
    }
}

fn npc_of(snapshot: &GameSnapshot, index: i32, type_id: Option<i32>) -> Option<&NpcView> {
    let same = |npc: &&NpcView| npc.index as i32 == index && npc_type(npc) == type_id;
    snapshot.npcs().iter().find(same)
}

fn npc_type(npc: &NpcView) -> Option<i32> {
    npc.r#type.map(|id| id as i32)
}

fn player_of(snapshot: &GameSnapshot, index: i32) -> Option<&PlayerView> {
    snapshot
        .players()
        .iter()
        .find(|player| player.index as i32 == index)
}

fn loc_of(snapshot: &GameSnapshot, typecode: i32, at: (i32, i32)) -> Option<&LocView> {
    let same = |loc: &&LocView| loc.typecode == typecode && (loc.tile.x, loc.tile.z) == at;
    snapshot.locs().iter().find(same)
}

fn ground_item_of(snapshot: &GameSnapshot, id: i32, at: (i32, i32)) -> Option<&GroundItemView> {
    let same = |item: &&GroundItemView| item.def.id == id && (item.tile.x, item.tile.z) == at;
    snapshot.ground_items().iter().find(same)
}

fn action_label<'a>(target: &OpTarget<'a>, operation: u8) -> Option<&'a str> {
    let actions = match target {
        OpTarget::Npc(npc) => &npc.actions,
        OpTarget::Player(player) => &player.actor.actions,
        OpTarget::Loc(loc) => &loc.actions,
        OpTarget::GroundItem(item) => &item.actions,
        OpTarget::Item(item) => &item.actions,
    };
    let slot = usize::from(operation).checked_sub(1)?;
    actions.get(slot)?.as_deref()
}

const REASON_TEXT: [(SendReason, &str); 27] = [
    (SendReason::NotAttached, "the bot has no client attached"),
    (SendReason::NotIngame, "the bot is not in game"),
    (SendReason::SceneUnavailable, "the scene is not loaded"),
    (
        SendReason::OffScene,
        "that tile is outside the loaded scene",
    ),
    (SendReason::LevelMismatch, "that is on another floor"),
    (SendReason::StaleTarget, GONE),
    (
        SendReason::InvalidAction,
        "the target no longer offers that action",
    ),
    (
        SendReason::UnsupportedTarget,
        "that target cannot be acted on",
    ),
    (
        SendReason::ComponentNotVisible,
        "the control is not visible",
    ),
    (
        SendReason::ClientSideOnly,
        "the client handles that locally",
    ),
    (
        SendReason::TargetMaskMismatch,
        "that cannot be used on this target",
    ),
    (SendReason::CountDialogOpen, "a count prompt is open"),
    (SendReason::NoCountDialog, "no count prompt is open"),
    (SendReason::InvalidCount, "that count is not accepted"),
    (SendReason::NoModalOpen, "no dialogue is open"),
    (SendReason::NoContinue, "the dialogue has no Continue"),
    (SendReason::NoChoice, "the dialogue has no such choice"),
    (SendReason::Unreachable, "the target cannot be reached"),
    (SendReason::InvalidTab, "that tab does not exist"),
    (SendReason::AlreadyIngame, "the bot is already in game"),
    (SendReason::DriverRejected, "the client did not send it"),
    (
        SendReason::MenuUnavailable,
        "the client has no such menu entry",
    ),
    (
        SendReason::MenuAmbiguous,
        "more than one menu entry matches",
    ),
    (SendReason::MenuIneligible, "the client's state excludes it"),
    (
        SendReason::StaleSession,
        "the view belongs to another session",
    ),
    (SendReason::StaleScene, "the view belongs to another scene"),
    (
        SendReason::AmbiguousShopName,
        "more than one shop item matches",
    ),
];

fn reason_text(reason: SendReason) -> &'static str {
    REASON_TEXT
        .iter()
        .find(|(known, _)| *known == reason)
        .map_or("the client refused it", |(_, text)| text)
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

    /// Take the reasons `user`'s slot refused queued target actions and
    /// scene walks since the last call, oldest first.
    pub fn take_wire_refusals(&self, user: &str) -> Vec<String> {
        self.scripting
            .wire_refusals
            .lock()
            .expect("wire_refusals mutex poisoned")
            .get_mut(user)
            .map(|queue| queue.drain(..).collect())
            .unwrap_or_default()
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
