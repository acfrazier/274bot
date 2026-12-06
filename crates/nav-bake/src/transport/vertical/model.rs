//! Shared vertical-producer types: landings, script rules and the read-only
//! world a rule resolves against.
use super::super::*;

/// Per-placement outcome resolution, m8aq-style: a landing, or a skip reason.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Landing(Landing),
    Skipped(&'static str),
}

/// How the script moves the player (m8aq `Landing`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Landing {
    Abs {
        level: i32,
        x: i32,
        z: i32,
    },
    LocDelta {
        dx: i32,
        d_level: i32,
        dz: i32,
    },
    FromLevel {
        d: i32,
    },
    FromZ {
        d: i32,
    },
    PlayerDelta {
        dx: i32,
        d_level: i32,
        dz: i32,
    },
    /// A `map_findsquare` ring around a literal centre.
    Scatter {
        level: i32,
        x: i32,
        z: i32,
        min_radius: i32,
        max_radius: i32,
    },
}

impl Landing {
    pub(super) fn player_delta(&self) -> Option<WorldTile> {
        match *self {
            Self::PlayerDelta { dx, d_level, dz } => Some(WorldTile {
                x: dx,
                z: dz,
                level: d_level,
            }),
            Self::FromLevel { d } => Some(WorldTile {
                x: 0,
                z: 0,
                level: d,
            }),
            Self::FromZ { d } => Some(WorldTile {
                x: 0,
                z: d,
                level: 0,
            }),
            Self::Abs { .. } | Self::LocDelta { .. } | Self::Scatter { .. } => None,
        }
    }
}

/// A parsed `[oplocN,name]` script block: destinations keyed by the loc's
/// packed coord, the loc's angle, or a fallback (m8aq `ScriptRule`).
#[derive(Debug, Default)]
pub(super) struct ScriptRule {
    pub(super) by_loc_coord: HashMap<i32, Outcome>,
    pub(super) by_angle: HashMap<i32, Outcome>,
    pub(super) fallback: Option<Outcome>,
    pub(super) open_loc_id: Option<i32>,
}

/// Rules keyed by `(loc name, option)`, each with its transport kind.
pub(super) type ScriptRules = HashMap<(String, i32), (TransportKind, ScriptRule)>;

/// Rules and their certified arrival costs, staged before resolution.
#[derive(Default)]
pub(super) struct Staged {
    pub(super) rules: ScriptRules,
    pub(super) extras: HashMap<(String, i32), i32>,
}

pub(super) enum Guard {
    Coord(i32),
    Angle(i32),
    Default,
    Unknown,
}

pub(super) enum SwitchOn {
    Coord,
    Angle,
    Unknown,
}

/// Shared read-only context for resolving script rules against concrete locs.
#[derive(Clone, Copy)]
pub(super) struct ClimbWorld<'a> {
    pub(super) ids: &'a HashMap<String, i32>,
    pub(super) positions: &'a HashMap<i32, Vec<Placement>>,
    pub(super) loc_defs: &'a LocDefs,
    pub(super) collision: &'a WorldCollision,
}
