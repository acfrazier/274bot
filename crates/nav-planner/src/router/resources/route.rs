//! Route reconstruction: the predecessor records a finished search keeps, and
//! the backtrace that walks them home from a destination tile.
use api::snapshot::WorldTile;

use std::collections::HashMap;

use super::slots::PackedSearchSlotExt;
use super::slots::PACKED_ROOT_ID;
use super::table::PackedSearchTable;
use crate::essence::EssenceSession;
use crate::router::compact::Leg;
use crate::router::search_options::CostModel;
use crate::transport::TransportGraph;

pub(crate) enum Predecessors {
    Tiles(PackedSearchTable),
    Resources {
        tree: PackedSearchTable,
        // The map key already holds the tile. Retain only its first settled
        // resource balance, not another copy of the same coordinates.
        reached: HashMap<WorldTile, u32>,
    },
}

pub(in crate::router) enum BacktraceStep {
    Walk { tile: WorldTile },
    Transport { tile: WorldTile, index: usize },
    Teleport { tile: WorldTile, index: usize },
    EssenceReturn { tile: WorldTile, portal: usize },
}

pub(in crate::router) struct RouteBacktrace<'a> {
    tree: &'a PackedSearchTable,
    current: Option<u32>,
    tile: WorldTile,
}

impl RouteBacktrace<'_> {
    pub(in crate::router) fn current_tile(&self) -> WorldTile {
        self.tile
    }

    pub(in crate::router) fn next(&mut self) -> Option<BacktraceStep> {
        let current = self.current?;
        let slot = *self.tree.slot(current);
        let parent = slot.parent();
        if parent == PACKED_ROOT_ID {
            self.current = None;
            return None;
        }
        let tile = self.tile;
        self.tile = self.tree.slot(parent).tile();
        self.current = Some(parent);
        let index = slot.action_index() as usize;
        Some(match slot.action() {
            0 => BacktraceStep::Walk { tile },
            1 => BacktraceStep::Transport { tile, index },
            2 => BacktraceStep::Teleport { tile, index },
            _ => BacktraceStep::EssenceReturn {
                tile,
                portal: index,
            },
        })
    }
}

impl Predecessors {
    pub(in crate::router) fn empty() -> Self {
        Self::Tiles(PackedSearchTable::empty())
    }

    pub(in crate::router) fn capacity(&self) -> usize {
        match self {
            Self::Tiles(tree) => tree.capacity(),
            Self::Resources { tree, reached } => tree.capacity() + reached.capacity(),
        }
    }

    pub(in crate::router) fn backtrace(&self, to: WorldTile) -> Option<RouteBacktrace<'_>> {
        Some(match self {
            Self::Tiles(tree) => RouteBacktrace {
                tree,
                current: tree.locate_sync(to, 0),
                tile: to,
            },
            Self::Resources { tree, reached } => {
                let &balance = reached.get(&to)?;
                RouteBacktrace {
                    tree,
                    current: tree.locate_sync(to, balance),
                    tile: to,
                }
            }
        })
    }

    pub(in crate::router) fn reconstruct(
        &self,
        to: WorldTile,
        graph: &TransportGraph,
        model: CostModel,
        essence: Option<&EssenceSession>,
    ) -> (Vec<Leg>, f64) {
        crate::router::reconstruct_packed(self, to, graph, model, essence)
    }
}
