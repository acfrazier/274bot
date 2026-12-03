//! Both predecessor readers size and emit the same compact route encoding.

use super::{
    reverse_cooperative, work_unit, CompactRoute, CompactRouteParts, EdgeRef, EssenceSession,
    SearchCursorError, TransportGraph, WorldTile,
};
use SearchCursorError::{Allocation, ResultNotRepresentable};

pub(super) fn transport_row(graph: &TransportGraph, tag: u8, row: usize) -> Option<EdgeRef<'_>> {
    match tag {
        1 => graph.edge(row),
        2 => graph.teleport(row),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct EncodingSize {
    transitions: usize,
    edges: usize,
}

impl EncodingSize {
    /// Count every occurrence, even if a metered search uses the same row twice.
    pub(super) fn count(
        &mut self,
        graph: &TransportGraph,
        tag: u8,
        row: usize,
    ) -> Result<(), SearchCursorError> {
        let path_len = if tag == 1 && graph.state.is_some() {
            graph
                .sequence_parts(graph.edge(row).ok_or(ResultNotRepresentable)?)
                .map_or(0, |(_, path, _)| path.len())
        } else {
            0
        };
        self.transitions = self
            .transitions
            .checked_add(1 + path_len)
            .ok_or(ResultNotRepresentable)?;
        self.edges = self
            .edges
            .checked_add(usize::from(tag != 0) + usize::from(path_len != 0))
            .ok_or(ResultNotRepresentable)?;
        Ok(())
    }
}

pub(super) struct RouteEncoding {
    walk_tiles: Vec<WorldTile>,
    tags: Vec<u8>,
    edge_ids: Vec<u32>,
    size: EncodingSize,
    backwards: bool,
}

impl RouteEncoding {
    pub(super) async fn new(
        size: EncodingSize,
        graph: &TransportGraph,
        settles: usize,
        forward_origin: Option<WorldTile>,
    ) -> Result<Self, SearchCursorError> {
        if size.transitions
            > graph
                .route_transition_budget(settles)
                .ok_or(ResultNotRepresentable)?
            || u32::try_from(size.transitions).is_err()
            || size.edges > ((u32::MAX - 1) / 2) as usize
        {
            return Err(ResultNotRepresentable);
        }
        let mut walk_tiles = Vec::new();
        walk_tiles
            .try_reserve_exact(
                size.transitions
                    .checked_add(1)
                    .ok_or(ResultNotRepresentable)?,
            )
            .map_err(|_| Allocation)?;
        walk_tiles.extend(forward_origin);
        let mut tags = Vec::new();
        let tag_len = size.transitions.div_ceil(4);
        tags.try_reserve_exact(tag_len).map_err(|_| Allocation)?;
        for _ in 0..tag_len {
            work_unit().await;
            tags.push(0);
        }
        let mut edge_ids = Vec::new();
        edge_ids
            .try_reserve_exact(size.edges)
            .map_err(|_| Allocation)?;
        Ok(Self {
            walk_tiles,
            tags,
            edge_ids,
            size,
            backwards: forward_origin.is_none(),
        })
    }

    /// Add a transition, not the origin tile. Both readers write in traversal order.
    pub(super) fn push(
        &mut self,
        tile: WorldTile,
        tag: u8,
        row: u32,
    ) -> Result<(), SearchCursorError> {
        let n = self.walk_tiles.len() - usize::from(!self.backwards);
        if n == self.size.transitions || (tag != 0 && self.edge_ids.len() == self.size.edges) {
            return Err(ResultNotRepresentable);
        }
        let index = if self.backwards {
            self.size.transitions - 1 - n
        } else {
            n
        };
        self.tags[index >> 2] |= tag << ((index & 3) * 2);
        self.walk_tiles.push(tile);
        if tag != 0 {
            self.edge_ids.push(row);
        }
        Ok(())
    }

    /// Encode the operate row as transport, the baked arrivals as walk, and
    /// the actual crossing as transport. The operate arrival is the stand.
    pub(super) async fn push_sequence(
        &mut self,
        row: u32,
        path: &[WorldTile],
        crossing: EdgeRef<'_>,
        landing: WorldTile,
    ) -> Result<(), SearchCursorError> {
        let mut steps = std::iter::once((path[0], 1, row))
            .chain(path[1..].iter().map(|&tile| (tile, 0, 0)))
            .chain(std::iter::once((landing, 1, crossing.row())));
        while let Some((tile, tag, row)) = if self.backwards {
            steps.next_back()
        } else {
            steps.next()
        } {
            work_unit().await;
            self.push(tile, tag, row)?;
        }
        Ok(())
    }

    pub(super) async fn finish(
        mut self,
        origin: WorldTile,
        dest: WorldTile,
        ticks: f64,
        essence: Option<EssenceSession>,
        graph: &TransportGraph,
    ) -> Result<CompactRoute, SearchCursorError> {
        if self.walk_tiles.len() != self.size.transitions + usize::from(!self.backwards)
            || self.edge_ids.len() != self.size.edges
        {
            return Err(ResultNotRepresentable);
        }
        if self.backwards {
            self.walk_tiles.push(origin);
            reverse_cooperative(&mut self.walk_tiles).await;
            reverse_cooperative(&mut self.edge_ids).await;
        }
        let mut route = CompactRoute::from_compact_parts(CompactRouteParts {
            origin,
            dest,
            ticks,
            walk_tiles: self.walk_tiles.into_boxed_slice(),
            tags: self.tags.into_boxed_slice(),
            transition_count: self.size.transitions as u32,
            leg_count: (self.size.edges * 2 + 1) as u32,
            edge_ids: self.edge_ids.into_boxed_slice(),
            essence,
            checkpoints: Box::default(),
        });
        route.build_checkpoints(graph).await?;
        Ok(route)
    }
}
