//! Transport joins: how graph edges connect movement components, the
//! condensed-component tables, teleport templates and essence sessions.

use std::collections::BTreeSet;

use api::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::essence::{essence_session_for_wizard, ESSENCE_MINE_PORTALS};
use nav_planner::pack::{pack_tile_key, PackError};
use nav_planner::reachability::{
    ConditionalJoin, CoverageRow, ExceptionalTransition, SessionTemplate, TeleportTemplate,
    COVERAGE_EXCEPTIONAL_LANDING, COVERAGE_UNMATCHED_JOIN, SESSION_ESSENCE_EXIT,
};
use nav_planner::router::INTERACT_RADIUS;
use nav_planner::transport::{TransportEdge, TransportGraphBuilder as TransportGraph};

use super::components::label_of;

/// The join phase results: unconditional arcs over the base components,
/// conditional joins, coverage rows and exceptional landings.
pub(super) struct JoinPhase {
    pub(super) uncond_adj: Vec<BTreeSet<u32>>,
    pub(super) conditional: Vec<(u32, ConditionalJoin)>,
    pub(super) coverage: Vec<CoverageRow>,
    pub(super) exceptional: Vec<ExceptionalTransition>,
}

enum JoinResult {
    Missing,
    Pairs(Vec<(u32, u32)>),
}

/// One edge's join inputs: the graph being joined and the label view.
struct JoinCtx<'a> {
    graph: &'a TransportGraph,
    labels: &'a [u32],
    idx: &'a dyn Fn(WorldTile) -> Option<usize>,
}

fn is_unconditional(edge: &TransportEdge) -> bool {
    edge.skill_req.is_empty()
        && edge.item_req.is_empty()
        && edge.consumed_req.is_empty()
        && edge.item_returns.is_empty()
        && edge.quest_req.is_empty()
        && edge.varp_req.is_empty()
        && edge.worn_req.is_empty()
        && edge.worn_all_req.is_empty()
        && edge.forbidden_held.is_empty()
        && edge.forbidden_worn.is_empty()
        && !edge.members_req
        && edge.wildy_cap.is_none()
        && edge.quest_gates.is_none()
        && edge
            .extra
            .as_ref()
            .is_none_or(|extra| extra.conditions.is_empty())
}

/// Join every graph edge into the condensed level: unconditional arcs into
/// `uncond_adj`, conditional joins into `conditional`, unmatched landings
/// and unreachable takeoffs into `coverage`/`exceptional`.
pub(super) fn join_phase(
    collision: &WorldCollision,
    graph: &TransportGraph,
    labels: &[u32],
    idx: &dyn Fn(WorldTile) -> Option<usize>,
    movement_adj: &[BTreeSet<u32>],
) -> Result<JoinPhase, PackError> {
    let mut uncond_adj = movement_adj.to_vec();
    let mut conditional = Vec::<(u32, ConditionalJoin)>::new();
    let mut coverage = Vec::new();
    let mut exceptional = Vec::new();
    let ctx = JoinCtx { graph, labels, idx };
    for (edge_index, edge) in graph.edges.iter().enumerate() {
        let joined = join_edge(collision, edge_index, edge, &ctx, &mut exceptional)?;
        match joined {
            JoinResult::Missing => {
                record_unmatched_join(edge, edge_index, &mut exceptional, &mut coverage)?;
            }
            JoinResult::Pairs(pairs) => {
                record_join_pairs(pairs, edge, edge_index, &mut uncond_adj, &mut conditional);
            }
        }
    }
    Ok(JoinPhase {
        uncond_adj,
        conditional,
        coverage,
        exceptional,
    })
}

/// Name an edge whose takeoff reaches no labelled component as unmatched,
/// on both its anchor and its landing.
fn record_unmatched_join(
    edge: &TransportEdge,
    edge_index: usize,
    exceptional: &mut Vec<ExceptionalTransition>,
    coverage: &mut Vec<CoverageRow>,
) -> Result<(), PackError> {
    // No admissible takeoff reaches a labelled component. Name the
    // edge's landing as well as its anchor, so a consumer can limit
    // "no complete negative" to the goals the landing serves.
    let landing = edge.landing_from(edge.at).unwrap_or(edge.to);
    exceptional.push(ExceptionalTransition {
        source: pack_tile_key(edge.at)?,
        destination: pack_tile_key(landing)?,
        edge: edge_index as u32,
        reason: COVERAGE_UNMATCHED_JOIN,
    });
    coverage.push(CoverageRow {
        tile: pack_tile_key(edge.at)?,
        reason: COVERAGE_UNMATCHED_JOIN,
    });
    Ok(())
}

/// Record one admissible takeoff pair: unconditional edges grow the
/// condensed adjacency, conditional edges are collected for the join table.
fn record_join_pairs(
    pairs: Vec<(u32, u32)>,
    edge: &TransportEdge,
    edge_index: usize,
    uncond_adj: &mut [BTreeSet<u32>],
    conditional: &mut Vec<(u32, ConditionalJoin)>,
) {
    for (src, dst) in pairs {
        if is_unconditional(edge) {
            uncond_adj[src as usize].insert(dst);
        } else {
            conditional.push((
                src,
                ConditionalJoin {
                    destination: dst,
                    edge: edge_index as u32,
                },
            ));
        }
    }
}

/// The component pairs one edge admits, plus the exceptional landings its
/// unreachable takeoffs name.
fn join_edge(
    collision: &WorldCollision,
    edge_index: usize,
    edge: &TransportEdge,
    ctx: &JoinCtx<'_>,
    exceptional: &mut Vec<ExceptionalTransition>,
) -> Result<JoinResult, PackError> {
    let (min, max) = ctx.graph.takeoff_bounds(edge_index);
    let mut pairs = Vec::new();
    for x in min.x..=max.x {
        for z in min.z..=max.z {
            let from = WorldTile {
                x,
                z,
                level: min.level,
            };
            if !ctx.graph.admissible_from(collision, edge_index, from) {
                continue;
            }
            let Some(to) = edge.landing_from(from) else {
                continue;
            };
            let Some(fi) = (ctx.idx)(from) else {
                continue;
            };
            let Some(src) = label_of(ctx.labels, fi) else {
                continue;
            };
            match (ctx.idx)(to).and_then(|ti| label_of(ctx.labels, ti)) {
                Some(dst) => pairs.push((src, dst)),
                None => {
                    exceptional.push(ExceptionalTransition {
                        source: pack_tile_key(from)?,
                        destination: pack_tile_key(to)?,
                        edge: edge_index as u32,
                        reason: COVERAGE_EXCEPTIONAL_LANDING,
                    });
                }
            }
        }
    }
    if pairs.is_empty() && exceptional.iter().all(|row| row.edge != edge_index as u32) {
        Ok(JoinResult::Missing)
    } else {
        Ok(JoinResult::Pairs(pairs))
    }
}

/// The conditional-join tables over the condensed components: sorted,
/// deduplicated joins with their offset index.
pub(super) fn condensed_conditionals(
    conditional: Vec<(u32, ConditionalJoin)>,
    condensed: &[u32],
    condensed_count: usize,
) -> (Vec<u32>, Vec<ConditionalJoin>) {
    let mut cond_by_src = vec![Vec::<ConditionalJoin>::new(); condensed_count];
    for (src_base, join) in conditional {
        let src = condensed[src_base as usize];
        cond_by_src[src as usize].push(ConditionalJoin {
            destination: condensed[join.destination as usize],
            edge: join.edge,
        });
    }
    let mut conditional_offsets = vec![0u32];
    let mut conditional_joins = Vec::new();
    for joins in &mut cond_by_src {
        joins.sort_by_key(|j| (j.destination, j.edge));
        joins.dedup_by_key(|j| (j.destination, j.edge));
        conditional_joins.extend_from_slice(joins);
        conditional_offsets.push(conditional_joins.len() as u32);
    }
    (conditional_offsets, conditional_joins)
}

/// The teleport templates: each teleport's landing component, named through
/// the base-to-condensed table its consumers apply.
pub(super) fn teleport_templates(
    graph: &TransportGraph,
    labels: &[u32],
    idx: &dyn Fn(WorldTile) -> Option<usize>,
) -> Vec<TeleportTemplate> {
    // Templates name base components (`landing_base`, `source_base`), as the
    // contract's tables do. Consumers map them through the base-to-condensed
    // table.
    let mut teleports = Vec::new();
    for (i, edge) in graph.teleports.iter().enumerate() {
        let landing = edge.landing_from(edge.at).unwrap_or(edge.to);
        let (landing_base, reason) = match idx(landing).and_then(|i| label_of(labels, i)) {
            Some(base) => (base, 0),
            None => (0, COVERAGE_UNMATCHED_JOIN),
        };
        teleports.push(TeleportTemplate {
            teleport: i as u32,
            landing_base,
            reason,
        });
    }
    teleports
}

/// Components a portal can be operated from. The portal loc blocks its own
/// tile, so that tile has no label. The router relaxes the hop from every
/// standable tile within `INTERACT_RADIUS` of the portal
/// (`ReverseClosure::admit_takeoffs`), so the sources are the distinct
/// labelled components among those tiles. `[None]` means no neighbour is
/// labelled: the template is then an unmatched session, not a source of 0.
fn portal_sources(
    portal: WorldTile,
    labels: &[u32],
    idx: &dyn Fn(WorldTile) -> Option<usize>,
) -> Vec<Option<u32>> {
    let mut sources = BTreeSet::new();
    for dx in -INTERACT_RADIUS..=INTERACT_RADIUS {
        for dz in -INTERACT_RADIUS..=INTERACT_RADIUS {
            let near = WorldTile {
                x: portal.x + dx,
                z: portal.z + dz,
                level: portal.level,
            };
            if let Some(base) = idx(near).and_then(|i| label_of(labels, i)) {
                sources.insert(base);
            }
        }
    }
    if sources.is_empty() {
        vec![None]
    } else {
        sources.into_iter().map(Some).collect()
    }
}

/// The essence-mine session templates: each portal is a session source (see
/// `portal_sources`), paired with every wizard exit from it.
pub(super) fn essence_sessions(
    labels: &[u32],
    idx: &dyn Fn(WorldTile) -> Option<usize>,
) -> Result<Vec<SessionTemplate>, PackError> {
    let mut sessions = Vec::new();
    for &portal in ESSENCE_MINE_PORTALS {
        let sources = portal_sources(portal, labels, idx);
        for npc in [553, 300, 462, 844, 171] {
            let Some(session) = essence_session_for_wizard(npc) else {
                continue;
            };
            let landing_base = idx(session.return_tile).and_then(|i| label_of(labels, i));
            for &source_base in &sources {
                let reason = if source_base.is_none() || landing_base.is_none() {
                    COVERAGE_UNMATCHED_JOIN
                } else {
                    0
                };
                sessions.push(SessionTemplate {
                    kind: SESSION_ESSENCE_EXIT,
                    source_base: source_base.unwrap_or(0),
                    landing_base: landing_base.unwrap_or(0),
                    source_tile: pack_tile_key(portal)?,
                    landing_tile: pack_tile_key(session.return_tile)?,
                    selector: npc as u32,
                    reason,
                });
            }
        }
    }
    Ok(sessions)
}
