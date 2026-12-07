//! Dijkstra routing over the whole-world collision bake (`WorldCollision`)
//! and the content-derived transport graph (`TransportGraph`), plus the
//! legacy step-grid A* kept under [`find_on_grid`] for fixture tests;
//! production travel uses the collision+transport router.
//!
//! One Dijkstra minimizes **total ticks**: a walk step costs the search's
//! run rate ([`CostModel::running`]: 0.5 ticks/tile, 2 tiles/tick) and a
//! transport edge costs its `ticks` (OP_BASE + duration). Costs are `f64`
//! — 0.5 and every reachable sum are exact — ordered with `total_cmp` in
//! the heap so equal costs tie-break on tile coordinates. A step into a
//! neighbour is allowed only when the neighbour's derived walkable word
//! passes the client's directional movement test (the `PL_WALK_*` masks in
//! `tryMove`), never the blanket `walkable()` check.
//!
//! [`find`] and [`find_with_model`] never see teleports; the any-tile
//! teleport layer ([`TransportGraph::teleports`]) only joins the search
//! through [`find_allow_teleports`]/[`find_allow_teleports_with_model`].
//! Wilderness tiles ([`TransportGraph::wilderness`]) are refused unless
//! the search's [`FindOptions::allow_wilderness`] is set; every option'd
//! entry point is [`find_with`]. A graph with no packed zones (a legacy
//! 274N grid) gates nothing. Every transport edge — walked or teleported
//! — is additionally gated by the search's [`WorldState`]: an edge whose
//! requirements the state cannot prove is never relaxed (missing facts
//! fail closed). A quest-stage gate the state's evidence leaves `Unknown`
//! is such a requirement; [`find_unresolved_quest_gates`] names the gates
//! fresh evidence would have to decide, it never crosses them for a route.

pub(crate) use std::cmp::Ordering;
pub(crate) use std::collections::{HashMap, HashSet, VecDeque};
pub(crate) use std::future::Future;
pub(crate) use std::pin::Pin;
pub(crate) use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
pub(crate) use std::sync::Arc;
pub(crate) use std::task::{Context, Poll, Waker};
pub(crate) use std::time::Instant;

pub(crate) use api_read::identity::Cancellation;
pub(crate) use api_read::prereq_steps::{ActionableGate, CrossingId};
pub(crate) use api_read::selected::{QuestGate, Truth};
pub(crate) use api_read::snapshot::WorldTile;
pub(crate) use api_read::work::{Checkpoint, StepContext, WorkPhase};

pub(crate) use crate::collision::WorldCollision;
pub(crate) use crate::contract::{ContractError, NavLease, PackId, RouteView};
pub(crate) use crate::essence::{EssenceSession, ESSENCE_MINE_EXIT_TICKS, ESSENCE_MINE_PORTALS};
pub(crate) use crate::movement::step_ok;
pub(crate) use crate::transport::{
    select_web_action, Condition, EdgeFacts, EdgeFactsRef, EdgeRef, OperateAction, TransportEdge,
    TransportGraph,
};
pub(crate) use crate::world_state::WorldState;
pub(crate) use crate::zones::{ZoneExempt, ZoneFilter, ZoneFilterOwned, ZoneKey, ZoneTable};

mod compact_result;
pub(in crate::router) use compact_result::{transport_row, EncodingSize, RouteEncoding};
mod blocking;
mod compact;
mod compact_debug;
mod edge_relax;
mod entry_points;
mod find;
mod first_pass;
mod first_route;
mod first_search;
mod gate_search;
mod goals;
mod kernel;
mod kernel_budget;
mod many_cursor;
mod many_search;
mod missing_diag;
mod missing_reqs;
mod missing_search;
mod outcome;
mod reconstruct;
mod reservations;
mod resources;
mod route_errors;
mod route_trace;
mod search_cursor;
mod search_options;
mod search_request;
mod sync;
mod target_costs;
#[cfg(unix)]
mod zeroed_buffer;
mod zone_index;
pub use blocking::find_blocking_zones;
pub use blocking::find_first_blocking_zones;
pub use compact::CompactOperateStep;
pub use compact::CompactRoute;
pub use compact::CompactRouteCursor;
pub use compact::CompactRouteLeg;
pub(crate) use compact::CompactRouteParts;
pub use compact::CompactTransportStep;
pub use compact::Leg;
pub use compact::Route;
pub(crate) use edge_relax::Relax;
pub use entry_points::find_allow_teleports;
pub use entry_points::find_allow_teleports_with_model;
pub use entry_points::find_with_model;
pub use find::find;
pub use find::find_with;
pub use find::find_with_avoid;
pub use find::find_with_avoid_bounded;
pub use first_route::find_first_with;
pub use first_route::find_first_with_avoid;
pub(crate) use first_route::find_first_with_avoid_budgets;
pub use first_route::find_first_with_fallback;
pub use first_route::find_first_with_fallback_avoid;
pub use first_route::FirstRouteSearch;
pub use gate_search::find_actionable_quest_gates;
pub use gate_search::find_unresolved_quest_gates;
pub use gate_search::route_establishable_quest_gates;
#[cfg(any(test, feature = "test-support"))]
pub use kernel::count_kernel_searches;
pub use many_search::find_many_with;
pub use many_search::find_many_with_avoid_bounded;
pub use many_search::find_many_with_avoid_bounded_until;
pub use many_search::RoutesToTargets;
pub use missing_reqs::find_first_missing_item_reqs_with_avoid;
pub use missing_reqs::find_missing_item_reqs;
pub use missing_reqs::find_missing_item_reqs_with_avoid;
pub use missing_reqs::find_missing_item_reqs_with_avoid_bounded;
pub use missing_reqs::missing_item_reqs;
pub use missing_reqs::MissingReq;
pub use missing_reqs::MissingReqsBounded;
pub use outcome::CompactFallbackRoute;
pub use outcome::CompactFirstRouteSearch;
pub use outcome::CursorStep;
pub use outcome::MissingReqView;
pub use outcome::MissingRequirements;
pub use outcome::SearchCompletion;
pub use outcome::SearchCursorError;
pub use outcome::SearchOutcome;
pub use outcome::ZoneCause;
pub use reconstruct::local_step_component;
pub(crate) use reconstruct::reconstruct_packed;
pub(in crate::router) use resources::{
    BacktraceStep, Budget, PackedLookup, PackedMinMaxHeap, PackedSearchSlotExt, PackedSearchTable,
    Predecessors, ResourceBudget, SearchKey, Unmetered,
};
pub use route_errors::RouteError;
pub use route_errors::TargetError;
pub use route_errors::INTERACT_RADIUS;
pub use route_errors::NODE_BUDGET;
pub use search_cursor::SearchCursor;
pub use search_options::AvoidRect;
pub use search_options::BlockerDiagnosis;
pub use search_options::CostModel;
pub use search_options::FindOptions;
pub use search_options::GateRelaxation;
pub use search_options::SearchEnv;
pub use search_options::PER_STEP_RUN;
pub use search_options::PER_STEP_WALK;
pub use search_request::SearchPreflight;
pub use search_request::SearchRequest;
pub use search_request::SearchRequestShape;
pub use search_request::SearchReservation;
pub(crate) use sync::reverse_cooperative;
pub(crate) use sync::work_unit;
pub use target_costs::FallbackRoute;
pub use target_costs::ReverseProof;
pub use target_costs::SearchCapacities;
pub use target_costs::TargetCost;
pub use target_costs::BANK_TARGET_BUDGET;
pub use target_costs::FIRST_TARGET_BUDGET;
mod grid;
pub use grid::{find_on_grid, GridLeg, GridRoute, NoPath};
