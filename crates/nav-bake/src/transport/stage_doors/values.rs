//! The value model an opener binds or passes, where a path can end, and the
//! evaluation context one placement gets.
use super::*;

/// A value an opener binds or passes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::transport) enum Val {
    Bool(bool),
    Int(i32),
    Coord(WorldTile),
    /// A loc id, the loc's own `next_loc_stage`, or the loc itself.
    Loc(LocRef),
    /// A proved usable held tool, whose priority-selected identity is opaque.
    Tool,
    /// A plain script name (synth, obj, category, …) or a string.
    Name(String),
    /// An observed equipment slot; category tests can prove which IDs must be absent.
    WornSlot(i32),
    WornCategory(i32),
    /// A tile relative to the player, for an opener run without a stand
    /// (a ladder climbed from any side): `movecoord(coord, dx, dy, dz)`.
    Rel(i32, i32, i32),
    /// Pure but not modelled (`loc_shape`, `~door_open(…)`).
    Opaque,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::transport) enum LocRef {
    Id(i32),
    NextStage,
    Itself,
}

/// What the terminal call did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::transport) enum Arrival {
    /// An open-and-close proc walked the player through the wall; the
    /// leaf it places.
    Door(LocRef),
    /// `~climb_ladder` jumped to this anchor landing; a direct `coord`
    /// displacement is kept separately for checked player-relative routing.
    Climb {
        to: WorldTile,
        player_delta: Option<WorldTile>,
    },
}

/// Where a path ended.
pub(in crate::transport) enum Flow {
    Next,
    Return,
    /// The terminal call ran, and whether the script has already ended
    /// after it (a `return`, or a jumped label's end).
    Crossed(Arrival, bool),
    Refused,
}

/// One evaluation context: the placement and, for a wall crossing, the
/// stand tile (a ladder has none: it is climbed from any side).
pub(in crate::transport) struct Eval<'s> {
    pub(in crate::transport) src: &'s Sources,
    /// The modelled engine procs this content defines ([`Sources::supported_procs`]).
    pub(in crate::transport) supported: &'s HashSet<String>,
    pub(in crate::transport) at: WorldTile,
    pub(in crate::transport) stand: Option<WorldTile>,
    pub(in crate::transport) angle: i32,
    pub(in crate::transport) needs: Needs,
    /// Whether this handler can be represented as an unconditional,
    /// side-effect-free player-relative landing.
    pub(in crate::transport) relative_landing_safe: bool,
    pub(in crate::transport) jumps: usize,
    /// The placement is one the ladder and stair producer handed to another
    /// script: its `ladders.rs2` dispatch (`switch_coord(loc_coord)`,
    /// `coord()`) is evaluated here. Other openers keep refusing both, so
    /// the entrance producer keeps their per-stand player-relative climbs.
    pub(in crate::transport) vertical_handoff: bool,
}

pub(in crate::transport) type Env = HashMap<String, Val>;
