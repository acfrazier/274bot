//! Borrowed row-array views and the atlas validation row-count surface.

use crate::transport::{EdgeFactsRef, TransportEdge};

use super::builder::TransportGraphBuilder;
use super::graph::TransportGraph;

/// One graph row array borrowed for a traveller or dialog consumer.
#[derive(Clone, Copy)]
pub struct GraphView<'a> {
    source: GraphViewSource<'a>,
}

#[derive(Clone, Copy)]
enum GraphViewSource<'a> {
    Graph(&'a TransportGraph, bool),
    Owned(&'a [TransportEdge]),
}

impl<'a> GraphView<'a> {
    /// The ordinary transport rows.
    pub const fn edges(graph: &'a TransportGraph) -> Self {
        Self {
            source: GraphViewSource::Graph(graph, false),
        }
    }

    /// The any-tile teleport rows.
    pub const fn teleports(graph: &'a TransportGraph) -> Self {
        Self {
            source: GraphViewSource::Graph(graph, true),
        }
    }

    /// A synthetic row list, for tests and non-packed fixtures.
    pub const fn owned(edges: &'a [TransportEdge]) -> Self {
        Self {
            source: GraphViewSource::Owned(edges),
        }
    }

    pub fn len(self) -> usize {
        match self.source {
            GraphViewSource::Graph(graph, true) => graph.teleport_count(),
            GraphViewSource::Graph(graph, false) => graph.edge_count(),
            GraphViewSource::Owned(edges) => edges.len(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn get(self, index: usize) -> Option<EdgeFactsRef<'a>> {
        match self.source {
            GraphViewSource::Graph(graph, true) => graph.teleport(index).map(EdgeFactsRef::Compact),
            GraphViewSource::Graph(graph, false) => graph.edge(index).map(EdgeFactsRef::Compact),
            GraphViewSource::Owned(edges) => edges.get(index).map(EdgeFactsRef::Owned),
        }
    }

    pub fn iter(self) -> impl Iterator<Item = EdgeFactsRef<'a>> + 'a {
        (0..self.len()).filter_map(move |index| self.get(index))
    }
}

/// Row counts needed to validate a reachability atlas against either the
/// compact runtime graph or the baker's mutable graph.
pub trait GraphCounts {
    fn edge_count(&self) -> usize;
    fn teleport_count(&self) -> usize;
}

impl GraphCounts for TransportGraph {
    fn edge_count(&self) -> usize {
        self.rows.len()
    }

    fn teleport_count(&self) -> usize {
        self.teleport_rows.len()
    }
}

impl GraphCounts for TransportGraphBuilder {
    fn edge_count(&self) -> usize {
        self.edges.len()
    }

    fn teleport_count(&self) -> usize {
        self.teleports.len()
    }
}
