//! Release-time reachability atlas: movement components, closures, stands.

mod closures;
mod components;
mod grid;
mod joins;
mod labels;
mod paint;
mod placements;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

use api::obj_names::LocDefs;
use api::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::pack::PackError;
use nav_planner::reachability::{
    AtlasTables, ClosureRun, ConditionalJoin, CoverageRow, ExceptionalTransition, ReachabilityAtlas,
};
use nav_planner::transport::TransportGraphBuilder as TransportGraph;

use crate::GenerationError;

pub(crate) use placements::operable_stand_candidates;

/// Bake the complete v18 atlas for `collision` and `graph`.
pub fn bake_atlas(
    collision: &WorldCollision,
    graph: &TransportGraph,
    maps_dir: &Path,
    loc_defs: &LocDefs,
) -> Result<ReachabilityAtlas, GenerationError> {
    bake_atlas_inner(collision, graph, maps_dir, loc_defs)
        .map_err(|source| GenerationError::PackEncodeFailed { source })
}

/// The movement-component phase results: labels, component sizes and the
/// movement closure tables.
struct MovementPhase {
    labels: Vec<u32>,
    base_sizes: Box<[u32]>,
    movement_adj: Vec<BTreeSet<u32>>,
    closure_offsets: Box<[u32]>,
    closure_runs: Box<[ClosureRun]>,
}

/// The condensed transport phase results: coverage and exceptional landings,
/// the base-to-condensed table, transport closures and the condensed
/// conditional joins.
struct TransportPhase {
    coverage: Box<[CoverageRow]>,
    exceptional: Box<[ExceptionalTransition]>,
    base_to_condensed: Box<[u32]>,
    closure_offsets: Box<[u32]>,
    closure_runs: Box<[ClosureRun]>,
    conditional_offsets: Box<[u32]>,
    conditional_joins: Box<[ConditionalJoin]>,
}

/// Scan the standable cells, label the movement components and build the
/// movement closure tables.
fn bake_movement_phase(
    collision: &WorldCollision,
    n: usize,
    at: &dyn Fn(usize) -> WorldTile,
    idx: &dyn Fn(WorldTile) -> Option<usize>,
    started: &Instant,
) -> Result<MovementPhase, PackError> {
    eprintln!("nav-pack: atlas: scanning {n} cells");
    let (dense, cells) = grid::scan_standable(collision, n, at);
    eprintln!(
        "nav-pack: atlas: {} walkable tiles in {:?}",
        cells.len(),
        started.elapsed()
    );
    let labels = components::movement_labels(collision, &cells, &dense, at, idx)?;
    let base_count = labels.iter().copied().max().unwrap_or(0);
    eprintln!(
        "nav-pack: atlas: {base_count} movement components in {:?}",
        started.elapsed()
    );
    let base_sizes = grid::base_sizes(&labels, base_count).into_boxed_slice();
    let movement_adj = grid::movement_adjacency(collision, &cells, &labels, at, idx, base_count);
    eprintln!(
        "nav-pack: atlas: computing movement closures for {} components after {:?}",
        movement_adj.len(),
        started.elapsed()
    );
    let (closure_offsets, closure_runs) = closures::closures_from_adj(&movement_adj)?;
    eprintln!(
        "nav-pack: atlas: movement closures done in {:?}",
        started.elapsed()
    );
    Ok(MovementPhase {
        labels,
        base_sizes,
        movement_adj,
        closure_offsets,
        closure_runs,
    })
}

/// Join the graph edges into the condensed level and build the transport
/// closure tables over it.
fn bake_transport_phase(
    collision: &WorldCollision,
    graph: &TransportGraph,
    movement: &MovementPhase,
    idx: &dyn Fn(WorldTile) -> Option<usize>,
    started: &Instant,
) -> Result<TransportPhase, PackError> {
    // Condensed components condense movement and unconditional transport arcs
    // together (contract "Graph payload"): a one-way step between two movement
    // components is a directed arc of the condensed level too.
    let mut joins = joins::join_phase(
        collision,
        graph,
        &movement.labels,
        idx,
        &movement.movement_adj,
    )?;
    joins.coverage.sort_by_key(|row| (row.tile, row.reason));
    joins.coverage.dedup_by_key(|row| (row.tile, row.reason));

    let base_to_condensed = components::scc_ids(&joins.uncond_adj);
    let condensed_count = base_to_condensed
        .iter()
        .copied()
        .max()
        .map_or(0, |id| id + 1);
    let condensed_adj = components::condensed_adjacency(
        &joins.uncond_adj,
        &base_to_condensed,
        condensed_count as usize,
    );
    eprintln!(
        "nav-pack: atlas: computing transport closures for {} condensed components after {:?}",
        condensed_adj.len(),
        started.elapsed()
    );
    let (closure_offsets, closure_runs) = closures::closures_from_adj(&condensed_adj)?;
    eprintln!(
        "nav-pack: atlas: transport closures done in {:?}",
        started.elapsed()
    );
    let (conditional_offsets, conditional_joins) = joins::condensed_conditionals(
        joins.conditional,
        &base_to_condensed,
        condensed_count as usize,
    );
    Ok(TransportPhase {
        coverage: joins.coverage.into_boxed_slice(),
        exceptional: joins.exceptional.into_boxed_slice(),
        base_to_condensed: base_to_condensed.into_boxed_slice(),
        closure_offsets,
        closure_runs,
        conditional_offsets: conditional_offsets.into_boxed_slice(),
        conditional_joins: conditional_joins.into_boxed_slice(),
    })
}

fn bake_atlas_inner(
    collision: &WorldCollision,
    graph: &TransportGraph,
    maps_dir: &Path,
    loc_defs: &LocDefs,
) -> Result<ReachabilityAtlas, PackError> {
    let plane = collision
        .width
        .checked_mul(collision.height)
        .ok_or_else(|| PackError::BadLength("atlas plane size overflows".into()))?;
    let n = plane
        .checked_mul(4)
        .ok_or_else(|| PackError::BadLength("atlas cell count overflows".into()))?;
    let idx = grid::cell_indexer(collision, plane);
    let at = grid::tile_at(collision, plane);

    let started = Instant::now();
    let movement = bake_movement_phase(collision, n, &at, &idx, &started)?;
    let transport = bake_transport_phase(collision, graph, &movement, &idx, &started)?;

    // Templates name base components (`landing_base`, `source_base`), as the
    // contract's tables do. Consumers map them through the base-to-condensed
    // table.
    let teleports = joins::teleport_templates(graph, &movement.labels, &idx);

    // Each essence-mine portal is a session source (see `portal_sources`).
    let sessions = joins::essence_sessions(&movement.labels, &idx)?;

    eprintln!(
        "nav-pack: atlas: baking placements after {:?}",
        started.elapsed()
    );
    let (placements, stands) =
        placements::bake_placements(collision, maps_dir, loc_defs, &movement.labels, &idx)?;
    eprintln!(
        "nav-pack: atlas: {} placements, {} stands in {:?}",
        placements.len(),
        stands.len(),
        started.elapsed()
    );

    let compact = graph.clone().build_indexed(collision);
    let paint = paint::bake_paint(collision, &compact, n, &at);
    let label_tables = labels::encode_labels(collision, &movement.labels)?;

    let atlas = ReachabilityAtlas::from_bake(
        collision,
        AtlasTables {
            chunks: label_tables.chunks,
            palette: label_tables.palette,
            indexes: label_tables.indexes,
            coverage: transport.coverage,
            exceptional: transport.exceptional,
            legacy_paint: paint.legacy_paint.into_boxed_slice(),
            scatter: paint.scatter.into_boxed_slice(),
            base_to_condensed: transport.base_to_condensed,
            base_sizes: movement.base_sizes,
            movement_offsets: movement.closure_offsets,
            movement_runs: movement.closure_runs,
            transport_offsets: transport.closure_offsets,
            transport_runs: transport.closure_runs,
            conditional_offsets: transport.conditional_offsets,
            conditional_joins: transport.conditional_joins,
            teleports: teleports.into_boxed_slice(),
            sessions: sessions.into_boxed_slice(),
            placements,
            stands,
        },
    )?;
    // The reader refuses an atlas that breaks these invariants, so the baker
    // refuses to publish one.
    atlas.validate(collision, &compact)?;
    Ok(atlas)
}
