use std::collections::HashSet;
use std::io::{Cursor, Read, Seek};

use allocation_counter::{measure, AllocationInfo};
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::contract::SearchGraphEnvelope;
use crate::pack::{self, SectionId};
use crate::reachability::ReachabilityAtlas;
use crate::router::{find_many_with, inventory_can_grow, FindOptions, Leg, Relax};
use crate::transport::TransportGraph;
use crate::world::NavWorld;
use crate::world_state::WorldState;

// V20 whole-fixture baseline: 9,443,356 B retained, 335,880 B transient,
// 41,729 allocations. Apply the documented heap and count headroom.
const SYNTHETIC_WORLD_LIMIT: i64 = 9_508_896;
const SYNTHETIC_WORLD_TRANSIENT_LIMIT: u64 = 352_680;
const SYNTHETIC_WORLD_ALLOCATION_LIMIT: u64 = 43_816;
// V20 retained 9,147,148 B; add 64 KiB and align to eight bytes.
const SYNTHETIC_GRAPH_LIMIT: i64 = 9_212_688;
// V21 measured 344,408 B temporary graph storage; add 5% and align.
const SYNTHETIC_GRAPH_TRANSIENT_LIMIT: u64 = 361_632;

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
            Leg::Walk { .. } => None,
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
        world.graph.edges.len(),
        REFERENCE_ROW_COUNT - REFERENCE_TELEPORT_ROWS
    );
    assert_eq!(world.graph.teleports.len(), REFERENCE_TELEPORT_ROWS);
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
        graph.edges.len(),
        REFERENCE_ROW_COUNT - REFERENCE_TELEPORT_ROWS
    );
    assert_eq!(graph.teleports.len(), REFERENCE_TELEPORT_ROWS);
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
    assert!(peak - u64::try_from(retained).expect("graph retains memory") <= SYNTHETIC_GRAPH_TRANSIENT_LIMIT,
        "transport decode peak {peak} exceeds retained {retained} plus transient limit {SYNTHETIC_GRAPH_TRANSIENT_LIMIT}");
}

#[test]
fn measured_extra_rows_exhaust_the_synthetic_graph_headroom() {
    let extra_rows = 512;
    let fixture = reference_fixture_with_extra_rows(extra_rows);
    let (allocation, graph) = measure_fixture_graph(&fixture);
    assert_eq!(
        graph.edges.len() + graph.teleports.len(),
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
    let indexed_rows: usize = graph.at.values().map(Vec::len).sum();
    let pinned_rows = graph
        .edges
        .iter()
        .filter(|edge| edge.takeoff.is_some())
        .count();
    let pinned_tiles: HashSet<_> = graph.edges.iter().filter_map(|edge| edge.takeoff).collect();
    assert_eq!(
        graph.edges.len() + graph.teleports.len(),
        REFERENCE_ROW_COUNT
    );
    assert_eq!(indexed_rows, graph.edges.len());
    assert_eq!(graph.teleports.len(), REFERENCE_TELEPORT_ROWS);
    assert_eq!(pinned_rows, REFERENCE_PINNED_ROWS);
    assert_eq!(pinned_tiles.len(), PINNED_TILES);
    assert_eq!(&graph.teleports[0].consumed_req[..], &[(42, 1)]);
    assert_eq!(&graph.teleports[0].item_returns[..], &[(42, 1)]);
}
