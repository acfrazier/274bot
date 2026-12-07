//! V21 EDGE section: body attributes, row runs, the compact graph built from
//! them, and the ACTS sequence validation that runs over the decoded graph.

use std::collections::HashSet;

use crate::collision::WorldCollision;
use crate::transport::EdgeFacts;
use crate::transport::{
    pack_approach, Condition, DoorDir, EdgeBody as CompactEdgeBody, EdgeRow as CompactEdgeRow,
    StateVarId, TransportGraph, TransportKind, NO_OPEN_LOC, PLAYER_RELATIVE, TAKEOFF_PRESENT,
};
use api_read::query::loc_approach::LocApproach;
use api_read::snapshot::WorldTile;

use super::edge_attributes::{EdgeAttribute, MAX_EDGE_ATTRIBUTE_WORDS};
use super::edge_terms::read_name;
use super::requirements::Requirements;
use super::{
    kind_from_u8, read_i32, read_u16, read_u32, read_u8, PackError, PackRead, SequenceFault,
};

#[derive(Debug)]
struct EdgeBody {
    kind: TransportKind,
    at: WorldTile,
    to: WorldTile,
    loc_id: i32,
    option: i32,
    ticks: i32,
    takeoff: Option<WorldTile>,
    player_relative: bool,
    dir: Option<DoorDir>,
    open_loc_id: Option<i32>,
    approach: Option<LocApproach>,
    walk_through: bool,
    sequence: Option<u16>,
}

#[derive(Debug, Clone, Copy)]
struct EdgeRow {
    body: u32,
    set: u32,
}

/// Parsed EDGE bodies and row runs. Set indexes are intentionally not checked
/// until both REQS and EDGE are available.
pub(super) struct Edges {
    bodies: Vec<EdgeBody>,
    rows: Vec<EdgeRow>,
    teleport_rows: Vec<EdgeRow>,
}

/// Read an EDGE section, validating body attributes and row-to-body use.
pub(super) fn read_edges<R: PackRead>(reader: &mut R) -> Result<Edges, PackError> {
    let attributes = read_attribute_table(reader)?;
    let body_count = read_u32(reader)? as usize;
    let mut bodies = Vec::with_capacity(body_count.min(reader.remaining() / 38));
    for _ in 0..body_count {
        bodies.push(read_body(reader, &attributes)?);
    }
    let mut used = vec![false; bodies.len()];
    let rows = read_row_table(reader, &bodies, &mut used, false)?;
    let teleport_rows = read_row_table(reader, &bodies, &mut used, true)?;
    if let Some(index) = used.iter().position(|is_used| !is_used) {
        return Err(PackError::BadLength(format!(
            "EDGE body {index} has no row"
        )));
    }
    Ok(Edges {
        bodies,
        rows,
        teleport_rows,
    })
}

fn read_attribute_table<R: PackRead>(reader: &mut R) -> Result<Vec<EdgeAttribute>, PackError> {
    let attr_count = read_u16(reader)? as usize;
    let mut attributes = Vec::with_capacity(attr_count.min(reader.remaining() / 3));
    let mut seen_attributes = HashSet::with_capacity(EdgeAttribute::ALL.len());
    for _ in 0..attr_count {
        let name = read_name(reader, "edge attribute")?;
        let word_count = read_u8(reader)?;
        let Some(attribute) = EdgeAttribute::from_name(&name) else {
            return Err(PackError::UnknownEdgeAttribute { name });
        };
        if word_count > MAX_EDGE_ATTRIBUTE_WORDS || word_count != attribute.words() {
            return Err(PackError::UnknownEdgeAttribute { name });
        }
        if !seen_attributes.insert(attribute) {
            return Err(PackError::BadLength(format!(
                "EDGE repeats attribute {name}"
            )));
        }
        attributes.push(attribute);
    }
    Ok(attributes)
}

fn read_body<R: PackRead>(
    reader: &mut R,
    attributes: &[EdgeAttribute],
) -> Result<EdgeBody, PackError> {
    let kind = kind_from_u8(read_u8(reader)?)?;
    let at = read_tile(reader)?;
    let to = read_tile(reader)?;
    let loc_id = read_i32(reader)?;
    let option = read_i32(reader)?;
    let ticks = read_i32(reader)?;
    let body_attr_count = read_u8(reader)? as usize;
    let mut body = EdgeBody {
        kind,
        at,
        to,
        loc_id,
        option,
        ticks,
        takeoff: None,
        player_relative: false,
        dir: None,
        open_loc_id: None,
        approach: None,
        walk_through: false,
        sequence: None,
    };
    let mut seen = 0u16;
    for _ in 0..body_attr_count {
        let attribute_index = read_u8(reader)? as usize;
        let attribute = *attributes.get(attribute_index).ok_or_else(|| {
            PackError::BadLength(format!(
                "EDGE body references missing attribute {attribute_index}"
            ))
        })?;
        let flag = 1u16 << attribute as u8;
        if seen & flag != 0 {
            return Err(PackError::BadLength(format!(
                "EDGE body repeats attribute {}",
                attribute.name()
            )));
        }
        seen |= flag;
        let mut words = [0; MAX_EDGE_ATTRIBUTE_WORDS as usize];
        for word in &mut words[..attribute.words() as usize] {
            *word = read_i32(reader)?;
        }
        apply_body_attribute(&mut body, attribute, &words, kind)?;
    }
    if body.player_relative && !matches!(kind, TransportKind::Ladder | TransportKind::Stairs) {
        return Err(PackError::BadLength(
            "player-relative landing is only valid for ladders and stairs".into(),
        ));
    }
    if kind == TransportKind::Teleport && body.approach.is_some() {
        return Err(PackError::BadLength(
            "approach geometry is not valid for Teleport".into(),
        ));
    }
    Ok(body)
}

fn apply_body_attribute(
    body: &mut EdgeBody,
    attribute: EdgeAttribute,
    words: &[i32],
    kind: TransportKind,
) -> Result<(), PackError> {
    match attribute {
        EdgeAttribute::Takeoff => {
            let takeoff = WorldTile {
                x: words[0],
                z: words[1],
                level: words[2],
            };
            super::validate_takeoff(body.at, takeoff)?;
            body.takeoff = Some(takeoff);
        }
        EdgeAttribute::PlayerRelative => body.player_relative = true,
        EdgeAttribute::Dir => body.dir = Some(door_dir(words[0])?),
        EdgeAttribute::OpenLoc => {
            if words[0] == -1 {
                return Err(PackError::BadLength(
                    "open_loc -1 is reserved for an absent value".into(),
                ));
            }
            body.open_loc_id = Some(words[0]);
        }
        EdgeAttribute::Approach => {
            let approach = LocApproach {
                width: u8::try_from(words[0])
                    .map_err(|_| PackError::BadLength("approach width is not a u8".into()))?,
                length: u8::try_from(words[1])
                    .map_err(|_| PackError::BadLength("approach length is not a u8".into()))?,
                blocked_sides: u8::try_from(words[2]).map_err(|_| {
                    PackError::BadLength("approach blocked-side mask is not a u8".into())
                })?,
            };
            validate_approach(kind, approach)?;
            body.approach = Some(approach);
        }
        EdgeAttribute::WalkThrough => body.walk_through = true,
        EdgeAttribute::Sequence => {
            let sequence = u16::try_from(words[0])
                .map_err(|_| PackError::BadLength("sequence index is not a u16".into()))?;
            body.sequence = Some(sequence);
        }
    }
    Ok(())
}

fn door_dir(value: i32) -> Result<DoorDir, PackError> {
    match value {
        1 => Ok(DoorDir::N),
        2 => Ok(DoorDir::E),
        3 => Ok(DoorDir::S),
        4 => Ok(DoorDir::W),
        value => Err(PackError::BadLength(format!(
            "edge dir {value} is not in 1..=4"
        ))),
    }
}

fn read_tile<R: PackRead>(reader: &mut R) -> Result<WorldTile, PackError> {
    Ok(WorldTile {
        x: read_i32(reader)?,
        z: read_i32(reader)?,
        level: read_i32(reader)?,
    })
}

pub fn validate_approach(kind: TransportKind, approach: LocApproach) -> Result<(), PackError> {
    if approach.width == 0 || approach.length == 0 {
        return Err(PackError::BadLength(
            "approach geometry dimensions must be positive".into(),
        ));
    }
    if approach.blocked_sides & !0x0f != 0 {
        return Err(PackError::BadLength(format!(
            "approach blocked-side mask {:#04x} exceeds 0x0f",
            approach.blocked_sides
        )));
    }
    if !matches!(
        kind,
        TransportKind::Ladder
            | TransportKind::Stairs
            | TransportKind::AgilityShortcut
            | TransportKind::SpiritTree
    ) {
        return Err(PackError::BadLength(format!(
            "approach geometry is not valid for {kind:?}"
        )));
    }
    Ok(())
}

fn read_row_table<R: PackRead>(
    reader: &mut R,
    bodies: &[EdgeBody],
    used: &mut [bool],
    teleports: bool,
) -> Result<Vec<EdgeRow>, PackError> {
    let row_count = read_u32(reader)? as usize;
    if row_count > reader.remaining() / 8 {
        return Err(PackError::Truncated);
    }
    let mut rows = Vec::with_capacity(row_count);
    for _ in 0..row_count {
        let body_index = read_u32(reader)?;
        let set = read_u32(reader)?;
        let body = bodies.get(body_index as usize).ok_or_else(|| {
            PackError::BadLength(format!("EDGE row references missing body {body_index}"))
        })?;
        if (body.kind == TransportKind::Teleport) != teleports {
            return Err(PackError::BadLength(format!(
                "EDGE {} row references a {:?} body",
                if teleports { "teleport" } else { "ordinary" },
                body.kind
            )));
        }
        used[body_index as usize] = true;
        rows.push(EdgeRow {
            body: body_index,
            set,
        });
    }
    Ok(rows)
}

impl Edges {
    /// Build the compact shared graph directly from the parsed sections.
    pub(super) fn expand(
        self,
        requirements: Requirements,
        tables: Option<crate::transport::StateTables>,
    ) -> Result<TransportGraph, PackError> {
        let vars = tables
            .as_ref()
            .map_or(&[][..], |tables| tables.vars.as_ref());
        let reqs = requirements.into_compact(vars)?;
        check_row_sets(&self.rows, &self.teleport_rows, reqs.sets.len())?;
        let attrs = collect_row_attrs(&self);
        if tables.is_none() && (has_stateful_rows(&attrs) || !reqs.state_conditions.is_empty()) {
            return Err(PackError::SequenceInvalid {
                fault: SequenceFault::SequenceIndex,
            });
        }
        let mut bodies = Vec::with_capacity(self.bodies.len());
        for body in &self.bodies {
            bodies.push(compact_body(body)?);
        }
        let rows = compact_rows(self.rows);
        let teleport_rows = compact_rows(self.teleport_rows);
        let mut graph = TransportGraph {
            bodies: bodies.into_boxed_slice(),
            rows,
            teleport_rows,
            reqs,
            ..TransportGraph::default()
        };
        if let Some(tables) = tables {
            graph.install_state(tables, state_rows(&graph, &attrs));
        }
        Ok(graph)
    }
}

fn collect_row_attrs(edges: &Edges) -> Vec<(bool, Option<u16>)> {
    let mut attrs = vec![(false, None); edges.rows.len()];
    for (index, row) in edges.rows.iter().enumerate() {
        let body = &edges.bodies[row.body as usize];
        attrs[index] = (body.walk_through, body.sequence);
    }
    attrs
}

fn has_stateful_rows(attrs: &[(bool, Option<u16>)]) -> bool {
    attrs
        .iter()
        .any(|&(walk, sequence)| walk || sequence.is_some())
}

fn state_rows(
    graph: &TransportGraph,
    attrs: &[(bool, Option<u16>)],
) -> Vec<(u32, Vec<Condition>, bool, Option<u16>)> {
    let mut state_rows = Vec::new();
    for (index, row) in graph.rows.iter().enumerate() {
        let set = graph.reqs.sets[row.set as usize];
        let conditions = set
            .state_conditions(&graph.reqs)
            .iter()
            .cloned()
            .map(Condition::State)
            .collect::<Vec<_>>();
        let (walk_through, sequence) = attrs[index];
        if !conditions.is_empty() || walk_through || sequence.is_some() {
            state_rows.push((index as u32, conditions, walk_through, sequence));
        }
    }
    state_rows
}

fn sequence_fault(fault: SequenceFault) -> PackError {
    PackError::SequenceInvalid { fault }
}

fn has_state(edge: crate::transport::EdgeRef<'_>, var: StateVarId, want: u8) -> bool {
    edge.conditions().iter().any(|condition| {
        matches!(condition, Condition::State(term) if term.var == var && term.want == want)
    })
}

fn crossing_takeoff(edge: crate::transport::EdgeRef<'_>) -> Option<WorldTile> {
    if let Some(takeoff) = edge.takeoff() {
        return Some(takeoff);
    }
    if edge.kind() != TransportKind::Door || edge.player_delta().is_some() {
        return None;
    }
    let (dx, dz) = door_delta(edge.dir()?)?;
    let at = edge.at();
    if edge.to() == at {
        Some(WorldTile {
            x: at.x - dx,
            z: at.z - dz,
            level: at.level,
        })
    } else if edge.to()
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

fn door_delta(dir: DoorDir) -> Option<(i32, i32)> {
    match dir {
        DoorDir::N => Some((0, 1)),
        DoorDir::E => Some((1, 0)),
        DoorDir::S => Some((0, -1)),
        DoorDir::W => Some((-1, 0)),
    }
}

/// Validate every ACTS row against the decoded EDGE rows and the collision
/// owner. A sequence argument or path that cannot describe a real crossing
/// fails closed here, before any route search sees the graph.
pub(super) fn validate_sequences(
    collision: &WorldCollision,
    graph: &TransportGraph,
) -> Result<(), PackError> {
    let Some(tables) = graph.state_tables() else {
        return Ok(());
    };
    for sequence in &tables.sequences {
        validate_sequence_row(collision, graph, tables, sequence)?;
    }
    for row in 0..graph.edge_count() {
        let edge = graph.edge(row).expect("row in range");
        if let Some(sequence_index) = edge.sequence() {
            validate_sequence_edge(graph, tables, edge, sequence_index)?;
        }
    }
    Ok(())
}

fn check_row_sets(
    rows: &[EdgeRow],
    teleport_rows: &[EdgeRow],
    set_count: usize,
) -> Result<(), PackError> {
    for row in rows.iter().chain(teleport_rows) {
        if row.set as usize >= set_count {
            return Err(PackError::BadLength(format!(
                "EDGE row references missing requirement set {}",
                row.set
            )));
        }
    }
    Ok(())
}

fn compact_rows(rows: Vec<EdgeRow>) -> Box<[CompactEdgeRow]> {
    rows.into_iter()
        .map(|row| CompactEdgeRow {
            body: row.body,
            set: row.set,
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

fn validate_sequence_row(
    collision: &WorldCollision,
    graph: &TransportGraph,
    tables: &crate::transport::StateTables,
    sequence: &crate::transport::Sequence,
) -> Result<(), PackError> {
    let action = tables
        .actions
        .get(usize::from(sequence.action))
        .ok_or(SequenceFault::ActionIndex)
        .map_err(sequence_fault)?;
    let path = tables
        .paths
        .get(usize::from(sequence.path))
        .ok_or(SequenceFault::PathIndex)
        .map_err(sequence_fault)?;
    validate_sequence_path(collision, action, path)?;
    let crossing = graph
        .edge(sequence.crossing as usize)
        .ok_or(SequenceFault::CrossingIndex)
        .map_err(sequence_fault)?;
    let takeoff = crossing_takeoff(crossing)
        .ok_or(SequenceFault::PathTakeoff)
        .map_err(sequence_fault)?;
    validate_crossing_row(crossing, path, takeoff, action)
}

fn validate_sequence_path(
    collision: &WorldCollision,
    action: &crate::transport::OperateAction,
    path: &[WorldTile],
) -> Result<(), PackError> {
    if !(2..=64).contains(&path.len()) {
        return Err(sequence_fault(SequenceFault::PathLength));
    }
    if path.first() != Some(&action.stand) {
        return Err(sequence_fault(SequenceFault::PathStart));
    }
    if !collision.standable(action.stand) {
        return Err(sequence_fault(SequenceFault::PathStand));
    }
    if path.iter().any(|tile| tile.level != action.stand.level) {
        return Err(sequence_fault(SequenceFault::PathLevel));
    }
    for step in path.windows(2) {
        let delta = (step[1].x - step[0].x, step[1].z - step[0].z);
        if !crate::movement::step_ok(collision, step[0], delta) {
            return Err(sequence_fault(SequenceFault::PathStep));
        }
    }
    Ok(())
}

fn validate_crossing_row(
    crossing: crate::transport::EdgeRef<'_>,
    path: &[WorldTile],
    takeoff: WorldTile,
    action: &crate::transport::OperateAction,
) -> Result<(), PackError> {
    if path.last() != Some(&takeoff) {
        return Err(sequence_fault(SequenceFault::PathTakeoff));
    }
    if crossing.sequence().is_some() {
        return Err(sequence_fault(SequenceFault::CrossingRow));
    }
    if !has_state(crossing, action.var, action.to) {
        return Err(sequence_fault(SequenceFault::CrossingState));
    }
    Ok(())
}

fn validate_sequence_edge(
    graph: &TransportGraph,
    tables: &crate::transport::StateTables,
    edge: crate::transport::EdgeRef<'_>,
    sequence_index: u16,
) -> Result<(), PackError> {
    let sequence = tables
        .sequences
        .get(usize::from(sequence_index))
        .ok_or(SequenceFault::SequenceIndex)
        .map_err(sequence_fault)?;
    let action = tables
        .actions
        .get(usize::from(sequence.action))
        .ok_or(SequenceFault::ActionIndex)
        .map_err(sequence_fault)?;
    let crossing = graph
        .edge(sequence.crossing as usize)
        .ok_or(SequenceFault::CrossingIndex)
        .map_err(sequence_fault)?;
    if edge.takeoff() != Some(action.stand) {
        return Err(sequence_fault(SequenceFault::SequenceTakeoff));
    }
    if edge.walk_through() {
        return Err(sequence_fault(SequenceFault::SequenceWalkThrough));
    }
    if !same_crossing_shape(edge, crossing, action.ticks) {
        return Err(sequence_fault(SequenceFault::SequenceShape));
    }
    if edge
        .conditions()
        .iter()
        .any(|condition| matches!(condition, Condition::State(term) if term.var == action.var))
    {
        return Err(sequence_fault(SequenceFault::CrossingRequirement));
    }
    Ok(())
}

fn same_crossing_shape(
    edge: crate::transport::EdgeRef<'_>,
    crossing: crate::transport::EdgeRef<'_>,
    action_ticks: i32,
) -> bool {
    edge.kind() == crossing.kind()
        && edge.at() == crossing.at()
        && edge.to() == crossing.to()
        && edge.loc_id() == crossing.loc_id()
        && edge.option() == crossing.option()
        && edge.dir() == crossing.dir()
        && edge.open_loc_id() == crossing.open_loc_id()
        && edge.ticks() == action_ticks.saturating_add(crossing.ticks())
}

fn compact_body(body: &EdgeBody) -> Result<CompactEdgeBody, PackError> {
    let player_delta = if body.player_relative {
        Some(WorldTile {
            x: player_axis(body.to.x, body.at.x)?,
            z: player_axis(body.to.z, body.at.z)?,
            level: player_axis(body.to.level, body.at.level)?,
        })
    } else {
        None
    };
    let mut flags = 0;
    if body.takeoff.is_some() {
        flags |= TAKEOFF_PRESENT;
    }
    if player_delta.is_some() {
        flags |= PLAYER_RELATIVE;
    }
    if body.dir.is_some() {
        flags |= 1 << 2;
    }
    Ok(CompactEdgeBody {
        at: body.at,
        to: body.to,
        takeoff: body.takeoff.unwrap_or(body.at),
        player_delta: player_delta.unwrap_or(WorldTile {
            x: 0,
            z: 0,
            level: 0,
        }),
        loc_id: body.loc_id,
        option: body.option,
        ticks: body.ticks,
        open_loc_id: body.open_loc_id.unwrap_or(NO_OPEN_LOC),
        approach: pack_approach(body.approach),
        kind: body.kind,
        dir: body.dir.unwrap_or(DoorDir::N),
        flags,
        _pad: 0,
    })
}

fn player_axis(to: i32, at: i32) -> Result<i32, PackError> {
    to.checked_sub(at)
        .ok_or_else(|| PackError::BadLength("player-relative displacement overflows i32".into()))
}
