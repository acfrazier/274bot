use std::collections::HashSet;
use std::io::{Cursor, Read, Seek};
use std::sync::Arc;

use allocation_counter::{measure, AllocationInfo};
use api::query::loc_approach::LocApproach;
use api::selected::{FactKey, QuestGate};
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::contract::SearchGraphEnvelope;
use crate::pack::{self, SectionId};
use crate::quest_gates::{QuestEvidence, QuestGates};
use crate::reachability::ReachabilityAtlas;
use crate::router::{find_many_with, inventory_can_grow, FindOptions, Leg, Relax};
use crate::test_support::{stamp, Resolved};
use crate::transport::{
    EdgeBody, EdgeFacts, EdgeRef, EdgeRow, ReqSet, RowRun, TransportEdge, TransportGraph,
    TransportGraphBuilder, TransportKind,
};
use crate::world::NavWorld;
use crate::world_state::WorldState;

// V21 compact graph: measured 849,748 B retained, 794,980 B transient, 561
// allocations. Apply 5% headroom and round up to eight bytes.
const SYNTHETIC_WORLD_LIMIT: i64 = 892_240;
const SYNTHETIC_WORLD_TRANSIENT_LIMIT: u64 = 834_736;
const SYNTHETIC_WORLD_ALLOCATION_LIMIT: u64 = 590;
// V21 compact graph: measured 553,540 B; +5% -> 581,224 B.
const SYNTHETIC_GRAPH_LIMIT: i64 = 581_224;
const _: () = assert!(SYNTHETIC_GRAPH_LIMIT <= 1_048_576);
const _: () = assert!(SYNTHETIC_GRAPH_LIMIT.rem_euclid(8) == 0);
// V21 measured 794,980 B of temporary graph storage; +5% -> 834,736 B.
const SYNTHETIC_GRAPH_TRANSIENT_LIMIT: u64 = 834_736;

const GRID_SIDE: usize = 256;
const REFERENCE_BODY_COUNT: usize = 3_742;
const REFERENCE_ROW_COUNT: usize = 21_919;
const REFERENCE_TELEPORT_ROWS: usize = 47;
const REFERENCE_EMPTY_ROWS: usize = 2_851;
const REFERENCE_TERM_COUNT: usize = 444;
const REFERENCE_SET_COUNT: usize = 218;
const REFERENCE_LIST_VALUES: usize = 1_760;
const PINNED_BODIES: usize = 550;
const PINNED_TILES: usize = 494;
const REFERENCE_PINNED_ROWS: usize = 18_723;

#[derive(Clone, Copy)]
struct Body {
    kind: u8,
    at: WorldTile,
    to: WorldTile,
    takeoff: Option<WorldTile>,
}

struct ReferenceFixture {
    bytes: Vec<u8>,
    collision: WorldCollision,
    plain_start: WorldTile,
    plain_goal: WorldTile,
    alternatives_start: WorldTile,
    alternatives_goal: WorldTile,
}

fn reference_fixture() -> ReferenceFixture {
    reference_fixture_with_extra_rows(0)
}

fn reference_fixture_with_extra_rows(extra_rows: usize) -> ReferenceFixture {
    let plain_start = station(0);
    let plain_goal = station(200);
    let alternatives_start = station(500);
    let alternatives_goal = station(540);
    let mut open_tiles = Vec::with_capacity(696);
    open_tiles.extend((0..=200).map(station));
    open_tiles.extend((500..=540).map(station));
    open_tiles.extend((1_000..1_367).map(station));
    open_tiles.extend((1_400..1_459).map(station));
    open_tiles.extend((2_000..2_028).map(station));
    let collision = isolated_collision(GRID_SIDE, GRID_SIDE, &open_tiles);
    let bytes = pack_bytes(
        &collision,
        &reference_requirements(),
        &reference_edges(extra_rows),
    );
    ReferenceFixture {
        bytes,
        collision,
        plain_start,
        plain_goal,
        alternatives_start,
        alternatives_goal,
    }
}

pub(crate) fn empty_world_pack(collision: &WorldCollision) -> Vec<u8> {
    pack_bytes(collision, &empty_requirements(), &empty_edges())
}

fn station(index: usize) -> WorldTile {
    let row = index / 128;
    let column = index % 128;
    let x = if row.is_multiple_of(2) {
        column
    } else {
        127 - column
    };
    WorldTile {
        x: (x * 2) as i32,
        z: (row * 2) as i32,
        level: 0,
    }
}

fn isolated_collision(width: usize, height: usize, open_tiles: &[WorldTile]) -> WorldCollision {
    let plane_cells = width * height;
    let cells = plane_cells * 4;
    let mut blocked = vec![u64::MAX; cells.div_ceil(64)];
    for tile in open_tiles {
        let index = tile.level as usize * plane_cells + (tile.z as usize) * width + tile.x as usize;
        blocked[index >> 6] &= !(1u64 << (index & 63));
    }
    WorldCollision {
        origin: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        width,
        height,
        walk: vec![0; cells],
        blocked,
        flags: None,
    }
}

fn empty_requirements() -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    put_u16(&mut out, 0); // kinds
    put_u32(&mut out, 0); // strings
    put_u32(&mut out, 0); // terms
    put_u32(&mut out, 1); // set 0 is empty
    put_u32(&mut out, 0);
    put_u16(&mut out, 0);
    out
}

fn reference_requirements() -> Vec<u8> {
    let mut out = Vec::new();
    put_u16(&mut out, 4);
    write_kind(&mut out, "held_min", 2, &[0, 0], 0);
    write_kind(&mut out, "absent_held", 0, &[], 1);
    write_kind(&mut out, "consumes", 2, &[0, 0], 0);
    write_kind(&mut out, "returns", 2, &[0, 0], 0);
    put_u32(&mut out, 0); // strings
    put_u32(&mut out, REFERENCE_TERM_COUNT as u32);

    let mut term_count = 0usize;
    let mut absent_terms = 0usize;
    let mut list_values = 0usize;
    let mut sets = Vec::with_capacity(REFERENCE_SET_COUNT);
    sets.push((0usize, 0usize));
    for set in 1..REFERENCE_SET_COUNT {
        let first = term_count;
        if set <= 216 && set != 2 && set != 3 {
            out.push(0); // held_min
            put_i32(&mut out, 1);
            put_i32(&mut out, 1);
            term_count += 1;
        }
        let absent_count = match set {
            2..=13 => 2,
            14..=215 => 1,
            216 => 2,
            _ => 0,
        };
        for _ in 0..absent_count {
            out.push(1); // absent_held
            let count = if absent_terms < 164 { 8 } else { 7 };
            put_u16(&mut out, count as u16);
            for _ in 0..count {
                put_i32(&mut out, 100_000 + list_values as i32);
                list_values += 1;
            }
            absent_terms += 1;
            term_count += 1;
        }
        if set == 217 {
            out.push(2); // consumes
            put_i32(&mut out, 42);
            put_i32(&mut out, 1);
            out.push(3); // returns
            put_i32(&mut out, 42);
            put_i32(&mut out, 1);
            term_count += 2;
        }
        sets.push((first, term_count - first));
    }
    assert_eq!(term_count, REFERENCE_TERM_COUNT);
    assert_eq!(absent_terms, 228);
    assert_eq!(list_values, REFERENCE_LIST_VALUES);
    assert_eq!(sets.len(), REFERENCE_SET_COUNT);
    put_u32(&mut out, REFERENCE_SET_COUNT as u32);
    for (first, count) in sets {
        put_u32(&mut out, first as u32);
        put_u16(&mut out, count as u16);
    }
    out
}

fn write_kind(out: &mut Vec<u8>, name: &str, words: u8, word_types: &[u8], list_type: u8) {
    out.push(name.len() as u8);
    out.extend_from_slice(name.as_bytes());
    out.push(words);
    out.extend_from_slice(word_types);
    out.push(list_type);
}

fn empty_edges() -> Vec<u8> {
    let mut out = Vec::with_capacity(14);
    put_u16(&mut out, 0); // attributes
    put_u32(&mut out, 0); // bodies
    put_u32(&mut out, 0); // transport rows
    put_u32(&mut out, 0); // teleport rows
    out
}

fn reference_edges(extra_rows: usize) -> Vec<u8> {
    let mut counts = vec![1usize; REFERENCE_BODY_COUNT];
    counts[3_272..3_679].fill(45);
    counts[3_679..3_719].fill(2);
    counts[3_719..3_722].fill(4);
    counts[3_722..3_742].fill(12);
    assert_eq!(counts.iter().sum::<usize>(), REFERENCE_ROW_COUNT);

    let mut bodies = Vec::with_capacity(REFERENCE_BODY_COUNT);
    for index in 0..REFERENCE_BODY_COUNT {
        let anchor = WorldTile {
            x: ((index % 128) * 2 + 1) as i32,
            z: (index / 128) as i32,
            level: 0,
        };
        bodies.push(Body {
            kind: if index < REFERENCE_TELEPORT_ROWS {
                4
            } else {
                1
            },
            at: anchor,
            to: anchor,
            takeoff: None,
        });
    }

    let mut row_starts = Vec::with_capacity(REFERENCE_BODY_COUNT);
    let mut row_sets = Vec::with_capacity(REFERENCE_ROW_COUNT);
    for &count in &counts {
        row_starts.push(row_sets.len());
        row_sets.resize(row_sets.len() + count, 0);
    }

    for step in 0..200 {
        let at = station(step);
        bodies[47 + step] = Body {
            kind: 1,
            at,
            to: station(step + 1),
            takeoff: None,
        };
    }
    for step in 0..407 {
        let takeoff = if step < 40 {
            station(500 + step)
        } else {
            station(1_000 + step - 40)
        };
        bodies[3_272 + step] = Body {
            kind: 1,
            at: takeoff,
            to: if step < 40 {
                station(501 + step)
            } else {
                takeoff
            },
            takeoff: Some(takeoff),
        };
        if step < 40 {
            let start = row_starts[3_272 + step];
            row_sets[start..start + 44].fill(1);
        }
    }

    for step in 0..36 {
        let tile = station(1_400 + step);
        bodies[3_679 + step] = Body {
            kind: 1,
            at: tile,
            to: tile,
            takeoff: Some(tile),
        };
    }
    for step in 0..3 {
        let tile = station(1_436 + step);
        bodies[3_719 + step] = Body {
            kind: 1,
            at: tile,
            to: tile,
            takeoff: Some(tile),
        };
    }
    for step in 0..20 {
        let tile = station(1_439 + step);
        bodies[3_722 + step] = Body {
            kind: 1,
            at: tile,
            to: tile,
            takeoff: Some(tile),
        };
    }
    for step in 0..84 {
        let tile = if step < 56 {
            station(1_000 + step)
        } else {
            station(2_000 + step - 56)
        };
        bodies[247 + step] = Body {
            kind: 1,
            at: tile,
            to: tile,
            takeoff: Some(tile),
        };
    }
    assert_eq!(407 + 36 + 3 + 20 + 84, PINNED_BODIES);
    let pinned_rows: usize = counts
        .iter()
        .zip(&bodies)
        .filter(|(_, body)| body.takeoff.is_some())
        .map(|(&count, _)| count)
        .sum();
    assert_eq!(pinned_rows, REFERENCE_PINNED_ROWS);

    let mut non_route_rows = Vec::with_capacity(19_872);
    for (body, &count) in counts.iter().enumerate() {
        if body < 247 || (3_272..3_312).contains(&body) {
            continue;
        }
        let start = row_starts[body];
        non_route_rows.extend(start..start + count);
    }
    assert_eq!(non_route_rows.len(), 19_872);
    for (offset, set) in (2..REFERENCE_SET_COUNT - 1).enumerate() {
        row_sets[non_route_rows[offset]] = set as u32;
    }
    for (offset, &row) in non_route_rows[216..216 + 17_092].iter().enumerate() {
        row_sets[row] = (14 + offset % 203) as u32;
    }
    row_sets[0] = 217; // the return row is a teleport-only inventory probe
    let empty_rows = row_sets.iter().filter(|&&set| set == 0).count();
    assert_eq!(empty_rows, REFERENCE_EMPTY_ROWS);

    let mut out = Vec::new();

    put_u16(&mut out, 1); // attributes
    out.push(7);
    out.extend_from_slice(b"takeoff");
    out.push(3);
    put_u32(&mut out, REFERENCE_BODY_COUNT as u32);
    for body in &bodies {
        out.push(body.kind);
        for value in [
            body.at.x,
            body.at.z,
            body.at.level,
            body.to.x,
            body.to.z,
            body.to.level,
        ] {
            put_i32(&mut out, value);
        }
        put_i32(&mut out, 0); // loc id
        put_i32(&mut out, 0); // option
        put_i32(&mut out, 1); // ticks
        if let Some(takeoff) = body.takeoff {
            out.push(1);
            out.push(0); // takeoff attribute index
            for value in [takeoff.x, takeoff.z, takeoff.level] {
                put_i32(&mut out, value);
            }
        } else {
            out.push(0);
        }
    }

    let mut transport_rows =
        Vec::with_capacity(REFERENCE_ROW_COUNT - REFERENCE_TELEPORT_ROWS + extra_rows);
    let mut teleport_rows = Vec::with_capacity(REFERENCE_TELEPORT_ROWS);
    for (body, &count) in counts.iter().enumerate() {
        let start = row_starts[body];
        let rows = if body < REFERENCE_TELEPORT_ROWS {
            &mut teleport_rows
        } else {
            &mut transport_rows
        };
        for local in 0..count {
            rows.push((body as u32, row_sets[start + local]));
        }
    }
    assert_eq!(
        transport_rows.len(),
        REFERENCE_ROW_COUNT - REFERENCE_TELEPORT_ROWS
    );
    assert_eq!(teleport_rows.len(), REFERENCE_TELEPORT_ROWS);
    transport_rows.extend(std::iter::repeat_n(
        (REFERENCE_TELEPORT_ROWS as u32, 0),
        extra_rows,
    ));
    put_u32(&mut out, transport_rows.len() as u32);
    for (body, set) in transport_rows {
        put_u32(&mut out, body);
        put_u32(&mut out, set);
    }
    put_u32(&mut out, teleport_rows.len() as u32);
    for (body, set) in teleport_rows {
        put_u32(&mut out, body);
        put_u32(&mut out, set);
    }
    out
}

fn pack_bytes(collision: &WorldCollision, requirements: &[u8], edges: &[u8]) -> Vec<u8> {
    let atlas = ReachabilityAtlas::unlabeled(collision).expect("fixture geometry is valid");
    let [labels, graph, placements, stands] =
        pack::encode_atlas_sections(&atlas).expect("unlabeled atlas encodes");
    let mut wild = Vec::with_capacity(12);
    put_u32(&mut wild, 0);
    put_i32(&mut wild, 1);
    put_i32(&mut wild, 0);
    let mut zones = Vec::with_capacity(20);
    for _ in 0..5 {
        put_u32(&mut zones, 0);
    }
    let mut sections = vec![
        (SectionId::GEOM, geometry_bytes(collision)),
        (SectionId::WALK, collision.walk.clone()),
        (SectionId::BLKD, blocked_bytes(collision)),
        (SectionId::REQS, requirements.to_vec()),
        (SectionId::EDGE, edges.to_vec()),
        (SectionId::BANK, 0u32.to_le_bytes().to_vec()),
        (SectionId::WILD, wild),
        (SectionId::ZONE, zones),
        (SectionId::THRT, 0u32.to_le_bytes().to_vec()),
        (SectionId::MWAY, 0u32.to_le_bytes().to_vec()),
        (SectionId::RLAB, labels),
        (SectionId::RGRA, graph),
        (SectionId::RPLC, placements),
        (SectionId::RSTD, stands),
    ];
    assert_eq!(sections.len(), pack::REQUIRED_SECTIONS.len());
    for (index, ((id, _), required)) in sections.iter().zip(pack::REQUIRED_SECTIONS).enumerate() {
        assert_eq!(*id, required.id, "fixture section order {index}");
    }

    let count = sections.len();
    let table_end = pack::HEADER_BYTES + count * pack::ENTRY_BYTES;
    let mut bytes = vec![0; table_end];
    bytes[..4].copy_from_slice(pack::MAGIC);
    bytes[4] = pack::VERSION;
    bytes[8..12].copy_from_slice(&(count as u32).to_le_bytes());
    for (index, ((id, body), required)) in
        sections.drain(..).zip(pack::REQUIRED_SECTIONS).enumerate()
    {
        let offset = bytes.len().next_multiple_of(8);
        bytes.resize(offset, 0);
        bytes.extend_from_slice(&body);
        let start = pack::HEADER_BYTES + index * pack::ENTRY_BYTES;
        let entry = &mut bytes[start..start + pack::ENTRY_BYTES];
        entry[..4].copy_from_slice(&id.0);
        entry[4..6].copy_from_slice(&required.version.to_le_bytes());
        entry[6..8].copy_from_slice(&pack::REQUIRED.to_le_bytes());
        entry[8..16].copy_from_slice(&(offset as u64).to_le_bytes());
        entry[16..24].copy_from_slice(&(body.len() as u64).to_le_bytes());
    }
    bytes
}

fn geometry_bytes(collision: &WorldCollision) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    for value in [
        collision.origin.x,
        collision.origin.z,
        collision.origin.level,
    ] {
        put_i32(&mut out, value);
    }
    put_u32(&mut out, collision.width as u32);
    put_u32(&mut out, collision.height as u32);
    out
}

fn blocked_bytes(collision: &WorldCollision) -> Vec<u8> {
    let mut out = Vec::with_capacity(collision.blocked.len() * 8);
    for word in &collision.blocked {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn decoded_reference_world(fixture: &ReferenceFixture) -> NavWorld {
    NavWorld::from_bytes(&fixture.bytes).expect("synthetic V21 fixture decodes")
}

pub(crate) fn measure_transport_graph(
    reader: &mut (impl Read + Seek),
    length: u64,
    collision: &WorldCollision,
) -> (AllocationInfo, TransportGraph) {
    let mut graph = None;
    let allocation = measure(|| {
        graph = Some(
            pack::decode_transport(reader, length, collision).expect("transport sections decode"),
        );
    });
    (
        allocation,
        graph.expect("decoder returned the retained graph"),
    )
}

fn measure_fixture_graph(fixture: &ReferenceFixture) -> (AllocationInfo, TransportGraph) {
    measure_transport_graph(
        &mut Cursor::new(fixture.bytes.as_slice()),
        fixture.bytes.len() as u64,
        &fixture.collision,
    )
}

fn assert_route_shape(
    world: &NavWorld,
    from: WorldTile,
    to: WorldTile,
    transitions: usize,
    settled: usize,
    station_start: usize,
    allocation_limit: (i64, u64, u64),
) {
    let targets = [to];
    let state = WorldState::empty();
    let mut routes = None;
    let allocation = measure(|| {
        routes = Some(find_many_with(
            &world.collision,
            &world.graph,
            from,
            &targets,
            FindOptions::default(),
            &state,
        ));
    });
    let routes = routes.expect("search retained its result");
    let (retained, peak, count) = allocation_limit;
    eprintln!(
        "find {transitions}: settled={} retained={} peak={} allocations={}",
        routes.settled(),
        allocation.bytes_current,
        allocation.bytes_max,
        allocation.count_total
    );
    assert!(allocation.bytes_current <= retained);
    assert!(allocation.bytes_max <= peak);
    assert!(allocation.count_total <= count);
    assert_eq!(routes.settled(), settled);
    let cost = routes.results()[0].expect("the synthetic route reaches its target");
    assert_eq!(cost.ticks, transitions as f64);
    assert_eq!(cost.settled_at, settled);
    let route = routes.route(0).expect("the target route reconstructs");
    assert_eq!(route.dest, to);
    assert_eq!(route.ticks, transitions as f64);
    let actual: Vec<_> = route
        .legs
        .iter()
        .filter_map(|leg| match leg {
            Leg::Transport { edge } => Some(edge.to),
            Leg::Walk { .. } | Leg::Operate { .. } => None,
        })
        .collect();
    let expected: Vec<_> = (1..=transitions)
        .map(|step| station(station_start + step))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn decode_reference_shape_stays_inside_the_initial_storage_ceiling() {
    let fixture = reference_fixture();
    let mut world = None;
    let allocation = measure(|| {
        world = Some(decoded_reference_world(&fixture));
    });
    let world = world.expect("whole-world decode retains its result");
    let retained = allocation.bytes_current;
    let peak = allocation.bytes_max;
    eprintln!(
        "synthetic world: retained={retained} peak={peak} allocations={}",
        allocation.count_total
    );
    assert_eq!(world.collision.walk.len(), GRID_SIDE * GRID_SIDE * 4);
    assert_eq!(
        world.collision.blocked.len(),
        GRID_SIDE * GRID_SIDE * 4 / 64
    );
    assert_eq!(
        world.graph.edge_count(),
        REFERENCE_ROW_COUNT - REFERENCE_TELEPORT_ROWS
    );
    assert_eq!(world.graph.teleport_count(), REFERENCE_TELEPORT_ROWS);
    assert!(
        retained <= SYNTHETIC_WORLD_LIMIT,
        "synthetic world retains {retained} bytes (limit {SYNTHETIC_WORLD_LIMIT})"
    );
    assert!(peak - u64::try_from(retained).expect("world retains memory") <= SYNTHETIC_WORLD_TRANSIENT_LIMIT,
        "synthetic decode peak {peak} exceeds retained {retained} plus transient limit {SYNTHETIC_WORLD_TRANSIENT_LIMIT}");
    assert!(allocation.count_total <= SYNTHETIC_WORLD_ALLOCATION_LIMIT);
}

#[test]
fn find_plain_routes_through_two_hundred_empty_requirement_rows() {
    let fixture = reference_fixture();
    let world = decoded_reference_world(&fixture);
    assert_route_shape(
        &world,
        fixture.plain_start,
        fixture.plain_goal,
        200,
        202,
        0,
        (8_432, 13_640, 24), // V20: 8,026 B retained, 12,983 B peak, 22 allocs.
    );
}

#[test]
fn find_alternatives_uses_the_last_usable_row_for_each_body() {
    let fixture = reference_fixture();
    let world = decoded_reference_world(&fixture);
    assert_route_shape(
        &world,
        fixture.alternatives_start,
        fixture.alternatives_goal,
        40,
        41,
        500,
        (2_128, 3_584, 17), // V20: 2,026 B retained, 3,407 B peak, 16 allocs.
    );
}

#[test]
fn scan_rows_does_not_allocate() {
    let fixture = reference_fixture();
    let world = decoded_reference_world(&fixture);

    let mut envelope = None;
    let allocation = measure(|| {
        envelope = Some(SearchGraphEnvelope::from_graph(&world.graph));
    });
    assert!(envelope
        .expect("graph envelope was built")
        .is_representable());
    assert_eq!(allocation.bytes_current, 0);
    assert_eq!(allocation.bytes_max, 0);
    assert_eq!(allocation.count_total, 0);

    let mut state = WorldState::empty();
    state.inv.insert(42, 1);
    state.inventory_ready = true;
    let mut grows = None;
    let allocation = measure(|| {
        grows = Some(inventory_can_grow(
            &world.graph,
            &state,
            Relax::Strict,
            false,
        ));
    });
    assert_eq!(grows, Some(false));
    assert_eq!(allocation.bytes_current, 0);
    assert_eq!(allocation.bytes_max, 0);
    assert_eq!(allocation.count_total, 0);

    let allocation = measure(|| {
        grows = Some(inventory_can_grow(
            &world.graph,
            &state,
            Relax::Strict,
            true,
        ));
    });
    assert_eq!(grows, Some(true));
    assert_eq!(allocation.bytes_current, 0);
    assert_eq!(allocation.bytes_max, 0);
    assert_eq!(allocation.count_total, 0);
}

#[test]
fn transport_graph_decode_matches_the_reference_row_shape() {
    let fixture = reference_fixture();
    let (allocation, graph) = measure_fixture_graph(&fixture);
    assert_eq!(
        graph.edge_count(),
        REFERENCE_ROW_COUNT - REFERENCE_TELEPORT_ROWS
    );
    assert_eq!(graph.teleport_count(), REFERENCE_TELEPORT_ROWS);
    let retained = allocation.bytes_current;
    let peak = allocation.bytes_max;
    eprintln!(
        "synthetic graph: retained={retained} peak={peak} allocations={}",
        allocation.count_total
    );
    assert!(
        retained <= SYNTHETIC_GRAPH_LIMIT,
        "synthetic transport graph retains {retained} bytes (limit {SYNTHETIC_GRAPH_LIMIT})"
    );
    assert!(
        retained <= 1_048_576,
        "synthetic transport graph exceeds the 1 MiB budget: {retained}"
    );

    assert!(peak - u64::try_from(retained).expect("graph retains memory") <= SYNTHETIC_GRAPH_TRANSIENT_LIMIT,
        "transport decode peak {peak} exceeds retained {retained} plus transient limit {SYNTHETIC_GRAPH_TRANSIENT_LIMIT}");
}

#[test]
fn measured_extra_rows_exhaust_the_synthetic_graph_headroom() {
    let extra_rows = 6_000;
    let fixture = reference_fixture_with_extra_rows(extra_rows);
    let (allocation, graph) = measure_fixture_graph(&fixture);
    assert_eq!(
        graph.edge_count() + graph.teleport_count(),
        REFERENCE_ROW_COUNT + extra_rows
    );
    let retained = allocation.bytes_current;
    eprintln!(
        "oversize graph: retained={retained} limit={SYNTHETIC_GRAPH_LIMIT} extra_rows={extra_rows}"
    );
    assert!(
        retained > SYNTHETIC_GRAPH_LIMIT,
        "measured negative control did not exceed the retained ceiling"
    );
    drop(graph);

    let mut world = None;
    let retained = measure(|| world = Some(decoded_reference_world(&fixture))).bytes_current;
    assert!(
        retained > SYNTHETIC_WORLD_LIMIT,
        "oversize world retains {retained} B (limit {SYNTHETIC_WORLD_LIMIT})"
    );
}

#[test]
fn synthetic_transport_graph_has_the_reference_pinned_shape() {
    let fixture = reference_fixture();
    let graph = decoded_reference_world(&fixture).graph;
    let indexed_rows: usize = graph.at.indexed_row_count();
    let pinned_rows = graph
        .edges()
        .filter(|edge| edge.takeoff().is_some())
        .count();
    let pinned_tiles: HashSet<_> = graph.edges().filter_map(|edge| edge.takeoff()).collect();
    assert_eq!(
        graph.edge_count() + graph.teleport_count(),
        REFERENCE_ROW_COUNT
    );
    assert_eq!(indexed_rows, graph.edge_count());
    assert_eq!(graph.teleport_count(), REFERENCE_TELEPORT_ROWS);
    assert_eq!(pinned_rows, REFERENCE_PINNED_ROWS);
    assert_eq!(pinned_tiles.len(), PINNED_TILES);
    assert_eq!(graph.teleports().next().unwrap().consumed_req(), &[(42, 1)]);
    assert_eq!(graph.teleports().next().unwrap().item_returns(), &[(42, 1)]);
}

fn test_edge(kind: TransportKind, at: WorldTile, to: WorldTile, loc_id: i32) -> TransportEdge {
    TransportEdge {
        extra: None,
        kind,
        at,
        to,
        takeoff: None,
        player_delta: None,
        loc_id,
        option: 1,
        ticks: 1,
        dir: None,
        open_loc_id: None,
        skill_req: Vec::new(),
        item_req: Vec::new(),
        consumed_req: Vec::new(),
        item_returns: Vec::new(),
        quest_req: Vec::new(),
        varp_req: Vec::new(),
        worn_req: Vec::new(),
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    }
}

fn flat_requirements(set_count: u32) -> Vec<u8> {
    let mut out = Vec::new();
    put_u16(&mut out, 0); // kinds
    put_u32(&mut out, 0); // strings
    put_u32(&mut out, 0); // terms
    put_u32(&mut out, set_count);
    for _ in 0..set_count {
        put_u32(&mut out, 0); // first term
        put_u16(&mut out, 0); // term count
    }
    out
}

fn growth_edges(rows_per_body: usize) -> Vec<u8> {
    const BODIES: usize = 407;
    let mut out = Vec::new();
    put_u16(&mut out, 0); // attributes
    put_u32(&mut out, BODIES as u32);
    for body in 0..BODIES {
        let tile = station(body);
        out.push(1); // ladder
        for value in [tile.x, tile.z, tile.level, tile.x, tile.z, tile.level] {
            put_i32(&mut out, value);
        }
        put_i32(&mut out, 0); // loc id
        put_i32(&mut out, 0); // option
        put_i32(&mut out, 1); // ticks
        out.push(0); // body attributes
    }
    put_u32(&mut out, (BODIES * rows_per_body) as u32);
    for body in 0..BODIES {
        for local in 0..rows_per_body {
            put_u32(&mut out, body as u32);
            put_u32(&mut out, (local % 45) as u32);
        }
    }
    put_u32(&mut out, 0); // teleport rows
    out
}

fn growth_pack(rows_per_body: usize) -> (Vec<u8>, WorldCollision) {
    let open: Vec<_> = (0..407).map(station).collect();
    let collision = isolated_collision(GRID_SIDE, GRID_SIDE, &open);
    let bytes = pack_bytes(
        &collision,
        &flat_requirements(45),
        &growth_edges(rows_per_body),
    );
    (bytes, collision)
}

#[test]
fn compact_layout_matches_the_size_contract() {
    assert_eq!(std::mem::size_of::<EdgeRow>(), 8);
    assert_eq!(std::mem::size_of::<RowRun>(), 8);
    assert!(std::mem::size_of::<EdgeBody>() <= 72);
    assert!(std::mem::size_of::<ReqSet>() <= 64);
}

#[test]
fn one_more_row_costs_exactly_eight_bytes() {
    let (small, small_collision) = growth_pack(45);
    let (large, large_collision) = growth_pack(90);
    let (small_alloc, small_graph) = measure_transport_graph(
        &mut Cursor::new(small.as_slice()),
        small.len() as u64,
        &small_collision,
    );
    let (large_alloc, large_graph) = measure_transport_graph(
        &mut Cursor::new(large.as_slice()),
        large.len() as u64,
        &large_collision,
    );
    assert_eq!(small_graph.edge_count(), 407 * 45);
    assert_eq!(large_graph.edge_count(), 407 * 90);
    assert_eq!(
        large_alloc.bytes_current - small_alloc.bytes_current,
        (407 * 45 * 8) as i64,
        "row growth must be exactly one EdgeRow per added row"
    );
}

#[test]
fn index_rule_1_matches_the_plain_rebuild_index_order() {
    let open: Vec<_> = (0..20)
        .flat_map(|z| (0..20).map(move |x| WorldTile { x, z, level: 0 }))
        .collect();
    let collision = isolated_collision(32, 32, &open);
    let mut edges = vec![
        test_edge(
            TransportKind::Door,
            WorldTile {
                x: 5,
                z: 5,
                level: 0,
            },
            WorldTile {
                x: 6,
                z: 5,
                level: 0,
            },
            1,
        ),
        test_edge(
            TransportKind::Ladder,
            WorldTile {
                x: 7,
                z: 5,
                level: 0,
            },
            WorldTile {
                x: 8,
                z: 5,
                level: 0,
            },
            2,
        ),
        test_edge(
            TransportKind::Door,
            WorldTile {
                x: 9,
                z: 5,
                level: 0,
            },
            WorldTile {
                x: 10,
                z: 5,
                level: 0,
            },
            3,
        ),
        test_edge(
            TransportKind::Stairs,
            WorldTile {
                x: 5,
                z: 5,
                level: 0,
            },
            WorldTile {
                x: 5,
                z: 6,
                level: 0,
            },
            4,
        ),
        test_edge(
            TransportKind::Door,
            WorldTile {
                x: 12,
                z: 12,
                level: 0,
            },
            WorldTile {
                x: 13,
                z: 12,
                level: 0,
            },
            5,
        ),
        test_edge(
            TransportKind::Ladder,
            WorldTile {
                x: 14,
                z: 14,
                level: 0,
            },
            WorldTile {
                x: 15,
                z: 14,
                level: 0,
            },
            6,
        ),
        test_edge(
            TransportKind::Door,
            WorldTile {
                x: 12,
                z: 12,
                level: 0,
            },
            WorldTile {
                x: 13,
                z: 13,
                level: 0,
            },
            7,
        ),
    ];
    edges[0].takeoff = Some(WorldTile {
        x: 4,
        z: 5,
        level: 0,
    });
    edges[3].takeoff = Some(WorldTile {
        x: 5,
        z: 5,
        level: 0,
    });
    edges[4].takeoff = Some(WorldTile {
        x: 12,
        z: 12,
        level: 0,
    });
    edges[5].takeoff = Some(WorldTile {
        x: 14,
        z: 14,
        level: 0,
    });
    edges[6].takeoff = Some(WorldTile {
        x: 12,
        z: 12,
        level: 0,
    });
    let mut builder = TransportGraphBuilder {
        edges,
        approaches: vec![
            None,
            Some(LocApproach {
                width: 2,
                length: 1,
                blocked_sides: 0,
            }),
            None,
            None,
            None,
            None,
            None,
        ],
        ..Default::default()
    };
    builder.rebuild_index(&collision);
    let compact = builder.clone().build_indexed(&collision);
    let gapped = WorldTile {
        x: 12,
        z: 12,
        level: 0,
    };
    assert_eq!(compact.rows_at(gapped).collect::<Vec<_>>(), vec![4, 6]);
    assert_eq!(
        compact.at.runs_at(gapped).len(),
        2,
        "a gap between row indexes must stay two runs"
    );
    for z in 0..20 {
        for x in 0..20 {
            let tile = WorldTile { x, z, level: 0 };
            let expected: Vec<u32> = builder
                .at
                .get(&tile)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|index| index as u32)
                .collect();
            let actual: Vec<u32> = compact.rows_at(tile).collect();
            assert_eq!(actual, expected, "rows_at({tile:?})");
        }
    }
}

#[test]
fn index_rule_2_uses_the_last_row_of_a_45_row_body() {
    let fixture = reference_fixture();
    let world = decoded_reference_world(&fixture);
    let targets = [fixture.alternatives_goal];
    let routes = find_many_with(
        &world.collision,
        &world.graph,
        fixture.alternatives_start,
        &targets,
        FindOptions::default(),
        &WorldState::empty(),
    );
    let route = routes.route(0).expect("the 45th row is usable");
    let transport_edges: Vec<_> = route
        .legs
        .iter()
        .filter_map(|leg| match leg {
            Leg::Transport { edge } => Some(edge.as_ref()),
            Leg::Walk { .. } | Leg::Operate { .. } => None,
        })
        .collect();
    assert_eq!(transport_edges.len(), 40);
    for edge in transport_edges {
        assert!(
            edge.item_req.is_empty(),
            "only row 45 has the empty requirement set"
        );
        assert!(edge.worn_req.is_empty());
    }
}

#[test]
fn index_rule_2_uses_the_free_row_after_a_members_row_on_a_free_world() {
    let anchor = WorldTile {
        x: 1,
        z: 1,
        level: 0,
    };
    let destination = WorldTile {
        x: 10,
        z: 10,
        level: 0,
    };
    let collision = isolated_collision(16, 16, &[anchor, destination]);
    let mut members = test_edge(TransportKind::Ladder, anchor, destination, 1);
    members.members_req = true;
    let free = test_edge(TransportKind::Ladder, anchor, destination, 1);
    let builder = TransportGraphBuilder {
        edges: vec![members, free],
        ..Default::default()
    };
    let graph = builder.build_indexed(&collision);
    assert_eq!(graph.edge_count(), 2);
    let targets = [destination];
    let routes = find_many_with(
        &collision,
        &graph,
        anchor,
        &targets,
        FindOptions::default(),
        &WorldState::empty(),
    );
    let route = routes.route(0).expect("the free row is usable");
    let edge = route
        .legs
        .iter()
        .find_map(|leg| match leg {
            Leg::Transport { edge } => Some(edge.as_ref()),
            Leg::Walk { .. } | Leg::Operate { .. } => None,
        })
        .expect("route uses the transport row");
    assert!(
        !edge.members_req,
        "the members row must not stand for the body"
    );
}

#[test]
fn index_rule_2_relaxes_usable_rows_on_both_sides_of_a_denied_row() {
    let anchor = WorldTile {
        x: 1,
        z: 1,
        level: 0,
    };
    let first = WorldTile {
        x: 10,
        z: 10,
        level: 0,
    };
    let denied = WorldTile {
        x: 12,
        z: 12,
        level: 0,
    };
    let last = WorldTile {
        x: 14,
        z: 14,
        level: 0,
    };
    let collision = isolated_collision(20, 20, &[anchor, first, denied, last]);
    let mut denied_edge = test_edge(TransportKind::Ladder, anchor, denied, 2);
    denied_edge.members_req = true;
    let builder = TransportGraphBuilder {
        edges: vec![
            test_edge(TransportKind::Ladder, anchor, first, 1),
            denied_edge,
            test_edge(TransportKind::Ladder, anchor, last, 3),
        ],
        ..Default::default()
    };
    let graph = builder.build_indexed(&collision);
    let targets = [first, denied, last];
    let routes = find_many_with(
        &collision,
        &graph,
        anchor,
        &targets,
        FindOptions::default(),
        &WorldState::empty(),
    );
    assert!(routes.results()[0].is_ok(), "the first usable row");
    assert!(routes.results()[1].is_err(), "the denied middle row");
    assert!(
        routes.results()[2].is_ok(),
        "the usable row after the denied row must still be relaxed"
    );
}

#[test]
fn index_rule_3_alternating_bodies_share_one_run_and_every_row_is_relaxed() {
    let anchor = WorldTile {
        x: 1,
        z: 1,
        level: 0,
    };
    let a = WorldTile {
        x: 10,
        z: 10,
        level: 0,
    };
    let b = WorldTile {
        x: 14,
        z: 14,
        level: 0,
    };
    let collision = isolated_collision(20, 20, &[anchor, a, b]);
    let mut b_members = test_edge(TransportKind::Ladder, anchor, b, 2);
    b_members.members_req = true;
    let mut a_members = test_edge(TransportKind::Ladder, anchor, a, 1);
    a_members.members_req = true;
    let builder = TransportGraphBuilder {
        edges: vec![
            test_edge(TransportKind::Ladder, anchor, a, 1),
            b_members,
            a_members,
            test_edge(TransportKind::Ladder, anchor, b, 2),
        ],
        ..Default::default()
    };
    let graph = builder.build_indexed(&collision);
    assert_eq!(
        graph.at.runs_at(anchor),
        &[RowRun { first: 0, len: 4 }],
        "alternating rows of two bodies are one storage run"
    );
    let targets = [a, b];
    let routes = find_many_with(
        &collision,
        &graph,
        anchor,
        &targets,
        FindOptions::default(),
        &WorldState::empty(),
    );
    assert!(routes.results()[0].is_ok(), "body A's free row");
    assert!(
        routes.results()[1].is_ok(),
        "body B's free row after two denied rows"
    );
}

fn assert_edge_facts_equivalent(
    edge: EdgeRef<'_>,
    owned: &TransportEdge,
    states: &[WorldState],
    row: usize,
) {
    assert_eq!(edge.kind(), owned.kind(), "kind row {row}");
    assert_eq!(edge.at(), owned.at(), "at row {row}");
    assert_eq!(edge.to(), owned.to(), "to row {row}");
    assert_eq!(edge.takeoff(), owned.takeoff(), "takeoff row {row}");
    assert_eq!(
        edge.player_delta(),
        owned.player_delta(),
        "player_delta row {row}"
    );
    assert_eq!(edge.loc_id(), owned.loc_id(), "loc_id row {row}");
    assert_eq!(edge.option(), owned.option(), "option row {row}");
    assert_eq!(edge.ticks(), owned.ticks(), "ticks row {row}");
    assert_eq!(edge.dir(), owned.dir(), "dir row {row}");
    assert_eq!(
        edge.open_loc_id(),
        owned.open_loc_id(),
        "open_loc_id row {row}"
    );
    assert_eq!(edge.skill_req(), owned.skill_req(), "skill row {row}");
    assert_eq!(edge.item_req(), owned.item_req(), "item row {row}");
    assert_eq!(
        edge.consumed_req(),
        owned.consumed_req(),
        "consumed row {row}"
    );
    assert_eq!(
        edge.item_returns(),
        owned.item_returns(),
        "returns row {row}"
    );
    assert!(
        edge.quest_req().iter().eq(owned.quest_req().iter()),
        "quest row {row}"
    );
    assert_eq!(edge.varp_req(), owned.varp_req(), "varp row {row}");
    assert_eq!(edge.worn_req(), owned.worn_req(), "worn row {row}");
    assert_eq!(
        edge.worn_all_req(),
        owned.worn_all_req(),
        "worn_all row {row}"
    );
    assert_eq!(
        edge.forbidden_held(),
        owned.forbidden_held(),
        "forbidden_held row {row}"
    );
    assert_eq!(
        edge.forbidden_worn(),
        owned.forbidden_worn(),
        "forbidden_worn row {row}"
    );
    assert_eq!(edge.members_req(), owned.members_req(), "members row {row}");
    assert_eq!(edge.wildy_cap(), owned.wildy_cap(), "wildy row {row}");
    assert_eq!(
        edge.quest_gates(),
        owned.quest_gates(),
        "quest gates row {row}"
    );
    assert_eq!(edge.approach(), owned.approach(), "approach row {row}");
    for state in states {
        let context = format!("row {row} state {state:?}");
        assert_eq!(state.allows(edge), state.allows(owned), "allows {context}");
        assert_eq!(
            state.admission(edge),
            state.admission(owned),
            "admission {context}"
        );
        assert_eq!(
            state.quest_gates(edge),
            state.quest_gates(owned),
            "quest_gates {context}"
        );
        assert_eq!(
            state.quest_gates_actionable(edge),
            state.quest_gates_actionable(owned),
            "quest_gates_actionable {context}"
        );
        assert_eq!(
            state.snapshot_allows(edge),
            state.snapshot_allows(owned),
            "snapshot_allows {context}"
        );
        assert_eq!(
            state.snapshot_allows_ignoring_exclusions(edge),
            state.snapshot_allows_ignoring_exclusions(owned),
            "snapshot_allows_ignoring_exclusions {context}"
        );
        assert_eq!(
            state.worn_req_allows(edge),
            state.worn_req_allows(owned),
            "worn_req_allows {context}"
        );
        assert_eq!(
            state.worn_all_req_allows(edge),
            state.worn_all_req_allows(owned),
            "worn_all_req_allows {context}"
        );
        assert_eq!(
            state.exclusion_failure(edge),
            state.exclusion_failure(owned),
            "exclusion_failure {context}"
        );
        assert_eq!(
            state.exclusions_allow(edge),
            state.exclusions_allow(owned),
            "exclusions_allow {context}"
        );
        assert_eq!(
            state.allows_without_carry_worn(edge),
            state.allows_without_carry_worn(owned),
            "allows_without_carry_worn {context}"
        );
        assert_eq!(
            state.fixed_reqs_allow(edge),
            state.fixed_reqs_allow(owned),
            "fixed_reqs_allow {context}"
        );
        assert_eq!(
            state.fixed_reqs_allow_ignoring_exclusions(edge),
            state.fixed_reqs_allow_ignoring_exclusions(owned),
            "fixed_reqs_allow_ignoring_exclusions {context}"
        );
    }
}

#[test]
fn edge_facts_match_owned_edges_across_world_state_predicates() {
    let anchor = WorldTile {
        x: 1,
        z: 1,
        level: 0,
    };
    let mut rich_edge = test_edge(
        TransportKind::Door,
        anchor,
        WorldTile {
            x: 2,
            z: 1,
            level: 0,
        },
        100,
    );
    rich_edge.takeoff = Some(anchor);
    rich_edge.skill_req = vec![(6, 25), (3, 10)];
    rich_edge.item_req = vec![(995, 10), (946, 1)];
    rich_edge.consumed_req = vec![(995, 10)];
    rich_edge.item_returns = vec![(947, 1)];
    rich_edge.quest_req = vec!["Quest A".into(), "Quest B".into()];
    rich_edge.varp_req = vec![(4, 1)];
    rich_edge.worn_req = vec![1277, 1321];
    rich_edge.worn_all_req = vec![1101];
    rich_edge.forbidden_held = vec![1842];
    rich_edge.forbidden_worn = vec![1101, 1139];
    rich_edge.members_req = true;
    rich_edge.wildy_cap = Some(20);
    rich_edge.quest_gates =
        Some(QuestGates::new([QuestGate::Complete(FactKey::new("quest"))]).expect("valid gate"));
    let mut second = test_edge(
        TransportKind::Ladder,
        WorldTile {
            x: 3,
            z: 3,
            level: 0,
        },
        WorldTile {
            x: 4,
            z: 3,
            level: 0,
        },
        200,
    );
    second.takeoff = Some(WorldTile {
        x: 3,
        z: 3,
        level: 0,
    });
    second.item_req = vec![(995, 1)];
    second.consumed_req = vec![(995, 1)];
    second.item_returns = vec![(996, 1)];
    second.worn_req = vec![1277];
    second.quest_req = vec!["Quest A".into()];
    let builder = TransportGraphBuilder {
        edges: vec![rich_edge, second],
        teleports: vec![test_edge(
            TransportKind::Teleport,
            WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            WorldTile {
                x: 5,
                z: 5,
                level: 0,
            },
            0,
        )],
        ..Default::default()
    };
    let open: Vec<_> = (0..8)
        .flat_map(|z| (0..8).map(move |x| WorldTile { x, z, level: 0 }))
        .collect();
    let collision = isolated_collision(16, 16, &open);
    let expected_edges = builder.edges.clone();
    let expected_teleports = builder.teleports.clone();
    let graph = builder.build_indexed(&collision);

    let mut rich_state = WorldState::empty();
    rich_state.inventory_ready = true;
    rich_state.equipment_ready = true;
    rich_state.inv.insert(995, 100);
    rich_state.inv.insert(946, 1);
    rich_state.worn.insert(1277);
    rich_state.worn.insert(1101);
    rich_state.stats.insert(6, 99);
    rich_state.varps.insert(4, 2);
    rich_state.quests.insert("Quest A".into());
    rich_state.map_members = true;
    let proven = WorldState::empty().with_quest_evidence(QuestEvidence::new(
        Arc::new(Resolved {
            stamp: stamp(10),
            signals: vec![],
            complete: vec![("quest", true)],
        }),
        stamp(5),
    ));
    let states = [
        WorldState::empty(),
        WorldState::empty().with_map_members(true),
        rich_state,
        proven,
    ];

    for (row, edge) in graph.edges().enumerate() {
        assert_edge_facts_equivalent(edge, &expected_edges[row], &states, row);
    }
    for (row, edge) in graph.teleports().enumerate() {
        assert_edge_facts_equivalent(edge, &expected_teleports[row], &states, row);
    }
}

#[test]
fn search_graph_envelope_matches_owned_edge_storage() {
    let fixture = reference_fixture();
    let world = decoded_reference_world(&fixture);
    let builder = TransportGraphBuilder {
        edges: world.graph.edges().map(|edge| edge.to_owned()).collect(),
        teleports: world
            .graph
            .teleports()
            .map(|edge| edge.to_owned())
            .collect(),
        ..TransportGraphBuilder::default()
    };
    let expected =
        SearchGraphEnvelope::from_edges(builder.edges.iter().chain(builder.teleports.iter()));
    assert_eq!(
        SearchGraphEnvelope::from_graph(&world.graph),
        expected,
        "the compact graph must keep the envelope of the owned rows"
    );
}
