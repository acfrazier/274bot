//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::Leg;
use super::route_errors::STEPS;
use super::search_options::CostModel;
use super::*;

/// Whether the search may move from `cur` onto `next`: without
/// `allow_wilderness` a non-wilderness node may not relax into a
/// wilderness tile (a walk step or a transport landing). Once inside the
/// wilderness the search walks freely — only the entry is gated. Membership
/// is the packed [`TransportGraph::wilderness`] table; empty zones gate
/// nothing.
#[inline]
pub(crate) fn wildy_step_ok(
    graph: &TransportGraph,
    cur: WorldTile,
    next: WorldTile,
    allow_wilderness: bool,
) -> bool {
    allow_wilderness || graph.wilderness.contains(cur) || !graph.wilderness.contains(next)
}

/// Return the component reachable from `origin` using baked client-style
/// walk steps within the requested Chebyshev radius. This deliberately omits
/// transports and validates its own origin so callers cannot turn it into an
/// unbounded or cross-plane flood.
pub fn local_step_component(
    collision: &WorldCollision,
    origin: WorldTile,
    radius: i32,
) -> HashSet<WorldTile> {
    let mut visited = HashSet::new();
    let r = radius.clamp(0, 104);
    if !collision.standable(origin) {
        return visited;
    }
    let mut queue = std::collections::VecDeque::from([origin]);
    visited.insert(origin);
    while let Some(cur) = queue.pop_front() {
        for d in STEPS {
            let next = WorldTile {
                x: cur.x + d.0,
                z: cur.z + d.1,
                level: origin.level,
            };
            if (next.x - origin.x).abs().max((next.z - origin.z).abs()) > r
                || next.level != origin.level
                || !collision.standable(next)
                || !step_ok(collision, cur, d)
                || !visited.insert(next)
            {
                continue;
            }
            queue.push_back(next);
        }
    }
    visited
}

/// Split the backtrack from `to` back to the entry-less origin into legs:
/// consecutive walk tiles collapse into one `Walk` leg per run, and each
/// transport edge is its own `Transport` leg. Returns `(legs, ticks)`
/// where `ticks` is the total: `(walk tiles − 1) × run rate` per walk leg
/// plus each transport edge's ticks.
pub(crate) fn reconstruct(
    to: WorldTile,
    came_from: &Predecessors,
    graph: &TransportGraph,
    model: CostModel,
    essence: Option<&EssenceSession>,
) -> (Vec<Leg>, f64) {
    came_from.reconstruct(to, graph, model, essence)
}

/// The running state of a packed backtrack reconstruction: the legs and
/// ticks collected so far and the walk run still open.
struct PackedReconstruction {
    legs_rev: Vec<Leg>,
    walk_rev: Vec<WorldTile>,
    ticks: f64,
}

/// Close the open walk run as one `Walk` leg, costing it at the run rate.
fn close_walk_run(reconstruction: &mut PackedReconstruction, model: CostModel) {
    reconstruction.ticks += walk_ticks(&reconstruction.walk_rev, model);
    reconstruction.walk_rev.reverse();
    reconstruction.legs_rev.push(Leg::Walk {
        tiles: std::mem::take(&mut reconstruction.walk_rev),
    });
}

/// Start a new walk run at the backtrack's current tile.
fn start_walk_run(reconstruction: &mut PackedReconstruction, tile: WorldTile) {
    reconstruction.walk_rev = vec![tile];
}

/// Append one owned transport edge as its own `Transport` leg.
fn push_transport_leg(reconstruction: &mut PackedReconstruction, edge: TransportEdge) {
    reconstruction.ticks += edge.ticks as f64;
    reconstruction.legs_rev.push(Leg::Transport {
        edge: std::sync::Arc::new(edge),
    });
}

/// The sequence legs one transport backtrace step appends after its owned
/// edge: the action's walk path and the operate leg, when the edge carries
/// a sequence.
fn push_sequence_legs(
    reconstruction: &mut PackedReconstruction,
    sequence: Option<(&OperateAction, &[WorldTile], EdgeRef<'_>)>,
    model: CostModel,
) {
    if let Some((action, path, _)) = sequence {
        reconstruction.ticks += f64::from(action.ticks) + walk_ticks(path, model);
        reconstruction.legs_rev.push(Leg::Walk {
            tiles: path.to_vec(),
        });
        reconstruction.legs_rev.push(Leg::Operate {
            action: Box::new(action.clone()),
        });
    }
}

/// One owned transport edge with the sequence parts it carries: the owned
/// crossing edge (its landing retargeted to the backtrace tile when the
/// edge moves the player) and the sequence parts.
struct TransportTraceStep<'a> {
    edge: TransportEdge,
    sequence: Option<(&'a OperateAction, &'a [WorldTile], EdgeRef<'a>)>,
}

/// Locate one edge backtrace step's owned edge and sequence parts.
fn transport_trace_step(
    graph: &TransportGraph,
    tile: WorldTile,
    index: usize,
) -> TransportTraceStep<'_> {
    let row = graph.edge(index).expect("edge index in range");
    let sequence = graph.sequence_parts(row);
    let mut edge = sequence.map_or(row, |(_, _, crossing)| crossing).to_owned();
    if edge.player_delta().is_some() {
        edge.to = tile;
    }
    TransportTraceStep { edge, sequence }
}

pub(crate) fn reconstruct_packed(
    came_from: &Predecessors,
    to: WorldTile,
    graph: &TransportGraph,
    model: CostModel,
    essence: Option<&EssenceSession>,
) -> (Vec<Leg>, f64) {
    let mut trace = came_from
        .backtrace(to)
        .expect("successful search retains the target predecessor");
    let mut reconstruction = PackedReconstruction {
        legs_rev: Vec::new(),
        walk_rev: vec![to],
        ticks: 0.0,
    };
    while let Some(step) = trace.next() {
        match step {
            BacktraceStep::Walk { .. } => reconstruction.walk_rev.push(trace.current_tile()),
            BacktraceStep::Transport { tile, index } => {
                close_walk_run(&mut reconstruction, model);
                let step = transport_trace_step(graph, tile, index);
                push_transport_leg(&mut reconstruction, step.edge);
                push_sequence_legs(&mut reconstruction, step.sequence, model);
                start_walk_run(&mut reconstruction, trace.current_tile());
            }
            BacktraceStep::Teleport { index, .. } => {
                close_walk_run(&mut reconstruction, model);
                let edge = graph
                    .teleport(index)
                    .expect("teleport index in range")
                    .to_owned();
                push_transport_leg(&mut reconstruction, edge);
                start_walk_run(&mut reconstruction, trace.current_tile());
            }
            BacktraceStep::EssenceReturn { portal, .. } => {
                close_walk_run(&mut reconstruction, model);
                let session = essence.expect("essence return implies a latched session");
                let edge =
                    crate::essence::essence_return_edge(ESSENCE_MINE_PORTALS[portal], session);
                push_transport_leg(&mut reconstruction, edge);
                start_walk_run(&mut reconstruction, trace.current_tile());
            }
        }
    }
    close_walk_run(&mut reconstruction, model);
    reconstruction.legs_rev.reverse();
    (reconstruction.legs_rev, reconstruction.ticks)
}

/// The tick cost of one collapsed walk leg: `tiles.len() − 1` steps at the
/// model's run rate (the origin tile is stood on, not walked to).
pub(crate) fn walk_ticks(tiles: &[WorldTile], model: CostModel) -> f64 {
    tiles.len().saturating_sub(1) as f64 * model.run_per_step
}
