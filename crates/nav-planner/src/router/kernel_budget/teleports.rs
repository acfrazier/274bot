//! Relax the any-tile teleport layer: every teleport edge leaves from the
//! current node, wherever it is.
use super::expansion::charge_zone_landing;
use super::expansion::Expansion;
use crate::router::entry_points::tile_in_any_avoid;
use crate::router::reconstruct::wildy_step_ok;
use crate::router::resources::Budget;
use crate::router::resources::SearchKey;
use crate::router::sync::work_unit;
use crate::transport::EdgeFacts;
use crate::transport::EdgeFactsRef;
use crate::transport::EdgeRef;
use crate::transport::TransportGraph;

/// Relax the any-tile teleport layer from `cur`. `true` means the budget is
/// spent and the search loop must stop.
pub(super) async fn expand_teleports<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    allowed_teleports: &[usize],
) -> bool {
    // The any-tile teleport layer: every teleport edge leaves from the
    // current node, wherever it is. The landing is trusted like every
    // other transport `to` (no walkability filter — the content
    // declares it).
    if allowed_teleports.is_empty() {
        return false;
    }
    let wildy_level = run.graph.wilderness.level(run.cur);
    for &ti in allowed_teleports {
        work_unit().await;
        let edge = run.graph.teleport(ti).expect("teleport index in range");
        if !teleport_open(run, edge, wildy_level) {
            continue;
        }
        match charge_zone_landing(run, run.cur, edge.to(), edge).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(()) => return true,
        }
        let next = match run
            .resources
            .cross(
                run.current,
                EdgeFactsRef::Compact(edge),
                run.state,
                run.relax,
            )
            .await
        {
            Ok(Some(next)) => next.at(edge.to()),
            Ok(None) => continue,
            Err(()) => {
                *run.budget_spent = true;
                return true;
            }
        };
        if let Err(stop) = run
            .relax_candidate(next, run.current_cost + edge.ticks() as f64, 2, ti)
            .await
        {
            *run.budget_spent = true;
            *run.budget_stop = stop;
            return true;
        }
    }
    false
}

/// Whether teleport `edge` can be relaxed from `cur`: its takeoff is `cur`
/// or absent, its landing is clear of avoid regions unless escaping, and
/// the wilderness level admits the landing.
fn teleport_open<B: Budget>(
    run: &Expansion<'_, '_, '_, '_, '_, B>,
    edge: EdgeRef<'_>,
    wildy_level: i32,
) -> bool {
    if edge.takeoff().is_some_and(|takeoff| takeoff != run.cur) {
        return false;
    }
    if !run.avoid.is_empty() && !run.escaping && tile_in_any_avoid(edge.to(), run.avoid) {
        return false;
    }
    wildy_step_ok(run.graph, run.cur, edge.to(), run.allow_wilderness)
        && TransportGraph::teleport_legal_at_level(wildy_level, edge)
}
