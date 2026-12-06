//! V21 REQS and EDGE section encoder.

mod requirements;

use std::collections::HashMap;

use api::query::loc_approach::LocApproach;
use api::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::pack::{
    validate_resource_requirements, validate_takeoff_admission, EdgeAttribute, PackError,
    MAX_EDGE_ATTRIBUTE_WORDS,
};
use nav_planner::transport::{
    DoorDir, TransportEdge, TransportGraphBuilder as TransportGraph, TransportKind,
};

use requirements::{encode_requirements, requirement_terms, ReqsBuilder};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Body {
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
    approach: Option<(u8, u8, u8)>,
    walk_through: bool,
    sequence: Option<u16>,
}

#[derive(Debug, Clone, Copy)]
struct Row {
    body: u32,
    set: u32,
}

/// Encode the graph's requirement and edge tables in section order: REQS, EDGE.
pub(super) fn encode_transport(
    collision: &WorldCollision,
    graph: &TransportGraph,
    state_present: bool,
) -> Result<(Vec<u8>, Vec<u8>), PackError> {
    check_state_guard(graph, state_present)?;
    let mut reqs = ReqsBuilder::default();
    reqs.intern_set(Vec::new())?;
    let mut bodies = Vec::new();
    let mut body_indexes = HashMap::new();
    let mut rows = Vec::new();
    let mut teleport_rows = Vec::new();
    for (index, edge) in graph.edges.iter().enumerate() {
        if edge.kind == TransportKind::Teleport {
            return Err(PackError::BadLength(
                "teleport edge appears in the ordinary edge list".into(),
            ));
        }
        let approach = graph.approaches.get(index).copied().flatten();
        rows.push(join_edge(
            collision,
            edge,
            approach,
            &mut reqs,
            &mut bodies,
            &mut body_indexes,
        )?);
    }
    for edge in &graph.teleports {
        if edge.kind != TransportKind::Teleport {
            return Err(PackError::BadLength(
                "non-teleport edge appears in the teleport list".into(),
            ));
        }
        teleport_rows.push(join_edge(
            collision,
            edge,
            None,
            &mut reqs,
            &mut bodies,
            &mut body_indexes,
        )?);
    }
    let sets = reqs.ordered_sets()?;
    let reqs_bytes = encode_requirements(&reqs.strings.values, &sets)?;
    let edges_bytes = encode_edges(&bodies, &rows, &teleport_rows)?;
    Ok((reqs_bytes, edges_bytes))
}

/// The STAT/ACTS guard: state edge attributes cannot be encoded without state.
fn check_state_guard(graph: &TransportGraph, state_present: bool) -> Result<(), PackError> {
    if state_present {
        return Ok(());
    }
    let carries_state = graph
        .edges
        .iter()
        .chain(&graph.teleports)
        .any(edge_carries_state);
    if carries_state {
        return Err(PackError::BadLength(
            "state edge attributes require STAT and ACTS".into(),
        ));
    }
    Ok(())
}

/// Whether one edge carries state attributes that need STAT and ACTS.
fn edge_carries_state(edge: &TransportEdge) -> bool {
    edge.extra.as_ref().is_some_and(|extra| {
        !extra.conditions.is_empty() || extra.walk_through || extra.sequence.is_some()
    })
}

/// Validate one edge, encode its body and requirement set, and intern both.
fn join_edge(
    collision: &WorldCollision,
    edge: &TransportEdge,
    approach: Option<LocApproach>,
    reqs: &mut ReqsBuilder,
    bodies: &mut Vec<Body>,
    body_indexes: &mut HashMap<Body, u32>,
) -> Result<Row, PackError> {
    validate_edge(collision, edge, approach)?;
    let body = body_from_edge(edge, approach)?;
    let body_index = intern_body(body, bodies, body_indexes)?;
    let terms = requirement_terms(edge, &mut reqs.strings)?;
    let set = reqs.intern_set(terms)?;
    Ok(Row {
        body: body_index,
        set,
    })
}

fn validate_edge(
    collision: &WorldCollision,
    edge: &TransportEdge,
    approach: Option<LocApproach>,
) -> Result<(), PackError> {
    if edge.player_delta.is_some()
        && !matches!(edge.kind, TransportKind::Ladder | TransportKind::Stairs)
    {
        return Err(PackError::BadLength(
            "player-relative landing is only valid for ladders and stairs".into(),
        ));
    }
    if edge.open_loc_id == Some(-1) {
        return Err(PackError::BadLength(
            "open_loc -1 is reserved for an absent value".into(),
        ));
    }
    if edge.wildy_cap.is_some_and(|cap| cap < 0) {
        return Err(PackError::BadLength(
            "wildy_max must be a non-negative level".into(),
        ));
    }
    if let Some(approach) = approach {
        validate_approach(edge.kind, approach)?;
    }
    if let Some(takeoff) = edge.takeoff {
        if edge
            .extra
            .as_ref()
            .is_some_and(|extra| extra.sequence.is_some())
        {
            if !collision.standable(takeoff) {
                return Err(PackError::BadLength(
                    "sequence stand takeoff is not standable".into(),
                ));
            }
        } else {
            validate_takeoff_admission(collision, edge, takeoff, approach)?;
        }
    }
    validate_resource_requirements(edge)
}

fn validate_approach(kind: TransportKind, approach: LocApproach) -> Result<(), PackError> {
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

fn body_from_edge(edge: &TransportEdge, approach: Option<LocApproach>) -> Result<Body, PackError> {
    let to = edge
        .landing_from(edge.at)
        .ok_or_else(|| PackError::BadLength("transport landing overflows its anchor".into()))?;
    Ok(Body {
        kind: edge.kind,
        at: edge.at,
        to,
        loc_id: edge.loc_id,
        option: edge.option,
        ticks: edge.ticks,
        takeoff: edge.takeoff,
        player_relative: edge.player_delta.is_some(),
        dir: edge.dir,
        open_loc_id: edge.open_loc_id,
        approach: approach.map(|value| (value.width, value.length, value.blocked_sides)),
        walk_through: edge
            .extra
            .as_deref()
            .is_some_and(|extra| extra.walk_through),
        sequence: edge.extra.as_deref().and_then(|extra| extra.sequence),
    })
}

fn intern_body(
    body: Body,
    bodies: &mut Vec<Body>,
    indexes: &mut HashMap<Body, u32>,
) -> Result<u32, PackError> {
    if let Some(index) = indexes.get(&body) {
        return Ok(*index);
    }
    let index = checked_u32(bodies.len(), "EDGE body")?;
    bodies.push(body);
    indexes.insert(body, index);
    Ok(index)
}

fn encode_edges(bodies: &[Body], rows: &[Row], teleports: &[Row]) -> Result<Vec<u8>, PackError> {
    let size = checked_edges_size(bodies, rows, teleports)?;
    let mut out = Vec::new();
    reserve(&mut out, size, "EDGE")?;
    write_edge_attributes(&mut out)?;
    write_edge_bodies(&mut out, bodies)?;
    write_rows(&mut out, rows)?;
    write_rows(&mut out, teleports)?;
    if out.len() != size {
        return Err(PackError::BadLength(format!(
            "encoded EDGE length {} differs from checked size {size}",
            out.len()
        )));
    }
    Ok(out)
}

/// The EDGE preflight counts and the total wire size of the section.
fn checked_edges_size(
    bodies: &[Body],
    rows: &[Row],
    teleports: &[Row],
) -> Result<usize, PackError> {
    checked_u16(EdgeAttribute::ALL.len(), "EDGE attribute")?;
    checked_u32(bodies.len(), "EDGE body")?;
    checked_u32(rows.len(), "EDGE row")?;
    checked_u32(teleports.len(), "EDGE teleport row")?;

    let mut size = 2usize;
    for attribute in EdgeAttribute::ALL {
        let name = attribute.name().as_bytes();
        checked_u8(name.len(), "EDGE attribute name")?;
        if attribute.words() > MAX_EDGE_ATTRIBUTE_WORDS {
            return Err(PackError::BadLength(format!(
                "EDGE attribute {} exceeds six words",
                attribute.name()
            )));
        }
        size = add_size(size, 2 + name.len(), "EDGE attributes")?;
    }
    size = add_size(size, 4, "EDGE body count")?;
    for body in bodies {
        let attr_count = body_attribute_count(*body);
        checked_u8(attr_count, "EDGE body attribute")?;
        size = add_size(size, 38, "EDGE body")?;
        for attribute in EdgeAttribute::ALL {
            if body_has_attribute(*body, attribute) {
                size = add_size(
                    size,
                    1 + usize::from(attribute.words()) * 4,
                    "EDGE body attribute",
                )?;
            }
        }
    }
    size = add_size(
        size,
        4 + rows.len() * 8 + 4 + teleports.len() * 8,
        "EDGE rows",
    )?;
    Ok(size)
}

/// The edge attribute table: name and word count per attribute.
fn write_edge_attributes(out: &mut Vec<u8>) -> Result<(), PackError> {
    out.extend_from_slice(&checked_u16(EdgeAttribute::ALL.len(), "EDGE attribute")?.to_le_bytes());
    for attribute in EdgeAttribute::ALL {
        let name = attribute.name().as_bytes();
        out.push(checked_u8(name.len(), "EDGE attribute name")?);
        out.extend_from_slice(name);
        out.push(attribute.words());
    }
    Ok(())
}

/// The edge body records.
fn write_edge_bodies(out: &mut Vec<u8>, bodies: &[Body]) -> Result<(), PackError> {
    out.extend_from_slice(&checked_u32(bodies.len(), "EDGE body")?.to_le_bytes());
    for body in bodies {
        write_edge_body(out, *body)?;
    }
    Ok(())
}

/// One edge body record: fixed fields plus its present attributes.
fn write_edge_body(out: &mut Vec<u8>, body: Body) -> Result<(), PackError> {
    out.push(kind_to_wire(body.kind)?);
    for value in [
        body.at.x,
        body.at.z,
        body.at.level,
        body.to.x,
        body.to.z,
        body.to.level,
        body.loc_id,
        body.option,
        body.ticks,
    ] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.push(checked_u8(
        body_attribute_count(body),
        "EDGE body attribute",
    )?);
    for (index, attribute) in EdgeAttribute::ALL.into_iter().enumerate() {
        if !body_has_attribute(body, attribute) {
            continue;
        }
        out.push(index as u8);
        write_body_attribute(out, body, attribute);
    }
    Ok(())
}

/// The payload of one present body attribute.
fn write_body_attribute(out: &mut Vec<u8>, body: Body, attribute: EdgeAttribute) {
    match attribute {
        EdgeAttribute::Takeoff => {
            let tile = body.takeoff.expect("presence checked");
            for value in [tile.x, tile.z, tile.level] {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        EdgeAttribute::PlayerRelative => {}
        EdgeAttribute::Dir => out.extend_from_slice(
            &i32::from(dir_to_wire(body.dir.expect("presence checked"))).to_le_bytes(),
        ),
        EdgeAttribute::OpenLoc => {
            out.extend_from_slice(&body.open_loc_id.expect("presence checked").to_le_bytes())
        }
        EdgeAttribute::Approach => {
            let (width, length, blocked_sides) = body.approach.expect("presence checked");
            for value in [width, length, blocked_sides] {
                out.extend_from_slice(&i32::from(value).to_le_bytes());
            }
        }
        EdgeAttribute::WalkThrough => {}
        EdgeAttribute::Sequence => out
            .extend_from_slice(&i32::from(body.sequence.expect("presence checked")).to_le_bytes()),
    }
}

fn body_attribute_count(body: Body) -> usize {
    usize::from(u8::from(body.takeoff.is_some()))
        + usize::from(u8::from(body.player_relative))
        + usize::from(u8::from(body.dir.is_some()))
        + usize::from(u8::from(body.open_loc_id.is_some()))
        + usize::from(u8::from(body.approach.is_some()))
        + usize::from(u8::from(body.walk_through))
        + usize::from(u8::from(body.sequence.is_some()))
}

fn body_has_attribute(body: Body, attribute: EdgeAttribute) -> bool {
    match attribute {
        EdgeAttribute::Takeoff => body.takeoff.is_some(),
        EdgeAttribute::PlayerRelative => body.player_relative,
        EdgeAttribute::Dir => body.dir.is_some(),
        EdgeAttribute::OpenLoc => body.open_loc_id.is_some(),
        EdgeAttribute::Approach => body.approach.is_some(),
        EdgeAttribute::WalkThrough => body.walk_through,
        EdgeAttribute::Sequence => body.sequence.is_some(),
    }
}

fn write_rows(out: &mut Vec<u8>, rows: &[Row]) -> Result<(), PackError> {
    out.extend_from_slice(&checked_u32(rows.len(), "EDGE row")?.to_le_bytes());
    for row in rows {
        out.extend_from_slice(&row.body.to_le_bytes());
        out.extend_from_slice(&row.set.to_le_bytes());
    }
    Ok(())
}

fn kind_to_wire(kind: TransportKind) -> Result<u8, PackError> {
    match kind {
        TransportKind::Door => Ok(0),
        TransportKind::Ladder => Ok(1),
        TransportKind::Stairs => Ok(2),
        TransportKind::Boat => Ok(3),
        TransportKind::Teleport => Ok(4),
        TransportKind::AgilityShortcut => Ok(5),
        TransportKind::Glider => Ok(6),
        TransportKind::SpiritTree => Ok(7),
        TransportKind::Npc => Ok(8),
        TransportKind::EssenceExit => Err(PackError::BadLength(
            "the essence return is synthesized at runtime and cannot be packed".into(),
        )),
    }
}

fn dir_to_wire(dir: DoorDir) -> u8 {
    match dir {
        DoorDir::N => 1,
        DoorDir::E => 2,
        DoorDir::S => 3,
        DoorDir::W => 4,
    }
}

fn checked_u8(value: usize, what: &str) -> Result<u8, PackError> {
    u8::try_from(value).map_err(|_| PackError::BadLength(format!("{what} count exceeds u8")))
}

fn checked_u16(value: usize, what: &str) -> Result<u16, PackError> {
    u16::try_from(value).map_err(|_| PackError::BadLength(format!("{what} count exceeds u16")))
}

fn checked_u32(value: usize, what: &str) -> Result<u32, PackError> {
    u32::try_from(value).map_err(|_| PackError::BadLength(format!("{what} count exceeds u32")))
}

fn checked_add(value: usize, extra: usize, what: &str) -> Result<usize, PackError> {
    value
        .checked_add(extra)
        .ok_or_else(|| PackError::BadLength(format!("{what} size overflows usize")))
}

fn add_size(total: usize, extra: usize, what: &str) -> Result<usize, PackError> {
    checked_add(total, extra, what)
}

fn reserve(out: &mut Vec<u8>, size: usize, section: &str) -> Result<(), PackError> {
    out.try_reserve_exact(size).map_err(|error| {
        PackError::BadLength(format!(
            "cannot reserve {size} bytes for {section}: {error}"
        ))
    })
}
