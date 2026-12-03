use api::query::loc_approach::LocApproach;
use api::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::pack::{PackError, SectionId};
use nav_planner::reachability::{
    AtlasTables, Chunk, ExceptionalTransition, ReachabilityAtlas, TeleportTemplate,
    COVERAGE_UNMATCHED_JOIN,
};
use nav_planner::transport::{
    EdgeFacts, TransportEdge, TransportGraphBuilder as TransportGraph, TransportKind,
};

use super::container::map_section;
use crate::pack::encode_with_atlas;

#[derive(Clone)]
struct Attribute {
    name: String,
    name_len_offset: usize,
    words_offset: usize,
    words: usize,
}

struct BodyAttribute {
    index: u8,
    words: Vec<usize>,
}

struct Body {
    start: usize,
    kind: u8,
    attributes: Vec<BodyAttribute>,
}

struct EdgeLayout {
    attributes: Vec<Attribute>,
    body_count_offset: usize,
    bodies: Vec<Body>,
    ordinary_rows_offset: usize,
    teleport_rows_offset: usize,
    ordinary_count: usize,
    teleport_count: usize,
}

fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn write_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn layout(edge: &[u8]) -> EdgeLayout {
    let attribute_count = usize::from(read_u16(edge, 0));
    let mut cursor = 2;
    let mut attributes = Vec::with_capacity(attribute_count);
    for _ in 0..attribute_count {
        let name_len_offset = cursor;
        let name_len = usize::from(edge[cursor]);
        cursor += 1;
        let name = std::str::from_utf8(&edge[cursor..cursor + name_len])
            .unwrap()
            .to_owned();
        cursor += name_len;
        let words_offset = cursor;
        let words = usize::from(edge[cursor]);
        cursor += 1;
        attributes.push(Attribute {
            name,
            name_len_offset,
            words_offset,
            words,
        });
    }

    let body_count_offset = cursor;
    let body_count = read_u32(edge, cursor) as usize;
    cursor += 4;
    let mut bodies = Vec::with_capacity(body_count);
    for _ in 0..body_count {
        let start = cursor;
        let kind = edge[cursor];
        cursor += 1 + 9 * 4;
        let body_attribute_count = usize::from(edge[cursor]);
        cursor += 1;
        let mut body_attributes = Vec::with_capacity(body_attribute_count);
        for _ in 0..body_attribute_count {
            let index = edge[cursor];
            cursor += 1;
            let words = attributes[usize::from(index)].words;
            let offsets = (0..words)
                .map(|_| {
                    let at = cursor;
                    cursor += 4;
                    at
                })
                .collect();
            body_attributes.push(BodyAttribute {
                index,
                words: offsets,
            });
        }
        bodies.push(Body {
            start,
            kind,
            attributes: body_attributes,
        });
    }

    let ordinary_count = read_u32(edge, cursor) as usize;
    cursor += 4;
    let ordinary_rows_offset = cursor;
    cursor += ordinary_count * 8;
    let teleport_count = read_u32(edge, cursor) as usize;
    cursor += 4;
    let teleport_rows_offset = cursor;
    cursor += teleport_count * 8;
    assert_eq!(
        cursor,
        edge.len(),
        "EDGE section fixture has trailing bytes"
    );
    EdgeLayout {
        attributes,
        body_count_offset,
        bodies,
        ordinary_rows_offset,
        teleport_rows_offset,
        ordinary_count,
        teleport_count,
    }
}

fn edge_section(pack: &[u8]) -> Vec<u8> {
    super::container::sections(pack)
        .into_iter()
        .find(|section| section.id == SectionId(*b"EDGE"))
        .expect("EDGE section exists")
        .body
}

fn mutate_edge(pack: &[u8], mutate: impl FnOnce(&mut [u8])) -> Vec<u8> {
    map_section(pack, SectionId(*b"EDGE"), |body| {
        let mut changed = body.to_vec();
        mutate(&mut changed);
        changed
    })
}

fn attribute_value_offset(pack: &[u8], body_index: usize, name: &str, word: usize) -> usize {
    let body = edge_section(pack);
    let parsed = layout(&body);
    let attribute_index = parsed
        .attributes
        .iter()
        .position(|attribute| attribute.name == name)
        .expect("edge attribute exists") as u8;
    let record = parsed.bodies.get(body_index).expect("body exists");
    let attribute = record
        .attributes
        .iter()
        .find(|attribute| attribute.index == attribute_index)
        .expect("body carries the requested attribute");
    *attribute.words.get(word).expect("attribute word exists")
}

fn row_offset(pack: &[u8], teleport: bool, row: usize) -> usize {
    let parsed = layout(&edge_section(pack));
    let (start, count) = if teleport {
        (parsed.teleport_rows_offset, parsed.teleport_count)
    } else {
        (parsed.ordinary_rows_offset, parsed.ordinary_count)
    };
    assert!(row < count);
    start + row * 8
}

fn change_attribute_word(pack: &[u8], body: usize, name: &str, word: usize, value: i32) -> Vec<u8> {
    let offset = attribute_value_offset(pack, body, name, word);
    mutate_edge(pack, |edge| {
        edge[offset..offset + 4].copy_from_slice(&value.to_le_bytes())
    })
}

fn atlas_for_rows(
    collision: &WorldCollision,
    edge_count: usize,
    teleport_count: usize,
) -> ReachabilityAtlas {
    let exceptional = (0..edge_count)
        .map(|edge| ExceptionalTransition {
            source: 0,
            destination: 0,
            edge: edge as u32,
            reason: COVERAGE_UNMATCHED_JOIN,
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let teleports = (0..teleport_count)
        .map(|teleport| TeleportTemplate {
            teleport: teleport as u32,
            landing_base: 0,
            reason: COVERAGE_UNMATCHED_JOIN,
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();
    ReachabilityAtlas::from_bake(
        collision,
        AtlasTables {
            chunks: Box::from(
                [Chunk {
                    palette_start: 0,
                    palette_count: 1,
                    index_start: 0,
                    index_len: 0,
                    bit_width: 0,
                }; 4],
            ),
            palette: Box::from([0]),
            indexes: Box::from([]),
            coverage: Box::from([]),
            exceptional,
            legacy_paint: Box::from([]),
            scatter: Box::from([]),
            base_to_condensed: Box::from([]),
            base_sizes: Box::from([]),
            movement_offsets: Box::from([0]),
            movement_runs: Box::from([]),
            transport_offsets: Box::from([0]),
            transport_runs: Box::from([]),
            conditional_offsets: Box::from([0]),
            conditional_joins: Box::from([]),
            teleports,
            sessions: Box::from([]),
            placements: Box::from([]),
            stands: Box::from([]),
        },
    )
    .unwrap()
}

fn edge_body(to_x: i32, loc_id: i32, requirement: i32) -> TransportEdge {
    use super::super::gated_door;
    let mut edge = gated_door(None);
    edge.to.x = to_x;
    edge.loc_id = loc_id;
    edge.item_req = vec![(requirement, 1)];
    edge
}

fn teleport_body(to_x: i32, requirement: i32) -> TransportEdge {
    let mut edge = edge_body(to_x, 0, requirement);
    edge.kind = TransportKind::Teleport;
    edge.at = WorldTile {
        x: 0,
        z: 0,
        level: 0,
    };
    edge.dir = None;
    edge.open_loc_id = None;
    edge
}

#[test]
fn alternating_rows_keep_producer_order_and_atlas_references_valid() {
    use super::super::tiny_collision;

    let collision = tiny_collision();
    let a1 = edge_body(1, 10, 1001);
    let b1 = edge_body(2, 11, 1002);
    let a2 = edge_body(1, 10, 1003);
    let t1 = teleport_body(1, 2001);
    let u1 = teleport_body(2, 2002);
    let t2 = teleport_body(1, 2003);
    let graph = TransportGraph {
        edges: vec![a1.clone(), b1.clone(), a2.clone()],
        teleports: vec![t1.clone(), u1.clone(), t2.clone()],
        ..TransportGraph::default()
    };
    let atlas = atlas_for_rows(&collision, graph.edges.len(), graph.teleports.len());
    atlas.validate(&collision, &graph).unwrap();

    let bytes = encode_with_atlas(
        &collision,
        &graph,
        &[],
        &atlas,
        crate::pack::SidecarSections::default(),
    )
    .unwrap();
    let (_, decoded, _, decoded_atlas) = nav_planner::pack::decode_full(&bytes).unwrap();

    let edge_bytes = edge_section(&bytes);
    let parsed = layout(&edge_bytes);
    decoded_atlas.validate(&collision, &decoded).unwrap();
    assert_eq!(
        decoded
            .edges()
            .map(|edge| edge.to_owned())
            .collect::<Vec<_>>(),
        vec![a1, b1, a2]
    );
    assert_eq!(
        decoded
            .teleports()
            .map(|edge| edge.to_owned())
            .collect::<Vec<_>>(),
        vec![t1, u1, t2]
    );
    assert_eq!(decoded.edge_count(), 3);
    assert_eq!(decoded.teleport_count(), 3);
    assert_eq!(parsed.bodies.len(), 4);
    assert_eq!(parsed.ordinary_count, 3);
    assert_eq!(parsed.teleport_count, 3);
    let ordinary_bodies = (0..parsed.ordinary_count)
        .map(|row| read_u32(&edge_bytes, parsed.ordinary_rows_offset + row * 8))
        .collect::<Vec<_>>();
    assert_eq!(ordinary_bodies[0], ordinary_bodies[2]);
    assert_ne!(ordinary_bodies[0], ordinary_bodies[1]);
    let teleport_bodies = (0..parsed.teleport_count)
        .map(|row| read_u32(&edge_bytes, parsed.teleport_rows_offset + row * 8))
        .collect::<Vec<_>>();
    assert_eq!(teleport_bodies[0], teleport_bodies[2]);
    assert_ne!(teleport_bodies[0], teleport_bodies[1]);
    assert_eq!(
        decoded
            .rows_at(decoded.edge(0).unwrap().at())
            .collect::<Vec<_>>(),
        vec![0, 1, 2],
        "the index retains alternating row indexes in producer order"
    );
    assert_eq!(
        nav_planner::pack::encode_atlas_sections(&decoded_atlas).unwrap(),
        nav_planner::pack::encode_atlas_sections(&atlas).unwrap()
    );
}

#[test]
fn edge_rows_reject_bad_body_and_requirement_set_indexes_and_unreferenced_bodies() {
    use super::super::{encode, tiny_collision};

    let mut graph = TransportGraph::default();
    graph.edges.push(edge_body(1, 10, 1001));
    let bytes = encode(&tiny_collision(), &graph, &[]).unwrap();
    let row = row_offset(&bytes, false, 0);

    let bad_body = mutate_edge(&bytes, |edge| {
        let body_count = read_u32(edge, layout(edge).body_count_offset);
        write_u32(edge, row, body_count);
    });
    assert!(matches!(
        nav_planner::pack::decode(&bad_body),
        Err(PackError::BadLength(_))
    ));

    let bad_set = mutate_edge(&bytes, |edge| {
        write_u32(edge, row + 4, u32::MAX);
    });
    assert!(matches!(
        nav_planner::pack::decode(&bad_set),
        Err(PackError::BadLength(_))
    ));

    let two_bodies = TransportGraph {
        edges: vec![edge_body(1, 10, 1001), edge_body(2, 11, 1002)],
        ..TransportGraph::default()
    };
    let two = encode(&tiny_collision(), &two_bodies, &[]).unwrap();
    let two_layout = layout(&edge_section(&two));
    assert_eq!(two_layout.bodies.len(), 2);
    let no_row_for_first_body = mutate_edge(&two, |edge| {
        write_u32(edge, two_layout.ordinary_rows_offset, 1);
    });
    assert!(matches!(
        nav_planner::pack::decode(&no_row_for_first_body),
        Err(PackError::BadLength(_))
    ));
}

#[test]
fn teleport_bodies_cannot_appear_in_the_ordinary_row_array() {
    use super::super::{encode, tiny_collision};

    let graph = TransportGraph {
        edges: vec![edge_body(1, 10, 1001)],
        teleports: vec![teleport_body(2, 2001)],
        ..TransportGraph::default()
    };
    let bytes = encode(&tiny_collision(), &graph, &[]).unwrap();
    let parsed = layout(&edge_section(&bytes));
    assert_eq!(parsed.bodies.len(), 2);
    assert_ne!(parsed.bodies[0].kind, parsed.bodies[1].kind);
    let bad = mutate_edge(&bytes, |edge| {
        write_u32(edge, parsed.ordinary_rows_offset, 1);
    });
    assert!(matches!(
        nav_planner::pack::decode(&bad),
        Err(PackError::BadLength(_))
    ));
}

#[test]
fn edge_attribute_registry_rejects_unknown_shapes_and_unregistered_six_word_names() {
    use super::super::{encode, gated_door, tiny_collision};

    let collision = tiny_collision();
    let mut graph = TransportGraph::default();
    let mut edge = gated_door(None);
    edge.kind = TransportKind::Ladder;
    graph.edges.push(edge);
    graph.approaches.push(Some(LocApproach {
        width: 2,
        length: 1,
        blocked_sides: 1,
    }));
    let bytes = encode(&collision, &graph, &[]).unwrap();
    let wrong_width = map_section(&bytes, SectionId(*b"EDGE"), |body| {
        let parsed = layout(body);
        let approach = parsed
            .attributes
            .iter()
            .find(|attribute| attribute.name == "approach")
            .unwrap();
        let mut changed = body.to_vec();
        changed[approach.words_offset] = 6;
        changed
    });
    assert!(matches!(
        nav_planner::pack::decode(&wrong_width),
        Err(PackError::UnknownEdgeAttribute { name }) if &*name == "approach"
    ));

    let unregistered_six_word_name = map_section(&bytes, SectionId(*b"EDGE"), |body| {
        let parsed = layout(body);
        let approach = parsed
            .attributes
            .iter()
            .find(|attribute| attribute.name == "approach")
            .unwrap();
        let name = b"stand-window";
        let mut changed = Vec::with_capacity(body.len() + name.len() - approach.name.len());
        changed.extend_from_slice(&body[..approach.name_len_offset]);
        changed.push(u8::try_from(name.len()).unwrap());
        changed.extend_from_slice(name);
        changed.push(6);
        changed.extend_from_slice(&body[approach.words_offset + 1..]);
        changed
    });
    assert!(matches!(
        nav_planner::pack::decode(&unregistered_six_word_name),
        Err(PackError::UnknownEdgeAttribute { name }) if &*name == "stand-window"
    ));
}

#[test]
fn existing_edge_payload_validations_still_reject_malformed_values() {
    use super::super::{encode, gate_window, gated_door, tiny_collision};
    use nav_planner::quest_gates::QuestGates;

    let collision = tiny_collision();

    let mut edge = gated_door(None);
    let bytes = encode(
        &collision,
        &TransportGraph {
            edges: vec![edge.clone()],
            ..Default::default()
        },
        &[],
    )
    .unwrap();
    let bad_kind = mutate_edge(&bytes, |section| {
        let parsed = layout(section);
        section[parsed.bodies[0].start] = 0xff;
    });
    assert!(matches!(
        nav_planner::pack::decode(&bad_kind),
        Err(PackError::BadLength(_))
    ));

    let bad_direction = change_attribute_word(&bytes, 0, "dir", 0, 5);
    assert!(matches!(
        nav_planner::pack::decode(&bad_direction),
        Err(PackError::BadLength(_))
    ));

    edge.item_req = vec![(995, 1)];
    let mut graph = TransportGraph::default();
    graph.edges.push(edge.clone());
    let bytes = encode(&collision, &graph, &[]).unwrap();
    let count_is_zero = super::requirements::mutate_term_word(&bytes, "held_min", 1, 0);
    assert!(matches!(
        nav_planner::pack::decode(&count_is_zero),
        Err(PackError::BadLength(_))
    ));

    edge.consumed_req = vec![(554, 1)];
    edge.item_returns = vec![(556, 1)];
    graph.edges = vec![edge.clone()];
    let bytes = encode(&collision, &graph, &[]).unwrap();
    let returns_without_spend =
        super::requirements::mutate_term_kind(&bytes, "consumes", "returns");
    assert!(matches!(
        nav_planner::pack::decode(&returns_without_spend),
        Err(PackError::BadLength(_))
    ));

    edge.takeoff = Some(WorldTile {
        x: 0,
        z: 0,
        level: 0,
    });
    graph.edges = vec![edge.clone()];
    let bytes = encode(&collision, &graph, &[]).unwrap();
    let invalid_takeoff_plane = change_attribute_word(&bytes, 0, "takeoff", 2, 1);
    assert!(matches!(
        nav_planner::pack::decode(&invalid_takeoff_plane),
        Err(PackError::BadLength(_))
    ));

    edge.takeoff = None;
    edge.kind = TransportKind::Ladder;
    graph.edges = vec![edge];
    graph.approaches = vec![Some(LocApproach {
        width: 2,
        length: 1,
        blocked_sides: 1,
    })];
    let bytes = encode(&collision, &graph, &[]).unwrap();
    let invalid_approach = change_attribute_word(&bytes, 0, "approach", 0, 0);
    assert!(matches!(
        nav_planner::pack::decode(&invalid_approach),
        Err(PackError::BadLength(_))
    ));

    let gate = gate_window("alice", "signal", Some(3), Some(3));
    let mut gate_edge = super::super::gated_door(Some(QuestGates::new([gate]).unwrap()));
    gate_edge.quest_req.clear();
    let gate_pack = encode(
        &collision,
        &TransportGraph {
            edges: vec![gate_edge],
            ..Default::default()
        },
        &[],
    )
    .unwrap();
    let invalid_gate = super::requirements::mutate_term_word(&gate_pack, "quest_window", 3, 4);
    assert!(matches!(
        nav_planner::pack::decode(&invalid_gate),
        Err(PackError::BadLength(_))
    ));
}
