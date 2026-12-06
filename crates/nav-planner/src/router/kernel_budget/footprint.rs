//! Footprint edge processing: the transport edges indexed at an admissible
//! stand around the current node, plus the essence-mine portal returns.
use api::snapshot::WorldTile;

use super::expansion::charge_zone_landing;
use super::expansion::sequence_landing;
use super::expansion::Expansion;
use super::expansion::SequenceLanding;
use crate::collision::WorldCollision;
use crate::essence::EssenceSession;
use crate::essence::ESSENCE_MINE_PORTALS;
use crate::router::edge_relax::prefer_worn_slash_for_web;
use crate::router::entry_points::tile_in_any_avoid;
use crate::router::reconstruct::wildy_step_ok;
use crate::router::resources::Budget;
use crate::router::resources::SearchKey;
use crate::router::route_errors::INTERACT_RADIUS;
use crate::router::sync::work_unit;
use crate::transport::EdgeFacts;
use crate::transport::EdgeFactsRef;
use crate::transport::EdgeRef;
use crate::transport::OperateAction;
use crate::transport::TransportGraph;

/// Process one footprint edge indexed at an admissible stand around `cur`.
/// `Ok(true)` means the budget is spent and the search loop must stop;
/// `Ok(false)` means the edge was skipped; `Err(())` a blocked charge ran
/// out of budget.
async fn footprint_edge<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    collision: &WorldCollision,
    at: WorldTile,
    ei: u32,
) -> Result<bool, ()> {
    let ei = ei as usize;
    work_unit().await;
    let Some(edge) = admit_footprint_edge(run.graph, run.cur, at, ei) else {
        return Ok(false);
    };
    let sequence = run.graph.sequence_parts(edge);
    if !footprint_edge_open(run, collision, ei, edge, sequence) {
        return Ok(false);
    }
    let (takeoff, cost, to) = match footprint_crossing(run, edge, sequence).await {
        Ok(crossing) => crossing,
        Err(FootprintClosed::Skip) => return Ok(false),
        Err(FootprintClosed::Spent) => return Err(()),
    };
    finish_footprint_edge(run, edge, ei, takeoff, cost, to).await
}

/// The pre-crossing gates for footprint edge `ei` indexed at stand `at`:
/// an edge indexed away from `cur` needs the approach fact, and the index
/// must resolve to an edge. `None` means the edge is skipped.
fn admit_footprint_edge<'g>(
    graph: &'g TransportGraph,
    cur: WorldTile,
    at: WorldTile,
    ei: usize,
) -> Option<EdgeRef<'g>> {
    if at != cur && graph.approach(ei).is_some() {
        return None;
    }
    graph.edge(ei)
}

/// Pay the footprint crossing and relax the landing from `takeoff` to `to`.
/// `Ok(true)` means the budget is spent and the search loop must stop;
/// `Ok(false)` means the edge was skipped; `Err(())` a blocked charge ran
/// out of budget.
async fn finish_footprint_edge<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    edge: EdgeRef<'_>,
    ei: usize,
    takeoff: WorldTile,
    cost: f64,
    to: WorldTile,
) -> Result<bool, ()> {
    if !footprint_landing_clear(run, takeoff, to) {
        return Ok(false);
    }
    if charge_zone_landing(run, takeoff, to, edge).await? {
        return Ok(false);
    }
    let next = match pay_footprint_crossing(run, edge, to).await? {
        Some(next) => next,
        None => return Ok(false),
    };
    if let Err(stop) = run
        .relax_candidate(next, run.current_cost + cost, 1, ei)
        .await
    {
        *run.budget_spent = true;
        *run.budget_stop = stop;
        return Ok(true);
    }
    Ok(false)
}

/// Why a footprint edge's crossing could not be relaxed: `Skip` drops the
/// edge, `Spent` stops the search.
enum FootprintClosed {
    Skip,
    Spent,
}

/// The takeoff, cost and landing of one footprint edge: a proved sequence
/// crossing when the edge carries a sequence, otherwise the edge's own
/// landing from `cur`.
async fn footprint_crossing<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    edge: EdgeRef<'_>,
    sequence: Option<(&OperateAction, &[WorldTile], EdgeRef<'_>)>,
) -> Result<(WorldTile, f64, WorldTile), FootprintClosed> {
    let Some((action, path, crossing)) = sequence else {
        let Some(to) = edge.landing_from(run.cur) else {
            return Err(FootprintClosed::Skip);
        };
        return Ok((run.cur, f64::from(edge.ticks()), to));
    };
    match sequence_landing(run, action, path, edge, crossing).await {
        SequenceLanding::Crossed(takeoff, cost, to) => Ok((takeoff, cost, to)),
        SequenceLanding::Impassable => Err(FootprintClosed::Skip),
        SequenceLanding::Spent => Err(FootprintClosed::Spent),
    }
}

/// Pay the footprint edge's crossing and return the landed key. `None`
/// means the state refuses the hop and the edge is skipped; `Err(())` the
/// budget is spent and marked spent.
async fn pay_footprint_crossing<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    edge: EdgeRef<'_>,
    to: WorldTile,
) -> Result<Option<B::Key>, ()> {
    match run
        .resources
        .cross(
            run.current,
            EdgeFactsRef::Compact(edge),
            run.state,
            run.relax,
        )
        .await
    {
        Ok(Some(next)) => Ok(Some(next.at(to))),
        Ok(None) => Ok(None),
        Err(()) => {
            *run.budget_spent = true;
            Err(())
        }
    }
}

/// Whether footprint edge `ei` (reference `edge`, sequence parts `sequence`)
/// passes its pre-budget admission gates: admissibility from `cur`, the
/// sequence state requirement, carried resources and the worn-slash
/// preference.
fn footprint_edge_open<B: Budget>(
    run: &Expansion<'_, '_, '_, '_, '_, B>,
    collision: &WorldCollision,
    ei: usize,
    edge: EdgeRef<'_>,
    sequence: Option<(&OperateAction, &[WorldTile], EdgeRef<'_>)>,
) -> bool {
    if !run.graph.admissible_from(collision, ei, run.cur) {
        return false;
    }
    if let Some((action, ..)) = sequence {
        if run
            .state
            .state_value(action.var)
            .is_some_and(|value| value != action.from)
        {
            return false;
        }
    }
    if !run.resources.allowed(run.state, edge, run.relax) {
        return false;
    }
    !prefer_worn_slash_for_web(run.graph, edge, run.state, run.relax)
}

/// Whether the footprint edge landing `to`, taking off from `takeoff`, is
/// clear of avoid regions and wilderness constraints.
fn footprint_landing_clear<B: Budget>(
    run: &Expansion<'_, '_, '_, '_, '_, B>,
    takeoff: WorldTile,
    to: WorldTile,
) -> bool {
    if !run.avoid.is_empty()
        && tile_in_any_avoid(to, run.avoid)
        && !(if takeoff == run.cur {
            run.escaping
        } else {
            tile_in_any_avoid(takeoff, run.avoid)
        })
    {
        return false;
    }
    wildy_step_ok(run.graph, takeoff, to, run.allow_wilderness)
}

/// Relax the footprint edges and essence-mine portals around `cur`. `true`
/// means the budget is spent and the search loop must stop.
pub(super) async fn expand_footprint<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    collision: &WorldCollision,
    essence: Option<&EssenceSession>,
) -> bool {
    // Footprint edges are indexed at each admissible stand; process those
    // only at cur, not again through neighbouring index entries. Other
    // transports remain indexed at their radius-one target anchor.
    if !collision.standable(run.cur) {
        return false;
    }
    for dx in -INTERACT_RADIUS..=INTERACT_RADIUS {
        for dz in -INTERACT_RADIUS..=INTERACT_RADIUS {
            let at = WorldTile {
                x: run.cur.x + dx,
                z: run.cur.z + dz,
                level: run.cur.level,
            };
            for ei in run.graph.rows_at(at) {
                match footprint_edge(run, collision, at, ei).await {
                    Ok(true) => return true,
                    Ok(false) => {}
                    Err(()) => return true,
                }
            }
        }
    }
    // The essence-mine return: never packed — the pack carries
    // wizard → mine-pad entry edges only. When a session is
    // latched, each mine exit portal placement is relaxed from any
    // standable tile within the interact radius, landing on the
    // entry wizard's overworld anchor. Without a session the mine
    // is a sealed dead end, so `find` never treats it as a
    // corridor between arbitrary overworld tiles.
    if let Some(session) = essence {
        for (portal, &at) in ESSENCE_MINE_PORTALS.iter().enumerate() {
            work_unit().await;
            if let Err(stop) = run.relax_essence_portal(session, portal, at).await {
                *run.budget_spent = true;
                *run.budget_stop = stop;
                return true;
            }
        }
    }
    false
}
