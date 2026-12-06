use super::chooser::AvoidKey;
use super::ApproachMode;
use crate::interact::InteractReq;
use crate::native::WalkRequest;
use api::WorldTile;
use std::sync::Arc;

#[derive(Clone)]
pub struct ReachArgs {
    pub kind: ReachKind,
    pub op: Arc<str>,
    /// Owns the chooser's area (see [`Area`]); `None` searches around the player.
    pub anchor: Option<WorldTile>,
    pub radius: i32,
    pub wait_if_missing: bool,
    /// Select this exact loc tile instead of any matching loc in the area.
    pub target_tile: Option<WorldTile>,
    /// Only click a candidate the live reach flood proves reachable.
    pub reachable_only: bool,
    /// The operation has an approach trigger (`[aploc…]`, `[apnpc…]`): the engine runs
    /// it from inside the approach range with line of sight, so the chooser needs no
    /// reachable stand ([`ApproachMode::applies`] says when) and the click is in range
    /// at [`crate::reach_rules::APPROACH_RANGE`], not beside the target. See
    /// [`Target::range_ready`].
    pub approach: ApproachMode,
}

#[derive(Clone)]
pub enum ReachKind {
    Npc {
        id: i32,
        name: Arc<str>,
    },
    Loc {
        id: Option<i32>,
        name: Option<Arc<str>>,
    },
    Ground {
        id: i32,
        obj: Arc<str>,
    },
    Held {
        id: i32,
        obj: Arc<str>,
    },
    Name {
        name: Arc<str>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Seek,
    Click,
    /// The unsent interaction's inventory goal was met during a hold.
    HoldGoalMet,
    HoldAttemptsExhausted,
    /// The Open click on this door tile went out; walk once it is no longer
    /// shut, or at the `DOOR_WAIT_MS` timeout.
    WaitDoor {
        door: WorldTile,
    },
    OpenDoor {
        id: i32,
        tile: WorldTile,
    },
    WaitWalk {
        door: Option<(i32, WorldTile)>,
    },
}

/// What the chooser asks the reach loop to do next.
pub(super) enum Choice {
    /// Request, avoid key, held count before, target within interaction range.
    Click(InteractReq, Option<AvoidKey>, i32, bool),
    /// No NPC or ground match in the area is reachable from here, or the
    /// target is served from a tile it must first be walked to: the nav walk
    /// instead of a raw click. A reach rule ([`Target::walk`]) chose the request.
    Walk(WalkRequest),
    Missing,
}
