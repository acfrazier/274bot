use std::{collections::HashMap, path::Path, time::Instant};

use api::snapshot::WorldTile;
use client::dash3d::LocShape;
use nav_planner::collision::WorldCollision;
use nav_planner::transport::{DoorDir, TransportEdge, TransportKind};
use rs2vm::machine::{
    Cond, CondClass, DeferKind, Effect, End, Entry, Expr, LocKind, Machine, PathResult, PlayerPos,
    Pred, Run, Value, View,
};
use rs2vm::profile::EngineProfile;
use rs2vm::program::Program;
use rs2vm::world::{LocObj, PlacedId};
use rs2vm::{Coord, LocTypeId, Site};
use serde::Serialize;

use super::index::Placement;
use super::nav_world::NavWorld;
use super::stage_doors::{gated_edge, worn_slot_facts, Needs};
use super::{
    dir_delta, door_dir, edge_ticks, extra_ticks, in_world_box, opposite, straight_door_landing,
};
pub(super) const MACHINE_ONLY_SCRIPTED_DOOR_NAMES: [&str; 4] = [
    "chefdoor",
    "crafting_guild_door",
    "loc_2025",
    "mournerstewfence",
];

/// One placed entry and its legacy comparison inputs.
#[derive(Clone, Copy)]
pub(super) struct CandidateEntry<'a> {
    /// Selected location type.
    pub(super) loc_type: i32,
    /// Actual map placement.
    pub(super) placement: &'a Placement,
    /// Wall or ladder projection.
    pub(super) role_name: &'a str,
    /// Crossing direction, when this is a wall.
    pub(super) direction: Option<DoorDir>,
    /// Player start tile, when fixed by the crossing.
    pub(super) stand: Option<WorldTile>,
    /// Whether the legacy stage-door producer owns this entry.
    pub(super) stage_owned: bool,
    /// Existing producer's handler description.
    pub(super) legacy_handler: &'a str,
    /// Existing edges for this entry.
    pub(super) baseline: &'a [TransportEdge],
}

#[derive(Serialize)]
pub(super) struct NavShadowReport {
    schema: u8,
    revision: u16,
    world: WorldSummary,
    machine_entries: usize,
    stage_elapsed_ns: u128,
    entries: Vec<EntryReport>,
    diffs: Vec<EdgeDiff>,
    limits: LimitSummary,
}

#[derive(Serialize)]
struct WorldSummary {
    mapsquares: usize,
    zones: usize,
    active_placements: usize,
}

#[derive(Serialize)]
struct LimitSummary {
    paths: BoundSummary,
    instructions: BoundSummary,
    bytes: BoundSummary,
}

#[derive(Default, Serialize)]
struct BoundSummary {
    maximum: u64,
    percentile_99: u64,
    ten_largest: Vec<EntryMeasurement>,
    recommended_limit: u64,
}

#[derive(Clone, Serialize)]
struct EntryMeasurement {
    value: u64,
    loc_type: i32,
    placed_id: u32,
    handler_script: Option<u32>,
    handler_name: Option<String>,
    handler_source: Option<String>,
    role: String,
    stand: Option<TileSummary>,
    bound_reached: bool,
}

#[derive(Serialize)]
struct EntryReport {
    loc_type: i32,
    placed_id: u32,
    handler_script: Option<u32>,
    handler_name: Option<String>,
    handler_source: Option<String>,
    role: String,
    placement: Option<TileSummary>,
    stand: Option<TileSummary>,
    stage_owned: bool,
    legacy_handler: String,
    execution: ExecutionReport,
}

#[derive(Serialize)]
struct ExecutionReport {
    status: String,
    elapsed_ns: u128,
    paths: u64,
    instructions: u64,
    bytes: u64,
    transfer_audit: Option<TransferSummary>,
    transfer_assertions: Option<TransferAssertions>,
    path_results: Vec<PathSummary>,
    candidates: Vec<CandidateSummary>,
}

#[derive(Serialize)]
struct TransferSummary {
    cancellations: u64,
    automatic_closes: u64,
    suspensions: u64,
    loop_summaries: u64,
    loop_allowance_before_exit: u64,
    unsupported_prefixes: u64,
}

#[derive(Serialize)]
struct TransferAssertions {
    unsupported_prefix_count_matches: bool,
    each_input_pause_was_cancelled: bool,
    each_loop_summary_has_pre_exit_allowance: bool,
    automatic_closes_do_not_exceed_suspensions: bool,
    all_hold: bool,
}

#[derive(Serialize)]
struct PathSummary {
    index: usize,
    end: String,
    at: SiteSummary,
    chain: Vec<SiteSummary>,
    conditions: Vec<ConditionSummary>,
    effects: Vec<EffectSummary>,
    player: String,
    final_tile: Option<TileSummary>,
    ticks: [u32; 2],
    ops: [u32; 2],
    world_reads_after_suspend: u32,
    modal: String,
    transfer_audit: TransferSummary,
    ints: Vec<String>,
    strings: Vec<String>,
}

#[derive(Clone, Serialize)]
struct SiteSummary {
    script: u32,
    script_name: Option<String>,
    pc: u32,
    source: String,
}
#[derive(Serialize)]
struct ConditionSummary {
    predicate: String,
    truth: bool,
    class: String,
    site: SiteSummary,
    choice: u32,
}

#[derive(Serialize)]
struct EffectSummary {
    effect: String,
    site: SiteSummary,
    ticks: [u32; 2],
}

#[derive(Serialize)]
struct CandidateSummary {
    path: usize,
    landing: Option<TileSummary>,
    covered: bool,
    selected: bool,
    conditions: Vec<ConditionSummary>,
    ticks: Option<[u32; 2]>,
    edge: Option<EdgeSummary>,
    rejection: Option<String>,
    blocked_by: Vec<RivalSummary>,
    last_move: Option<String>,
    world_reads_after_suspend: u32,
    members_allocation: bool,
    members_sources: Vec<String>,
}

#[derive(Clone, Serialize)]
struct RivalSummary {
    path: usize,
    end: String,
    site: SiteSummary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
struct TileSummary {
    x: i32,
    z: i32,
    level: i32,
}

#[derive(PartialEq, Eq, Serialize)]
struct EdgeSummary {
    kind: String,
    at: TileSummary,
    to: TileSummary,
    takeoff: Option<TileSummary>,
    player_delta: Option<TileSummary>,
    loc_id: i32,
    option: i32,
    ticks: i32,
    direction: Option<String>,
    open_loc_id: Option<i32>,
    skill_req: Vec<(i32, i32)>,
    item_req: Vec<(i32, i32)>,
    consumed_req: Vec<(i32, i32)>,
    item_returns: Vec<(i32, i32)>,
    quest_req: Vec<String>,
    varp_req: Vec<(i32, i32)>,
    worn_req: Vec<i32>,
    worn_all_req: Vec<i32>,
    forbidden_held: Vec<i32>,
    forbidden_worn: Vec<i32>,
    members_req: bool,
    wildy_cap: Option<i32>,
    quest_gates: Option<String>,
}

#[derive(Serialize)]
struct EdgeDiff {
    status: String,
    baseline: Option<EdgeSummary>,
    candidate: Option<EdgeSummary>,
    changed_fields: Vec<String>,
    loc_type: i32,
    placed_id: u32,
    stand: Option<TileSummary>,
    handler_source: Option<String>,
    last_move: Option<String>,
    blocked_by: Vec<RivalSummary>,
    world_reads_after_suspend: u32,
    members_allocation: bool,
    members_sources: Vec<String>,
}

#[derive(Default)]
struct RunPeaks {
    paths: Vec<EntryMeasurement>,
    instructions: Vec<EntryMeasurement>,
    bytes: Vec<EntryMeasurement>,
}

/// Real program, ordered base-world adapter, and non-mutating stage comparison.
pub(crate) struct NavShadow {
    program: Program,
    world: NavWorld,
    profile: EngineProfile,
    worn_slots: HashMap<i32, i32>,
    report: NavShadowReport,
    peaks: RunPeaks,
}

mod candidates;
mod conditions;
mod opened;
mod run;
mod summary;

use conditions::*;
use opened::*;
use summary::*;
