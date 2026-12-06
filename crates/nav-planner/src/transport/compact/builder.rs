//! The baker's mutable graph and its conversion into compact storage.

use std::collections::HashMap;

use api::query::loc_approach::LocApproach;
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::transport::{DoorDir, StateTables, TransportEdge, TransportKind, WildernessRules};
use crate::zones::ZoneTable;

use super::edge_body::EdgeBody;
use super::edge_state::{GraphState, RowState};
use super::graph::TransportGraph;
use super::intern::ReqTableBuilder;
use super::row_index::{EdgeRow, TakeoffIndex};

/// The baker's mutable graph. Conversion to [`TransportGraph`] interns bodies
/// and requirement sets without moving any row.
#[derive(Debug, Clone, Default)]
pub struct TransportGraphBuilder {
    pub edges: Vec<TransportEdge>,
    pub at: HashMap<WorldTile, Vec<usize>>,
    pub approaches: Vec<Option<LocApproach>>,
    pub teleports: Vec<TransportEdge>,
    pub wilderness: WildernessRules,
    pub zones: Option<ZoneTable>,
    pub multiway: Box<[u32]>,
    pub state: Option<StateTables>,
}

fn owned_takeoff(edge: &TransportEdge) -> Option<WorldTile> {
    if let Some(takeoff) = edge.takeoff {
        return Some(takeoff);
    }
    if edge.kind != TransportKind::Door || edge.player_delta.is_some() {
        return None;
    }
    let (dx, dz) = match edge.dir? {
        DoorDir::N => (0, 1),
        DoorDir::E => (1, 0),
        DoorDir::S => (0, -1),
        DoorDir::W => (-1, 0),
    };
    let at = edge.at;
    if edge.to == at {
        Some(WorldTile {
            x: at.x - dx,
            z: at.z - dz,
            level: at.level,
        })
    } else if edge.to
        == (WorldTile {
            x: at.x + dx,
            z: at.z + dz,
            level: at.level,
        })
    {
        Some(at)
    } else {
        None
    }
}

fn state_rows(
    edges: &[TransportEdge],
    tables: &StateTables,
) -> Option<(Vec<(u32, RowState)>, usize)> {
    let mut rows = Vec::new();
    let mut sequences = 0usize;
    let mut max_expansion = 0usize;

    for (index, edge) in edges.iter().enumerate() {
        let Some(extra) = edge.extra.as_deref() else {
            continue;
        };
        if let Some(sequence) = extra.sequence {
            let sequence = tables.sequences.get(usize::from(sequence))?;
            let action = tables.actions.get(usize::from(sequence.action))?;
            let path = tables.paths.get(usize::from(sequence.path))?;
            let crossing = edges.get(sequence.crossing as usize)?;
            let crossing_takeoff = owned_takeoff(crossing)?;
            if !(2..=64).contains(&path.len())
                || path.first() != Some(&action.stand)
                || edge.takeoff != Some(action.stand)
                || Some(crossing_takeoff) != path.last().copied()
                || crossing.to != edge.to
            {
                return None;
            }
            sequences += 1;
            max_expansion = max_expansion.max(path.len());
        }
        rows.push((
            u32::try_from(index).ok()?,
            RowState {
                conditions: extra.conditions.clone().into_boxed_slice(),
                walk_through: extra.walk_through,
                sequence: extra.sequence,
            },
        ));
    }
    Some((rows, sequences.checked_mul(max_expansion)?))
}

fn build_state(edges: &[TransportEdge], state: Option<StateTables>) -> Option<Box<GraphState>> {
    let tables = state?;
    let (rows, result_extra) =
        state_rows(edges, &tables).expect("validated state tables must build rows");
    Some(Box::new(GraphState {
        rows: rows.into_boxed_slice(),
        tables,
        result_extra,
    }))
}

fn takeoff_entries(at: &HashMap<WorldTile, Vec<usize>>) -> Vec<(WorldTile, u32)> {
    let mut entries = Vec::new();
    for (tile, rows) in at {
        for &index in rows {
            entries.push((*tile, u32::try_from(index).unwrap_or(u32::MAX)));
        }
    }
    entries
}

fn intern_body(
    bodies: &mut Vec<EdgeBody>,
    body_indexes: &mut HashMap<EdgeBody, u32>,
    body: EdgeBody,
) -> u32 {
    *body_indexes.entry(body).or_insert_with(|| {
        let index = bodies.len() as u32;
        bodies.push(body);
        index
    })
}

fn compile_edges(
    edges: &[TransportEdge],
    approaches: &[Option<LocApproach>],
    teleports: &[TransportEdge],
    has_state: bool,
) -> (Vec<EdgeBody>, Vec<EdgeRow>, Vec<EdgeRow>, ReqTableBuilder) {
    let mut bodies = Vec::new();
    let mut body_indexes: HashMap<EdgeBody, u32> = HashMap::new();
    let mut reqs = ReqTableBuilder::default();
    let mut rows = Vec::with_capacity(edges.len());
    for (index, edge) in edges.iter().enumerate() {
        assert!(
            edge.extra.is_none() || has_state,
            "state attributes require state tables"
        );
        let approach = approaches.get(index).copied().flatten();
        let body = EdgeBody::from_edge(edge, approach);
        let body_index = intern_body(&mut bodies, &mut body_indexes, body);
        let set = reqs.intern(edge);
        rows.push(EdgeRow {
            body: body_index,
            set,
        });
    }
    let mut teleport_rows = Vec::with_capacity(teleports.len());
    for edge in teleports {
        assert!(
            edge.extra.is_none(),
            "teleports cannot carry state attributes"
        );
        let body = EdgeBody::from_edge(edge, None);
        let body_index = intern_body(&mut bodies, &mut body_indexes, body);
        let set = reqs.intern(edge);
        teleport_rows.push(EdgeRow {
            body: body_index,
            set,
        });
    }
    (bodies, rows, teleport_rows, reqs)
}

impl TransportGraphBuilder {
    /// Assemble an in-memory state graph. The on-disk pack path builds the
    /// same rows from requirement subjects and edge attributes.
    #[cfg(any(test, feature = "test-support"))]
    pub fn build_with_state(mut self, tables: StateTables) -> Option<TransportGraph> {
        state_rows(&self.edges, &tables)?;
        self.state = Some(tables);
        Some(self.build())
    }

    pub fn build(self) -> TransportGraph {
        let state = build_state(&self.edges, self.state);
        let (bodies, rows, teleport_rows, reqs) = compile_edges(
            &self.edges,
            &self.approaches,
            &self.teleports,
            state.is_some(),
        );
        TransportGraph {
            bodies: bodies.into_boxed_slice(),
            rows: rows.into_boxed_slice(),
            teleport_rows: teleport_rows.into_boxed_slice(),
            reqs: reqs.finish(),
            at: TakeoffIndex::from_entries(takeoff_entries(&self.at)),
            wilderness: self.wilderness,
            zones: self.zones,
            multiway: self.multiway,
            state,
        }
    }

    /// Compact and index against `collision`.
    pub fn build_indexed(self, collision: &WorldCollision) -> TransportGraph {
        let mut graph = self.build();
        graph.rebuild_index(collision);
        graph
    }

    /// The same footprint/face predicate used by live loc interactions.
    pub fn admissible_from(
        &self,
        collision: &WorldCollision,
        index: usize,
        from: WorldTile,
    ) -> bool {
        let Some(edge) = self.edges.get(index) else {
            return false;
        };
        if edge.takeoff.is_some_and(|takeoff| from != takeoff)
            || !collision.standable(from)
            || from.level != edge.at.level
        {
            return false;
        }
        match self.approaches.get(index).copied().flatten() {
            Some(approach) => approach.can_operate(
                edge.at,
                from,
                collision.walkable_word(from.x, from.z, from.level) as i32,
            ),
            None => match crate::transport::wall_door_takeoff(edge, collision) {
                Some(takeoff) => from == takeoff,
                None => (from.x - edge.at.x).abs().max((from.z - edge.at.z).abs()) <= 1,
            },
        }
    }

    pub fn takeoff_bounds(&self, index: usize) -> (WorldTile, WorldTile) {
        let edge = &self.edges[index];
        if let Some(takeoff) = edge.takeoff {
            return (takeoff, takeoff);
        }
        let at = edge.at;
        let approach = self.approaches.get(index).copied().flatten();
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

    /// Index pinned transports only at their exact admissible takeoff;
    /// footprint edges use operable stands and the rest keep their anchor.
    pub fn rebuild_index(&mut self, collision: &WorldCollision) {
        self.at.clear();
        for index in 0..self.edges.len() {
            let edge = &self.edges[index];
            if let Some(takeoff) = edge.takeoff {
                if self.admissible_from(collision, index, takeoff) {
                    self.at.entry(takeoff).or_default().push(index);
                }
                continue;
            }
            if self.approaches.get(index).copied().flatten().is_none() {
                self.at.entry(edge.at).or_default().push(index);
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
                        self.at.entry(from).or_default().push(index);
                    }
                }
            }
        }
        self.at.reserve(self.at.len());
    }
}

// Tests build graphs through the mutable baker form and pass them straight to
// planner entry points. Deref coercion keeps those call sites focused on the
// behavior under test; the compact graph is rebuilt on demand.
#[cfg(test)]
impl std::ops::Deref for TransportGraphBuilder {
    type Target = TransportGraph;

    fn deref(&self) -> &Self::Target {
        let mut graph = self.clone().build();
        graph.at = TakeoffIndex::from_entries(takeoff_entries(&self.at));
        Box::leak(Box::new(graph))
    }
}
