//! Relax the any-tile teleport layer: every teleport edge leaves from the
//! current node, wherever it is.
use super::expansion::charge_blocked_frontier;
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
#[inline]
pub(super) async fn expand_teleports<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    allowed_teleports: &[usize],
) -> bool {
    if allowed_teleports.is_empty() {
        return false;
    }
    let sync_mode = run.sync_mode;
    let wildy_level = run.graph.wilderness.level(run.cur);
    for &ti in allowed_teleports {
        if !sync_mode {
            work_unit().await;
        }
        let edge = run.graph.teleport(ti).expect("teleport index in range");
        if !teleport_open(run, edge, wildy_level) {
            continue;
        }
        let next = match teleport_next_key(run, edge).await {
            Ok(Some(next)) => next,
            Ok(None) => continue,
            Err(()) => return true,
        };
        let cost = run.current_cost + edge.ticks() as f64;
        let relaxed = match run.relax_candidate_sync(next, cost, 2, ti) {
            Ok(true) => Ok(()),
            Ok(false) => run.relax_candidate(next, cost, 2, ti).await,
            Err(stop) => Err(stop),
        };
        if let Err(stop) = relaxed {
            *run.budget_spent = true;
            *run.budget_stop = stop;
            return true;
        }
    }
    false
}

/// Apply zone landing and resource crossing checks for a teleport edge.
/// `Ok(None)` skips the edge; `Err(())` signals budget exhaustion.
#[inline(always)]
async fn teleport_next_key<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    edge: EdgeRef<'_>,
) -> Result<Option<B::Key>, ()> {
    if let Some(filter) = run.zones {
        let mut blocked =
            filter.blocking_transition_at(&run.graph.wilderness, run.cur, edge.to(), &|| {
                run.goals.is_target(edge.to())
            });
        if let Some(first) = blocked.next() {
            if charge_blocked_frontier(run, edge, std::iter::once(first).chain(blocked))
                .await
                .is_err()
            {
                return Err(());
            }
            return Ok(None);
        }
    }
    if !B::METERED {
        return Ok(Some(run.current.at(edge.to())));
    }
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
        Ok(Some(next)) => Ok(Some(next.at(edge.to()))),
        Ok(None) => Ok(None),
        Err(()) => {
            *run.budget_spent = true;
            Err(())
        }
    }
}

/// Whether teleport `edge` can be relaxed from `cur`: its takeoff is `cur`
/// or absent, its landing is clear of avoid regions unless escaping, and
/// the wilderness level admits the landing.
#[inline]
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
