//! Lever gates: a lever's `[oploc1]` block swaps a closed wall for an open
//! leaf. The recognised gates bake state variables, operate actions and
//! crossing edges.
use std::sync::Arc;

use nav_planner::transport::{OperateAction, Sequence, StateTables, StateVar};

use super::*;

mod bake;
mod geometry;
mod parse;
mod proof;

pub(super) use bake::lever_gate_edges;
use geometry::*;
use parse::*;
use proof::*;

/// One recognised lever block: the lever's loc id, the removed wall's loc id
/// and map tile, and the open leaf the script adds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LeverGate {
    lever: String,
    wall: String,
    at: WorldTile,
    leaf: String,
    leaf_delta: (i32, i32),
    leaf_angle: i32,
    life: i32,
    action_ticks: i32,
}

/// Result of the state-producing lever pass. Crossing indexes are resolved
/// after the final canonical edge sort, because sorting moves row numbers.
#[derive(Debug, Default)]
pub(super) struct LeverGateBake {
    vars: Vec<Arc<StateVar>>,
    actions: Vec<OperateAction>,
    paths: Vec<Box<[WorldTile]>>,
    sequences: Vec<Sequence>,
    pending: Vec<(u16, CrossingKey)>,
}

/// The fields of the crossing edge a sequence resolves to.
#[derive(Debug, Clone, Copy)]
struct CrossingKey {
    kind: TransportKind,
    at: WorldTile,
    to: WorldTile,
    loc_id: i32,
    option: i32,
    dir: Option<DoorDir>,
    open_loc_id: Option<i32>,
    takeoff: Option<WorldTile>,
}

impl CrossingKey {
    fn matches(self, edge: &TransportEdge) -> bool {
        edge.kind == self.kind
            && edge.at == self.at
            && edge.to == self.to
            && edge.loc_id == self.loc_id
            && edge.option == self.option
            && edge.dir == self.dir
            && edge.open_loc_id == self.open_loc_id
            && edge.takeoff == self.takeoff
            && !edge
                .extra
                .as_ref()
                .is_some_and(|extra| extra.sequence.is_some())
    }
}

impl LeverGateBake {
    pub(super) fn is_empty(&self) -> bool {
        self.vars.is_empty()
    }

    /// Resolve ACTS crossing indexes after the canonical edge sort.
    pub(super) fn finish(mut self, graph: &TransportGraph) -> Option<StateTables> {
        for (sequence, key) in &self.pending {
            let mut matches = graph
                .edges
                .iter()
                .enumerate()
                .filter(|(_, edge)| key.matches(edge))
                .map(|(index, _)| index);
            let index = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            self.sequences.get_mut(usize::from(*sequence))?.crossing = index as u32;
        }
        Some(StateTables {
            vars: self.vars.into_boxed_slice(),
            actions: self.actions.into_boxed_slice(),
            paths: self.paths.into_boxed_slice(),
            sequences: self.sequences.into_boxed_slice(),
        })
    }
}
