//! Split from the monolithic router; see [`super`] for the module docs.
use super::edge_relax::Relax;
use super::*;

/// Run pace: 2 tiles per tick, 0.5 ticks per tile.
pub const PER_STEP_RUN: f64 = 0.5;
/// Walk pace: 1 tile per tick, 1 tick per tile.
pub const PER_STEP_WALK: f64 = 1.0;

/// The per-search walking rate. This task's searches walk at the fixed
/// running pace ([`CostModel::running`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CostModel {
    /// Ticks per walked tile at the running pace (0.5).
    pub run_per_step: f64,
    /// Ticks per walked tile at the walking pace (1.0).
    pub walk_per_step: f64,
}

impl CostModel {
    /// The fixed running rate this task searches with.
    pub fn running() -> Self {
        CostModel {
            run_per_step: PER_STEP_RUN,
            walk_per_step: PER_STEP_WALK,
        }
    }
}

/// Per-search opt-ins, all default off so [`find`] keeps the safe
/// defaults. `allow_teleports` unions the any-tile teleport layer in;
/// `allow_wilderness` lets the search step into (or land in) packed
/// [`TransportGraph::wilderness`] zones. A graph with no packed zones
/// gates nothing.
/// `allow_bank_fetch` is the BankBudget opt-in: on its own it never
/// inserts a bank leg or relaxes an item req — an edge stays unusable
/// unless the search's [`WorldState`] already proves it. The
/// fetch-and-wear session lives outside the router
/// ([`crate::bank_fetch::plan_bank_fetch`], whose diagnosis arm is
/// [`find_missing_item_reqs`]); a caller that sets the flag but plans no
/// session gets exactly the fail-closed search. `essence` is the
/// per-slot Rune Essence mine latch
/// ([`EssenceSession`]): when the player stands inside the enclosed mine
/// the search relaxes the exit portal's return hop to the entry wizard's
/// overworld anchor. `None` (the default) keeps the mine a sealed dead
/// end — the pack carries no return edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FindOptions {
    pub allow_teleports: bool,
    pub allow_wilderness: bool,
    pub allow_bank_fetch: bool,
    /// Derived named-bank eligibility, captured when the walk is armed.
    pub bank_preferences: api_read::named_banks::BankPreferences,
    /// For bank access goals, break equal path costs by input target order.
    /// Compare safe arrivals with each destination's own-zone completion.
    /// Keep transit grants as fallback permissions and the full strict budget
    /// while a goal remains unproven. Non-first-goal searches ignore this option.
    pub prefer_target_order: bool,
    pub essence: Option<EssenceSession>,
    /// Named whole-walk zone opt-outs. The route origin may exit its danger
    /// zones and the selected destination may be reached inside its own zones.
    pub zones: ZoneExempt,
}

/// Axis-aligned avoidance rectangle for inspect-local routing. Bounds are
/// inclusive on both axes. When [`AvoidRect::level`] is [`None`], the rect
/// applies on every plane; otherwise only that level matches.
///
/// Callers must supply valid geometry (`min_x <= max_x`, `min_z <= max_z`).
/// Invalid rects are not validated here and do not produce a router error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvoidRect {
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
    /// `None` = every level.
    pub level: Option<i32>,
}

/// The borrowed world every search reads: collision, transport graph, the
/// requirement state and the rectangles to avoid. `'g` is the lifetime a
/// returned route table may keep of the graph.
#[derive(Clone, Copy)]
pub struct SearchEnv<'g, 'w> {
    pub collision: &'w WorldCollision,
    pub graph: &'g TransportGraph,
    pub state: &'w WorldState,
    pub avoid: &'w [AvoidRect],
}

/// The origin and goal tiles of one first-goal or diagnosis search.
#[derive(Clone, Copy)]
pub(crate) struct TargetQuery<'a> {
    pub(crate) from: WorldTile,
    pub(crate) targets: &'a [WorldTile],
    pub(crate) fallback: &'a [WorldTile],
}

/// Settle budget and progress counter of one cooperative search.
#[derive(Clone, Copy)]
pub(crate) struct CursorLimits<'a> {
    pub(crate) budget: usize,
    pub(crate) progress: Option<&'a AtomicUsize>,
}

/// Settle budget, reachability proof budget and progress counter of one
/// cooperative first-goal search.
#[derive(Clone, Copy)]
pub(crate) struct FirstLimits<'a> {
    pub(crate) budget: usize,
    pub(crate) reachable_budget: usize,
    pub(crate) progress: Option<&'a AtomicUsize>,
}

/// Caps on the missing-requirement rows one search may report.
#[derive(Clone, Copy)]
pub(crate) struct MissingCaps {
    pub(crate) max_missing_requests: usize,
    pub(crate) max_missing_carry_ids: usize,
    pub(crate) max_missing_worn_ids: usize,
}

/// The cost model, budget and gate policy one kernel run applies.
#[derive(Clone, Copy)]
pub(crate) struct KernelPolicy<'a> {
    pub(crate) model: CostModel,
    pub(crate) budget: usize,
    pub(crate) use_teleports: bool,
    pub(crate) allow_wilderness: bool,
    pub(crate) essence: Option<&'a EssenceSession>,
    pub(crate) relax: Relax,
}

/// Wall-clock, table-initialisation and progress controls of one kernel run.
#[derive(Clone, Copy)]
pub(crate) struct KernelLimits<'a> {
    pub(crate) deadline: Option<Instant>,
    /// Cursor jobs reserve lazy-zeroed full backing; legacy facades grow a small table.
    pub(crate) cooperative_table_init: bool,
    pub(crate) progress: Option<&'a AtomicUsize>,
}

/// Which blocker-attribution rule a cooperative diagnosis uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockerDiagnosis {
    /// Attribute only zones crossed on the best route to one target.
    SingleTarget,
    /// Attribute the reachable frontier for the selected target set.
    FirstGoal,
}

/// Quest truth that a diagnostic search may relax. Neither mode admits a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateRelaxation {
    /// Preserve the existing catalog-backed diagnosis of unknown or false gates.
    EstablishableFalse,
    /// Read-only evidence diagnosis. A proven-false gate always remains closed.
    UnknownOnly,
}

impl GateRelaxation {
    pub(crate) fn allows<'a>(self, state: &WorldState, edge: impl EdgeFacts<'a>) -> bool {
        (self == Self::EstablishableFalse || state.quest_gates(edge) != Truth::False)
            && state.quest_gates_actionable(edge)
    }
}
