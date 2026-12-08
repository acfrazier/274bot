//! The state one kernel expansion phase relaxes candidates into, plus the
//! crossing charge and sequence-landing helpers the expansion phases share.
use api_read::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::essence::EssenceSession;
use crate::essence::ESSENCE_MINE_EXIT_TICKS;
use crate::movement::step_ok;
use crate::router::edge_relax::Relax;
use crate::router::entry_points::tile_in_any_avoid;
use crate::router::goals::Goals;
use crate::router::goals::SearchStop;
use crate::router::kernel::relax_packed;
use crate::router::kernel::PackedCandidate;
use crate::router::reconstruct::walk_ticks;
use crate::router::reconstruct::wildy_step_ok;
use crate::router::resources::Budget;
use crate::router::resources::PackedMinMaxHeap;
use crate::router::resources::PackedSearchTable;
use crate::router::resources::SearchKey;
use crate::router::route_errors::INTERACT_RADIUS;
use crate::router::route_errors::STEPS;
use crate::router::search_options::AvoidRect;
use crate::router::search_options::CostModel;
use crate::router::sync::work_unit;
use crate::transport::EdgeFacts;
use crate::transport::EdgeFactsRef;
use crate::transport::EdgeRef;
use crate::transport::OperateAction;
use crate::transport::TransportGraph;
use crate::world_state::WorldState;
use crate::zones::ZoneFilter;

/// The state one kernel expansion phase relaxes candidates into.
pub(super) struct Expansion<'a, 'zr, 'zi, 'gr, 'gl, B: Budget> {
    pub(super) table: &'a mut PackedSearchTable,
    pub(super) heap: &'a mut PackedMinMaxHeap,
    pub(super) goals: &'gr mut Goals<'gl>,
    pub(super) resources: &'a mut B,
    pub(super) graph: &'a TransportGraph,
    pub(super) state: &'a WorldState,
    pub(super) avoid: &'a [AvoidRect],
    pub(super) zones: Option<&'zr ZoneFilter<'zi>>,
    pub(super) relax: Relax,
    pub(super) allow_wilderness: bool,
    pub(super) model: CostModel,
    pub(super) maximum_table_capacity: usize,
    pub(super) pending_limit: usize,
    pub(super) pending_after_limit: &'a mut bool,
    pub(super) budget_spent: &'a mut bool,
    pub(super) budget_stop: &'a mut SearchStop,
    pub(super) current: B::Key,
    pub(super) current_cost: f64,
    pub(super) node_id: u32,
    pub(super) cur: WorldTile,
    pub(super) escaping: bool,
    pub(super) sync_mode: bool,
}

impl<B: Budget> Expansion<'_, '_, '_, '_, '_, B> {
    /// Relax one packed candidate synchronously when in sync mode and under
    /// `pending_limit`. Returns `Ok(false)` to fall back to `relax_candidate`.
    #[inline(always)]
    pub(super) fn relax_candidate_sync(
        &mut self,
        key: B::Key,
        cost: f64,
        action: u8,
        action_index: usize,
    ) -> Result<bool, SearchStop> {
        if !self.sync_mode {
            return Ok(false);
        }
        crate::router::kernel::relax_packed_sync::<B>(
            self.table,
            self.heap,
            self.maximum_table_capacity,
            PackedCandidate {
                key,
                cost,
                parent: self.node_id,
                action,
                action_index,
            },
            self.pending_limit,
            self.pending_after_limit,
        )
    }

    /// Relax one packed candidate into the record table and heap. The stop
    /// reason surfaces when the budget or table capacity is exhausted.
    #[inline(always)]
    pub(super) fn relax_candidate(
        &mut self,
        key: B::Key,
        cost: f64,
        action: u8,
        action_index: usize,
    ) -> impl std::future::Future<Output = Result<(), SearchStop>> + '_ {
        relax_packed::<B>(
            self.table,
            self.heap,
            self.maximum_table_capacity,
            PackedCandidate {
                key,
                cost,
                parent: self.node_id,
                action,
                action_index,
            },
            self.pending_limit,
            self.pending_after_limit,
        )
    }

    /// Relax the essence-mine return from `cur` through `portal`, when the
    /// session latches a mine exit near this tile.
    pub(super) async fn relax_essence_portal(
        &mut self,
        session: &EssenceSession,
        portal: usize,
        at: WorldTile,
    ) -> Result<(), SearchStop> {
        if self.cur.level != at.level
            || (self.cur.x - at.x).abs().max((self.cur.z - at.z).abs()) > INTERACT_RADIUS
        {
            return Ok(());
        }
        if !self.avoid.is_empty()
            && !self.escaping
            && tile_in_any_avoid(session.return_tile, self.avoid)
        {
            return Ok(());
        }
        if !wildy_step_ok(
            self.graph,
            self.cur,
            session.return_tile,
            self.allow_wilderness,
        ) {
            return Ok(());
        }
        if let Some(filter) = self.zones {
            let mut blocked = filter.blocking_transition_at(
                &self.graph.wilderness,
                self.cur,
                session.return_tile,
                &|| self.goals.is_target(session.return_tile),
            );
            if let Some(first) = blocked.next() {
                self.goals
                    .record_blockers(std::iter::once(first).chain(blocked))
                    .await;
                return Ok(());
            }
        }
        self.relax_candidate(
            self.current.at(session.return_tile),
            self.current_cost + ESSENCE_MINE_EXIT_TICKS as f64,
            3,
            portal,
        )
        .await
    }
}

/// Charge a frontier crossing that a zone gate blocks: pay the hop when the
/// goal shape is a frontier, recording the gates then. `Err(())` means the
/// budget is spent and the search loop must stop.
pub(super) async fn charge_blocked_frontier<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    edge: EdgeRef<'_>,
    blockers: impl Iterator<Item = u16>,
) -> Result<(), ()> {
    if !run.goals.is_frontier() {
        return Ok(());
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
        Ok(Some(_)) => {
            run.goals.record_blockers(blockers).await;
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(()) => {
            *run.budget_spent = true;
            Err(())
        }
    }
}

/// Charge the zone gate that blocks the landing `to` from `takeoff`, when
/// the state blocks it. `true` means a gate blocked the landing and the
/// charge settled; `Err(())` means the budget is spent and the search loop
/// must stop.
#[inline]
pub(super) async fn charge_zone_landing<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    takeoff: WorldTile,
    to: WorldTile,
    edge: EdgeRef<'_>,
) -> Result<bool, ()> {
    let Some(filter) = run.zones else {
        return Ok(false);
    };
    let mut blocked = filter.blocking_transition_at(&run.graph.wilderness, takeoff, to, &|| {
        run.goals.is_target(to)
    });
    let Some(first) = blocked.next() else {
        return Ok(false);
    };
    if charge_blocked_frontier(run, edge, std::iter::once(first).chain(blocked))
        .await
        .is_err()
    {
        return Err(());
    }
    Ok(true)
}

/// A sequence crossing's takeoff, cost and landing, after every path leg
/// proved passable. `Impassable` skips the edge; `Spent` stops the search.
pub(super) enum SequenceLanding {
    Crossed(WorldTile, f64, WorldTile),
    Impassable,
    Spent,
}

/// Walk a sequence's path legs, charging frontier crossings a zone gate
/// blocks. Every leg must be avoid-, wilderness- and zone-passable.
pub(super) async fn sequence_landing<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    action: &OperateAction,
    path: &[WorldTile],
    edge: EdgeRef<'_>,
    crossing: EdgeRef<'_>,
) -> SequenceLanding {
    for step in path.windows(2) {
        work_unit().await;
        let (from, arrival) = (step[0], step[1]);
        if (!run.avoid.is_empty()
            && !tile_in_any_avoid(from, run.avoid)
            && tile_in_any_avoid(arrival, run.avoid))
            || !wildy_step_ok(run.graph, from, arrival, run.allow_wilderness)
        {
            return SequenceLanding::Impassable;
        }
        if let Some(filter) = run.zones {
            let target = run.goals.is_target(arrival);
            if target && filter.destination_only_at(&run.graph.wilderness, arrival) {
                return SequenceLanding::Impassable;
            }
            let mut blocked =
                filter.blocking_transition_at(&run.graph.wilderness, from, arrival, &|| target);
            if let Some(first) = blocked.next() {
                if charge_blocked_frontier(run, edge, std::iter::once(first).chain(blocked))
                    .await
                    .is_err()
                {
                    return SequenceLanding::Spent;
                }
                return SequenceLanding::Impassable;
            }
        }
    }
    let takeoff = path[path.len() - 1];
    match crossing.landing_from(takeoff) {
        Some(to) => SequenceLanding::Crossed(
            takeoff,
            f64::from(action.ticks) + walk_ticks(path, run.model) + f64::from(crossing.ticks()),
            to,
        ),
        None => SequenceLanding::Impassable,
    }
}

/// Relax the eight fixed collision steps around `cur`. `true` means the
/// budget is spent and the search loop must stop.
#[inline]
pub(super) async fn expand_walk_steps<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    collision: &WorldCollision,
) -> bool {
    for d in STEPS {
        if !step_ok(collision, run.cur, d) {
            continue;
        }
        let nb = WorldTile {
            x: run.cur.x + d.0,
            z: run.cur.z + d.1,
            level: run.cur.level,
        };
        if !run.avoid.is_empty() && !run.escaping && tile_in_any_avoid(nb, run.avoid) {
            continue;
        }
        if !wildy_step_ok(run.graph, run.cur, nb, run.allow_wilderness) {
            continue;
        }
        if let Some(filter) = run.zones {
            let mut blocked =
                filter.blocking_transition_at(&run.graph.wilderness, run.cur, nb, &|| {
                    run.goals.is_target(nb)
                });
            if let Some(first) = blocked.next() {
                if run.goals.is_frontier() {
                    run.goals
                        .record_blockers(std::iter::once(first).chain(blocked))
                        .await;
                }
                continue;
            }
        }
        let next = run.current.at(nb);
        let cost = run.current_cost + run.model.run_per_step;
        let relaxed = match run.relax_candidate_sync(next, cost, 0, 0) {
            Ok(true) => Ok(()),
            Ok(false) => run.relax_candidate(next, cost, 0, 0).await,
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
