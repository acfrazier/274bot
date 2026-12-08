//! The decoded compact transport graph and its row accessors.

use std::sync::Arc;

use api_read::query::loc_approach::LocApproach;
use api_read::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::transport::{
    Condition, EdgeFacts, OperateAction, StateTables, StateVar, WildernessRules,
};
use crate::zones::ZoneTable;

use super::edge_body::EdgeBody;
use super::edge_ref::EdgeRef;
use super::edge_state::{GraphState, RowState};
use super::req_table::ReqTable;
use super::row_index::{EdgeRow, TakeoffIndex};

/// The decoded transport graph. Every row keeps its packed index.
#[derive(Debug, Default)]
pub struct TransportGraph {
    pub(crate) bodies: Box<[EdgeBody]>,
    pub(crate) rows: Box<[EdgeRow]>,
    pub(crate) teleport_rows: Box<[EdgeRow]>,
    pub(crate) reqs: ReqTable,
    pub(crate) at: TakeoffIndex,
    pub wilderness: WildernessRules,
    pub zones: Option<ZoneTable>,
    pub multiway: Box<[u32]>,
    pub(crate) state: Option<Box<GraphState>>,
}

impl TransportGraph {
    pub(crate) fn state_vars(&self) -> &[Arc<StateVar>] {
        self.state.as_ref().map_or(&[], |state| &state.tables.vars)
    }

    pub(crate) fn state_tables(&self) -> Option<&StateTables> {
        self.state.as_ref().map(|state| &state.tables)
    }

    /// Whether this graph carries any loc-state variables. Route entry points
    /// use this to avoid manufacturing a state box for ordinary worlds.
    pub fn has_state_vars(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| !state.tables.vars.is_empty())
    }

    /// Install decoded state rows in ascending row order. The caller has
    /// already validated every sequence reference and the requirement's
    /// state terms are already resolved against `tables`.
    pub(crate) fn install_state(
        &mut self,
        tables: StateTables,
        rows: Vec<(u32, Vec<Condition>, bool, Option<u16>)>,
    ) {
        let mut sequences = 0usize;
        let mut max_expansion = 0usize;
        let mut state_rows = Vec::with_capacity(rows.len());
        for (row, conditions, walk_through, sequence) in rows {
            if let Some(index) = sequence {
                sequences += 1;
                if let Some(sequence) = tables.sequences.get(usize::from(index)) {
                    if let Some(path) = tables.paths.get(usize::from(sequence.path)) {
                        max_expansion = max_expansion.max(path.len());
                    }
                }
            }
            state_rows.push((
                row,
                RowState {
                    conditions: conditions.into_boxed_slice(),
                    walk_through,
                    sequence,
                },
            ));
        }
        self.state = Some(Box::new(GraphState {
            rows: state_rows.into_boxed_slice(),
            tables,
            result_extra: sequences.saturating_mul(max_expansion),
        }));
    }

    /// One longest expansion per distinct sequence row is the extra allowance.
    /// Construction checks its capacity against the actual uses in the route.
    pub(crate) fn route_transition_budget(&self, settles: usize) -> Option<usize> {
        settles.checked_add(self.state.as_ref().map_or(0, |state| state.result_extra))
    }

    pub(crate) fn sequence_parts<'a>(
        &'a self,
        edge: EdgeRef<'a>,
    ) -> Option<(&'a OperateAction, &'a [WorldTile], EdgeRef<'a>)> {
        let sequence = usize::from(edge.sequence()?);
        let tables = &self
            .state
            .as_deref()
            .expect("sequence row belongs to a state graph")
            .tables;
        let sequence = tables.sequences[sequence];
        let action = &tables.actions[usize::from(sequence.action)];
        let path = &tables.paths[usize::from(sequence.path)];
        let crossing = self
            .edge(sequence.crossing as usize)
            .expect("validated crossing row");
        Some((action, path, crossing))
    }

    pub fn indexed_row_count(&self) -> usize {
        self.at.indexed_row_count()
    }

    pub fn indexed_tiles(&self) -> impl Iterator<Item = WorldTile> + '_ {
        self.at.tiles()
    }

    /// Number of ordinary transport rows.
    pub fn edge_count(&self) -> usize {
        self.rows.len()
    }

    /// Number of any-tile teleport rows.
    pub fn teleport_count(&self) -> usize {
        self.teleport_rows.len()
    }

    /// Borrow one ordinary row.
    #[inline]
    pub fn edge(&self, index: usize) -> Option<EdgeRef<'_>> {
        let row = *self.rows.get(index)?;
        let index = u32::try_from(index).ok()?;
        let state = self.state_row(index);
        Some(EdgeRef {
            body: self.bodies.get(row.body as usize)?,
            reqs: &self.reqs,
            set: self.reqs.sets.get(row.set as usize)?,
            row: index,
            state,
        })
    }

    /// `(item_req, consumed_req, item_returns)` lengths for one route edge
    /// (`index < edge_count()` for walk edges, offset by `edge_count()` for
    /// teleports), read straight from `reqs` without looking up loc state.
    #[inline]
    pub(crate) fn route_edge_carry_lens(&self, index: usize) -> Option<(usize, usize, usize)> {
        let row = if index < self.rows.len() {
            *self.rows.get(index)?
        } else {
            *self.teleport_rows.get(index - self.rows.len())?
        };
        let set = self.reqs.sets.get(row.set as usize)?;
        Some((
            set.pairs(&self.reqs, super::req_table::RUN_ITEM).len(),
            set.pairs(&self.reqs, super::req_table::RUN_CONSUMED).len(),
            set.pairs(&self.reqs, super::req_table::RUN_RETURNS).len(),
        ))
    }

    /// Borrow one route edge by combined index (walk edges, then teleports).
    #[inline]
    pub(crate) fn route_edge(&self, index: usize) -> Option<EdgeRef<'_>> {
        if index < self.rows.len() {
            self.edge(index)
        } else {
            self.teleport(index - self.rows.len())
        }
    }

    #[inline]
    fn state_row(&self, row: u32) -> Option<&RowState> {
        let state = self.state.as_deref()?;
        let found = state
            .rows
            .binary_search_by_key(&row, |(row, _)| *row)
            .ok()?;
        Some(&state.rows[found].1)
    }

    /// Borrow one teleport row.
    #[inline]
    pub fn teleport(&self, index: usize) -> Option<EdgeRef<'_>> {
        let row = *self.teleport_rows.get(index)?;
        Some(EdgeRef {
            body: self.bodies.get(row.body as usize)?,
            reqs: &self.reqs,
            set: self.reqs.sets.get(row.set as usize)?,
            row: u32::try_from(index).ok()?,
            state: None,
        })
    }

    /// Every ordinary row in packed order.
    pub fn edges(&self) -> impl Iterator<Item = EdgeRef<'_>> {
        (0..self.edge_count()).filter_map(|index| self.edge(index))
    }

    /// Every teleport row in packed order.
    pub fn teleports(&self) -> impl Iterator<Item = EdgeRef<'_>> {
        (0..self.teleport_count()).filter_map(|index| self.teleport(index))
    }

    /// Cheap radius-1 neighborhood hint backed by `TakeoffIndex`.
    #[inline]
    pub fn may_have_near(&self, tile: WorldTile) -> bool {
        self.at.may_have_near(tile)
    }

    /// Row indexes indexed at `tile`, in ascending order.
    #[inline]
    pub fn rows_at(&self, tile: WorldTile) -> impl Iterator<Item = u32> + '_ {
        self.at.rows_at(tile)
    }

    /// Footprint geometry of one ordinary row.
    pub fn approach(&self, index: usize) -> Option<LocApproach> {
        self.edge(index).and_then(|edge| edge.approach())
    }

    /// Replace the takeoff index from the current rows.
    pub(crate) fn rebuild_index(&mut self, collision: &WorldCollision) {
        let mut entries = Vec::new();
        for index in 0..self.edge_count() {
            let edge = self.edge(index).expect("row index in range");
            if let Some(takeoff) = edge.takeoff() {
                if self.admissible_from(collision, index, takeoff) {
                    entries.push((takeoff, index as u32));
                }
                continue;
            }
            if edge.approach().is_none() {
                entries.push((edge.at(), index as u32));
                continue;
            }
            let (min, max) = self.takeoff_bounds(index);
            for x in min.x..=max.x {
                for z in min.z..=max.z {
                    let from = WorldTile {
                        x,
                        z,
                        level: min.level,
                    };
                    if self.admissible_from(collision, index, from) {
                        entries.push((from, index as u32));
                    }
                }
            }
        }
        self.at = TakeoffIndex::build(entries);
    }

    /// The same footprint/face predicate used by live loc interactions.
    #[inline(always)]
    pub fn admissible_from(
        &self,
        collision: &WorldCollision,
        index: usize,
        from: WorldTile,
    ) -> bool {
        let Some(edge) = self.edge(index) else {
            return false;
        };
        if let Some((action, ..)) = self.sequence_parts(edge) {
            return from == action.stand && collision.standable(from);
        }
        if edge.takeoff().is_some_and(|takeoff| from != takeoff)
            || !collision.standable(from)
            || from.level != edge.at().level
        {
            return false;
        }
        match edge.approach() {
            Some(approach) => approach.can_operate(
                edge.at(),
                from,
                collision.walkable_word(from.x, from.z, from.level) as i32,
            ),
            None => match wall_door_takeoff_facts(edge, collision) {
                Some(takeoff) => from == takeoff,
                None => {
                    (from.x - edge.at().x)
                        .abs()
                        .max((from.z - edge.at().z).abs())
                        <= 1
                }
            },
        }
    }

    pub fn takeoff_bounds(&self, index: usize) -> (WorldTile, WorldTile) {
        let edge = self.edge(index).expect("edge index in range");
        if let Some(takeoff) = edge.takeoff() {
            return (takeoff, takeoff);
        }
        let at = edge.at();
        let approach = edge.approach();
        (
            WorldTile {
                x: at.x - 1,
                z: at.z - 1,
                level: at.level,
            },
            WorldTile {
                x: at.x + approach.map_or(1, |shape| i32::from(shape.width)),
                z: at.z + approach.map_or(1, |shape| i32::from(shape.length)),
                level: at.level,
            },
        )
    }
}

fn wall_door_takeoff_facts<'a>(
    edge: impl crate::transport::EdgeFacts<'a>,
    collision: &WorldCollision,
) -> Option<WorldTile> {
    let takeoff = crate::transport::wall_door_takeoff_geometry_facts(edge)?;
    (takeoff != edge.at() || collision.standable(edge.at())).then_some(takeoff)
}
