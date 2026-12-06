//! Split from the monolithic router; see [`super`] for the module docs.

/// Why [`find`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    /// No walk/transport path reaches the destination.
    NoPath,
    /// The node-expansion budget was exhausted before reaching it.
    BudgetExhausted,
}

/// Per-target failure of a shared search. Unlike single-target
/// [`RouteError`], a caller deadline can leave a target unsettled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetError {
    NoPath,
    BudgetExhausted,
    NotSettled,
}

impl From<RouteError> for TargetError {
    fn from(error: RouteError) -> Self {
        match error {
            RouteError::NoPath => Self::NoPath,
            RouteError::BudgetExhausted => Self::BudgetExhausted,
        }
    }
}

/// Node-expansion budget bounding a [`find`] search — the m8aq route-cutoff
/// concept. The whole 2004 world is ~16M tiles, so any real route stays far
/// under this; it only stops pathological floods.
pub const NODE_BUDGET: usize = 4_000_000;
/// Small initial table shared by every search shape; the kernel grows it
/// only when the visited entries need more space.
pub(crate) const SYNC_FIRST_TABLE_INITIAL_SETTLES: usize = 6;

/// The interact radius (chebyshev) a transport edge is usable from: any
/// standable tile within this distance of the edge's `at` is a valid
/// take-off. The game only accepts `op_loc` from adjacent (1). A radius
/// of 3 let Dijkstra "use" a door through a fence (Lumbridge cow pen:
/// inside tile to the north-west road gate) and the walker then walked
/// into the wall. The approach is derived at expansion time, never baked.
pub const INTERACT_RADIUS: i32 = 1;

/// The eight step deltas (client coordinates: +x east, +z north).
pub(crate) const STEPS: [(i32, i32); 8] = [
    (0, 1),
    (0, -1),
    (1, 0),
    (-1, 0),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];
