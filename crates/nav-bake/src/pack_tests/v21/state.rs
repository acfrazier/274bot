use std::sync::Arc;

use api::snapshot::{LocLayer, WorldTile};
use nav_planner::collision::{WorldCollision, LEVELS};
use nav_planner::pack::{
    decode, PackError, PackTable, SectionId, SequenceFault, KNOWN_SECTIONS, REQUIRED_SECTIONS,
};
use nav_planner::transport::{
    Condition, EdgeExtra, EdgeFacts, OperateAction, Probe, Sequence, SlotContent, StateTables,
    StateTerm, StateValue, StateVar, StateVarId, TransportEdge, TransportGraphBuilder,
    TransportKind,
};

use super::container::{remove_section, replace_section, sections};

const STAND: WorldTile = WorldTile {
    x: 1,
    z: 0,
    level: 0,
};
const MID: WorldTile = WorldTile {
    x: 2,
    z: 0,
    level: 0,
};
const TAKEOFF: WorldTile = WorldTile {
    x: 3,
    z: 0,
    level: 0,
};
const LANDING: WorldTile = WorldTile {
    x: 4,
    z: 0,
    level: 0,
};
const WALL: i32 = 31;
const LEAF: i32 = 32;
const LEVER: i32 = 44;
const ACTION_TICKS: i32 = 3;
const CROSS_TICKS: i32 = 1;
const VAR: StateVarId = StateVarId(0);

fn edge(at: WorldTile, to: WorldTile, extra: Option<EdgeExtra>) -> TransportEdge {
    TransportEdge {
        kind: TransportKind::Door,
        at,
        to,
        takeoff: Some(at),
        player_delta: None,
        loc_id: WALL,
        option: 1,
        ticks: CROSS_TICKS,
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
        extra: extra.map(Box::new),
    }
}

fn tables() -> StateTables {
    let closed = StateValue {
        probes: Box::new([Probe {
            tile: TAKEOFF,
            layer: LocLayer::Wall,
            content: SlotContent::Loc(WALL),
        }]),
    };
    let open = StateValue {
        probes: Box::new([
            Probe {
                tile: TAKEOFF,
                layer: LocLayer::Wall,
                content: SlotContent::Empty,
            },
            Probe {
                tile: LANDING,
                layer: LocLayer::Wall,
                content: SlotContent::Loc(LEAF),
            },
        ]),
    };
    let spec = Arc::new(StateVar {
        values: Box::new([closed, open]),
    });
    StateTables {
        vars: Box::new([Arc::clone(&spec)]),
        actions: Box::new([OperateAction {
            loc_id: LEVER,
            option: 1,
            at: STAND,
            layer: LocLayer::Ground,
            stand: STAND,
            ticks: ACTION_TICKS,
            var: VAR,
            spec,
            from: 0,
            to: 1,
            life: 90,
        }]),
        paths: Box::new([vec![
            STAND,
            WorldTile {
                x: 2,
                z: 0,
                level: 0,
            },
            TAKEOFF,
        ]
        .into()]),
        sequences: Box::new([Sequence {
            action: 0,
            path: 0,
            crossing: 0,
        }]),
    }
}

fn collision() -> WorldCollision {
    let cells = 6 * 2 * LEVELS;
    WorldCollision {
        origin: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        width: 6,
        height: 2,
        walk: vec![0; cells],
        blocked: vec![0; cells.div_ceil(64)],
        flags: None,
    }
}

fn state_graph() -> TransportGraphBuilder {
    let tables = tables();
    let direct = edge(
        TAKEOFF,
        LANDING,
        Some(EdgeExtra {
            conditions: vec![Condition::State(StateTerm {
                var: VAR,
                want: 1,
                spec: Arc::clone(&tables.vars[0]),
            })],
            walk_through: true,
            sequence: None,
        }),
    );
    let mut sequence = edge(TAKEOFF, LANDING, None);
    sequence.takeoff = Some(STAND);
    sequence.ticks = ACTION_TICKS + CROSS_TICKS;
    sequence.extra = Some(Box::new(EdgeExtra {
        conditions: Vec::new(),
        walk_through: false,
        sequence: Some(0),
    }));
    TransportGraphBuilder {
        edges: vec![direct, sequence],
        state: Some(tables),
        ..TransportGraphBuilder::default()
    }
}

fn plain_graph() -> TransportGraphBuilder {
    TransportGraphBuilder {
        edges: vec![edge(TAKEOFF, LANDING, None)],
        ..TransportGraphBuilder::default()
    }
}

fn encode_state_pack() -> Vec<u8> {
    crate::pack::encode(&collision(), &state_graph(), &[]).expect("state fixture encodes")
}

fn encode_plain_pack() -> Vec<u8> {
    crate::pack::encode(&collision(), &plain_graph(), &[]).expect("plain fixture encodes")
}

const ACTS_ACTION_COUNT: usize = 0;
const ACTS_ACTION_LAYER: usize = 19;
const ACTS_ACTION_TICKS: usize = 32;
const ACTS_ACTION_VAR: usize = 36;
const ACTS_ACTION_FROM: usize = 38;
const ACTS_ACTION_LIFE: usize = 40;
const ACTS_ACTION_REQUIREMENT: usize = 44;
const ACTS_PATH_COUNT: usize = 48;
const ACTS_PATH_LENGTH: usize = 50;
const ACTS_PATH_TILES: usize = 52;
const ACTS_PATH_TILE_BYTES: usize = 12;
// The valid fixture has one action and a three-tile path.
const ACTS_SEQUENCE_COUNT: usize = 88;
const ACTS_SEQUENCE_ACTION: usize = 90;
const ACTS_SEQUENCE_PATH: usize = 92;
const ACTS_SEQUENCE_CROSSING: usize = 94;

fn with_acts(mut change: impl FnMut(&mut Vec<u8>)) -> Vec<u8> {
    let pack = encode_state_pack();
    let mut body = sections(&pack)
        .into_iter()
        .find(|section| section.id == SectionId::ACTS)
        .expect("ACTS body")
        .body;
    change(&mut body);
    replace_section(&pack, SectionId::ACTS, body)
}

fn with_blocked(mut change: impl FnMut(&mut Vec<u8>)) -> Vec<u8> {
    let pack = encode_state_pack();
    let mut body = sections(&pack)
        .into_iter()
        .find(|section| section.id == SectionId::BLKD)
        .expect("BLKD body")
        .body;
    change(&mut body);
    replace_section(&pack, SectionId::BLKD, body)
}

fn with_sequence_takeoff(mut change: impl FnMut(&mut [u8])) -> Vec<u8> {
    let pack = encode_state_pack();
    let mut body = sections(&pack)
        .into_iter()
        .find(|section| section.id == SectionId::EDGE)
        .expect("EDGE body")
        .body;
    let mut offset = 0;
    let attribute_count = usize::from(u16::from_le_bytes(
        body[offset..offset + 2]
            .try_into()
            .expect("EDGE attribute count"),
    ));
    offset += 2;
    let mut widths = Vec::with_capacity(attribute_count);
    let mut takeoff_attribute = None;
    let mut sequence_attribute = None;
    for index in 0..attribute_count {
        let name_length = usize::from(body[offset]);
        offset += 1;
        let name = &body[offset..offset + name_length];
        offset += name_length;
        let words = usize::from(body[offset]);
        offset += 1;
        widths.push(words);
        if name == b"takeoff" {
            takeoff_attribute = Some(index);
        } else if name == b"sequence" {
            sequence_attribute = Some(index);
        }
    }
    let sequence_attribute = sequence_attribute.expect("sequence EDGE attribute");
    let takeoff_attribute = takeoff_attribute.expect("takeoff EDGE attribute");
    assert_eq!(widths[takeoff_attribute], 3);
    let body_count = usize::try_from(u32::from_le_bytes(
        body[offset..offset + 4]
            .try_into()
            .expect("EDGE body count"),
    ))
    .expect("EDGE body count fits usize");
    offset += 4;
    let mut changed = false;
    for _ in 0..body_count {
        offset += 37;
        let count = usize::from(body[offset]);
        offset += 1;
        let mut sequence = false;
        let mut takeoff = None;
        for _ in 0..count {
            let attribute = usize::from(body[offset]);
            offset += 1;
            let words = widths[attribute];
            sequence |= attribute == sequence_attribute;
            if attribute == takeoff_attribute {
                takeoff = Some(offset);
            }
            offset += words * 4;
        }
        if sequence {
            let start = takeoff.expect("sequence EDGE body has takeoff");
            change(&mut body[start..start + 12]);
            changed = true;
        }
    }
    assert!(changed, "state fixture has a sequence EDGE body");
    replace_section(&pack, SectionId::EDGE, body)
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_i32(bytes: &mut [u8], offset: usize, value: i32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_tile(bytes: &mut [u8], offset: usize, tile: WorldTile) {
    put_i32(bytes, offset, tile.x);
    put_i32(bytes, offset + 4, tile.z);
    put_i32(bytes, offset + 8, tile.level);
}

fn with_broken_graph(change: impl FnOnce(&mut TransportGraphBuilder)) -> Vec<u8> {
    let mut graph = state_graph();
    change(&mut graph);
    crate::pack::encode(&collision(), &graph, &[]).expect("broken sequence is encodable")
}

fn broken_sequence_pack(fault: SequenceFault) -> Vec<u8> {
    match fault {
        SequenceFault::ActionCount => with_acts(|acts| put_u16(acts, ACTS_ACTION_COUNT, 257)),
        SequenceFault::PathCount => with_acts(|acts| put_u16(acts, ACTS_PATH_COUNT, 257)),
        SequenceFault::SequenceCount => with_acts(|acts| put_u16(acts, ACTS_SEQUENCE_COUNT, 257)),
        SequenceFault::SequenceIndex => with_acts(|acts| {
            put_u16(acts, ACTS_SEQUENCE_COUNT, 0);
            acts.truncate(ACTS_SEQUENCE_ACTION);
        }),
        SequenceFault::ActionIndex => with_acts(|acts| put_u16(acts, ACTS_SEQUENCE_ACTION, 1)),
        SequenceFault::PathIndex => with_acts(|acts| put_u16(acts, ACTS_SEQUENCE_PATH, 1)),
        SequenceFault::CrossingIndex => with_acts(|acts| put_u32(acts, ACTS_SEQUENCE_CROSSING, 99)),
        SequenceFault::StateVariable => with_acts(|acts| put_u16(acts, ACTS_ACTION_VAR, 1)),
        SequenceFault::StateValue => with_acts(|acts| acts[ACTS_ACTION_FROM] = 2),
        SequenceFault::ActionLayer => with_acts(|acts| acts[ACTS_ACTION_LAYER] = 9),
        SequenceFault::ActionTicks => with_acts(|acts| put_i32(acts, ACTS_ACTION_TICKS, -1)),
        SequenceFault::ActionLife => with_acts(|acts| put_i32(acts, ACTS_ACTION_LIFE, 0)),
        SequenceFault::ActionRequirement => {
            with_acts(|acts| put_u32(acts, ACTS_ACTION_REQUIREMENT, 1))
        }
        SequenceFault::PathLength => with_acts(|acts| put_u16(acts, ACTS_PATH_LENGTH, 1)),
        SequenceFault::PathStart => with_acts(|acts| put_tile(acts, ACTS_PATH_TILES, MID)),
        SequenceFault::SequenceTakeoff => {
            with_sequence_takeoff(|takeoff| put_i32(takeoff, 0, MID.x))
        }
        SequenceFault::SequenceShape => with_broken_graph(|graph| {
            graph.edges[1].ticks += 1;
        }),
        SequenceFault::SequenceWalkThrough => with_broken_graph(|graph| {
            graph.edges[1]
                .extra
                .as_mut()
                .expect("sequence row extra")
                .walk_through = true;
        }),
        SequenceFault::CrossingRow => with_broken_graph(|graph| {
            let tables = graph.state.as_mut().expect("state tables");
            tables.sequences[0].crossing = 1;
            tables.paths[0] = vec![STAND, MID, STAND].into();
        }),
        SequenceFault::CrossingState => with_broken_graph(|graph| {
            graph.edges[0]
                .extra
                .as_mut()
                .expect("crossing row extra")
                .conditions
                .clear();
        }),
        SequenceFault::CrossingRequirement => with_broken_graph(|graph| {
            let spec = Arc::clone(&graph.state.as_ref().expect("state tables").vars[0]);
            graph.edges[1]
                .extra
                .as_mut()
                .expect("sequence row extra")
                .conditions
                .push(Condition::State(StateTerm {
                    var: VAR,
                    want: 1,
                    spec,
                }));
        }),
        SequenceFault::PathLevel => with_broken_graph(|graph| {
            graph.state.as_mut().expect("state tables").paths[0] =
                vec![STAND, WorldTile { level: 1, ..MID }, TAKEOFF].into();
        }),
        SequenceFault::PathStep => with_broken_graph(|graph| {
            graph.state.as_mut().expect("state tables").paths[0] = vec![STAND, TAKEOFF].into();
        }),
        SequenceFault::PathStand => with_blocked(|blocked| {
            let mut word = u64::from_le_bytes(blocked[..8].try_into().expect("one BLKD word"));
            word |= 1_u64 << usize::try_from(STAND.x).expect("nonnegative fixture x");
            blocked[..8].copy_from_slice(&word.to_le_bytes());
        }),
        SequenceFault::PathTakeoff => {
            with_acts(|acts| put_tile(acts, ACTS_PATH_TILES + 2 * ACTS_PATH_TILE_BYTES, STAND))
        }
    }
}

#[test]
fn state_sections_are_optional_but_required_when_present() {
    let plain = encode_plain_pack();
    let table = PackTable::from_bytes(&plain).expect("plain V21 table");
    assert!(table.get(SectionId::STAT).is_none());
    assert!(table.get(SectionId::ACTS).is_none());
    let (_, graph, _) = decode(&plain).expect("a pack without state rows loads");
    assert!(!graph.has_state_vars());

    let state = encode_state_pack();
    let table = PackTable::from_bytes(&state).expect("state V21 table");
    for id in [SectionId::STAT, SectionId::ACTS] {
        let entry = table.get(id).expect("state section present");
        assert!(entry.required, "{id} must carry the REQUIRED flag");
    }
    let (_, graph, _) = decode(&state).expect("state pack loads");
    assert!(graph.has_state_vars());
    let sequence = graph.edge(1).expect("sequence row");
    assert_eq!(sequence.sequence(), Some(0));
    let direct = graph.edge(0).expect("direct row");
    assert!(direct.conditions().iter().any(|condition| matches!(
        condition,
        Condition::State(term) if term.var == VAR && term.want == 1
    )));
}

#[test]
fn slice1_reader_rejects_stat_as_unknown_required() {
    let state = encode_state_pack();
    let table = PackTable::from_bytes(&state).expect("state V21 table");
    let old_voc = &KNOWN_SECTIONS[..REQUIRED_SECTIONS.len()];
    assert!(matches!(
        table.check(old_voc),
        Err(PackError::UnknownRequiredSection { id }) if id == SectionId::STAT
    ));
}

#[test]
fn unknown_state_kind_is_rejected() {
    let state = encode_state_pack();
    let stat = sections(&state)
        .into_iter()
        .find(|section| section.id == SectionId::STAT)
        .expect("STAT body")
        .body;
    assert_eq!(&stat[3..12], b"loc_slots");
    let mut changed = Vec::new();
    changed.extend_from_slice(&stat[..2]);
    changed.push(b"future_state".len() as u8);
    changed.extend_from_slice(b"future_state");
    changed.extend_from_slice(&stat[12..]);
    let state = replace_section(&state, SectionId::STAT, changed);
    assert!(matches!(
        decode(&state),
        Err(PackError::UnknownStateKind { name }) if &*name == "future_state"
    ));
}

#[test]
fn missing_state_half_does_not_read_as_absent() {
    // ACTS references STAT; a reader that knows both must not drop the pair.
    let state = encode_state_pack();
    let state = remove_section(&state, SectionId::STAT);
    assert!(matches!(
        decode(&state),
        Err(PackError::SequenceInvalid {
            fault: nav_planner::pack::SequenceFault::StateVariable
        })
    ));
}

#[test]
fn full_packs_reject_every_sequence_fault() {
    let faults = [
        SequenceFault::ActionCount,
        SequenceFault::PathCount,
        SequenceFault::SequenceCount,
        SequenceFault::SequenceIndex,
        SequenceFault::ActionIndex,
        SequenceFault::PathIndex,
        SequenceFault::CrossingIndex,
        SequenceFault::StateVariable,
        SequenceFault::StateValue,
        SequenceFault::ActionLayer,
        SequenceFault::ActionTicks,
        SequenceFault::ActionLife,
        SequenceFault::ActionRequirement,
        SequenceFault::PathLength,
        SequenceFault::PathStart,
        SequenceFault::SequenceTakeoff,
        SequenceFault::SequenceShape,
        SequenceFault::SequenceWalkThrough,
        SequenceFault::CrossingRow,
        SequenceFault::CrossingState,
        SequenceFault::CrossingRequirement,
        SequenceFault::PathLevel,
        SequenceFault::PathStep,
        SequenceFault::PathStand,
        SequenceFault::PathTakeoff,
    ];

    for expected in faults {
        let pack = broken_sequence_pack(expected);
        match decode(&pack) {
            Err(PackError::SequenceInvalid { fault }) => {
                assert_eq!(fault, expected, "full V21 pack for {expected:?}");
            }
            Err(error) => panic!("full V21 pack for {expected:?}: got {error:?}"),
            Ok(_) => panic!("full V21 pack for {expected:?}: unexpectedly decoded"),
        }
    }
}

/// `fixtures/slice1-plain.bin` was written by the Slice 1 encoder itself (commit
/// `5733cd2069bac730719646712a777abd812812fe`, before STAT/ACTS existed) from
/// a 6×2 open world holding one door row 31 from (3,0,0) to (4,0,0); the
/// extension is `.bin` because the repository ignores `*.navpack`. SHA-256
/// `c804a1a83f4501878274ee60e92fd16354cab7e3c277716b7742f4a6a85df146`.
#[test]
fn slice1_plain_artifact_loads_without_state_sections() {
    let bytes = include_bytes!("fixtures/slice1-plain.bin");
    let table = PackTable::from_bytes(bytes).expect("pre-Slice 4 V21 table");
    assert!(table.get(SectionId::STAT).is_none());
    assert!(table.get(SectionId::ACTS).is_none());

    let (_, graph, _) = decode(bytes).expect("Slice 1 plain pack still loads");
    assert!(!graph.has_state_vars());
    assert_eq!(graph.edge_count(), 1);
    let door = graph.edge(0).expect("plain door row");
    assert_eq!(door.kind(), TransportKind::Door);
    assert_eq!(door.at(), TAKEOFF);
    assert_eq!(door.to(), LANDING);
    assert_eq!(door.loc_id(), WALL);
    assert_eq!(door.option(), 1);
}
