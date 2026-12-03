use std::io::Cursor;
use std::sync::Arc;

use crate::collision::{WorldCollision, LEVELS};
use crate::transport::{
    Condition, OperateAction, Probe, Sequence, SlotContent, StateTables, StateTerm, StateValue,
    StateVar, StateVarId, TransportEdge, TransportGraphBuilder, TransportKind,
};
use api::snapshot::{LocLayer, WorldTile};

use super::edges::validate_sequences;
use super::state::{finish_state, read_acts};
use super::{PackError, SequenceFault};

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
const VAR: StateVarId = StateVarId(0);
const ACTION_TICKS: i32 = 3;
const CROSS_TICKS: i32 = 1;

fn spec() -> Arc<StateVar> {
    Arc::new(StateVar {
        values: Box::new([
            StateValue {
                probes: Box::new([Probe {
                    tile: TAKEOFF,
                    layer: LocLayer::Wall,
                    content: SlotContent::Loc(WALL),
                }]),
            },
            StateValue {
                probes: Box::new([Probe {
                    tile: TAKEOFF,
                    layer: LocLayer::Wall,
                    content: SlotContent::Empty,
                }]),
            },
        ]),
    })
}

fn term(want: u8) -> StateTerm {
    StateTerm {
        var: VAR,
        want,
        spec: spec(),
    }
}

fn edge(at: WorldTile, to: WorldTile, ticks: i32) -> TransportEdge {
    TransportEdge {
        kind: TransportKind::Door,
        at,
        to,
        takeoff: Some(at),
        player_delta: None,
        loc_id: WALL,
        option: 1,
        ticks,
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
        extra: None,
    }
}

fn tables() -> StateTables {
    let spec = spec();
    StateTables {
        vars: Box::new([Arc::clone(&spec)]),
        actions: Box::new([OperateAction {
            loc_id: 44,
            option: 1,
            at: WorldTile {
                x: 1,
                z: 1,
                level: 0,
            },
            layer: LocLayer::Ground,
            stand: STAND,
            ticks: ACTION_TICKS,
            var: VAR,
            spec,
            from: 0,
            to: 1,
            life: 90,
        }]),
        paths: Box::new([vec![STAND, MID, TAKEOFF].into()]),
        sequences: Box::new([Sequence {
            action: 0,
            path: 0,
            crossing: 0,
        }]),
    }
}

type Rows = Vec<(u32, Vec<Condition>, bool, Option<u16>)>;

fn rows() -> Rows {
    vec![
        (0, vec![Condition::State(term(1))], true, None),
        (1, Vec::new(), false, Some(0)),
    ]
}

fn edges() -> [TransportEdge; 2] {
    let mut sequence = edge(TAKEOFF, LANDING, ACTION_TICKS + CROSS_TICKS);
    sequence.takeoff = Some(STAND);
    [edge(TAKEOFF, LANDING, CROSS_TICKS), sequence]
}

fn collision() -> WorldCollision {
    let cells = 6 * LEVELS;
    WorldCollision {
        origin: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        width: 6,
        height: 1,
        walk: vec![0; cells],
        blocked: vec![0; cells.div_ceil(64)],
        flags: None,
    }
}

fn assert_fault(
    expected: SequenceFault,
    mutate: impl FnOnce(&mut StateTables, &mut Rows, &mut [TransportEdge; 2], &mut WorldCollision),
) {
    let mut tables = tables();
    let mut rows = rows();
    let mut edges = edges();
    let mut collision = collision();
    mutate(&mut tables, &mut rows, &mut edges, &mut collision);
    let mut graph = TransportGraphBuilder {
        edges: vec![edges[0].clone(), edges[1].clone()],
        ..TransportGraphBuilder::default()
    }
    .build();
    graph.install_state(tables, rows);
    match validate_sequences(&collision, &graph) {
        Err(PackError::SequenceInvalid { fault }) => assert_eq!(fault, expected),
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

// ---- ACTS byte-level structural/index checks ----

const ACTION_LAYER: usize = 19;
const ACTION_TICKS_AT: usize = 32;
const ACTION_VAR: usize = 36;
const ACTION_FROM: usize = 38;
const ACTION_TO: usize = 39;
const ACTION_LIFE: usize = 40;
const ACTION_REQUIREMENT: usize = 44;
const PATH_COUNT: usize = 48;
const PATH_LEN: usize = 50;
const SEQUENCE_COUNT: usize = 76;
const SEQUENCE_ACTION: usize = 78;
const SEQUENCE_PATH: usize = 80;

fn acts_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&44i32.to_le_bytes());
    out.push(1);
    for value in [STAND.x, STAND.z, STAND.level, STAND.x, STAND.z, STAND.level] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.push(2); // Ground
    out.extend_from_slice(&ACTION_TICKS.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.push(0);
    out.push(1);
    out.extend_from_slice(&90i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    for tile in [STAND, TAKEOFF] {
        for value in [tile.x, tile.z, tile.level] {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    debug_assert_eq!(out.len(), 86);
    out
}

fn set_u16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn set_i32(bytes: &mut [u8], at: usize, value: i32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn decode_acts(bytes: &[u8]) -> Result<StateTables, PackError> {
    let mut reader = Cursor::new(bytes);
    let raw = read_acts(&mut reader)?;
    Ok(finish_state(Some(vec![spec()]), Some(raw))?.expect("state tables present"))
}

fn assert_acts_fault(bytes: &[u8], expected: SequenceFault) {
    match decode_acts(bytes) {
        Err(PackError::SequenceInvalid { fault }) => assert_eq!(fault, expected),
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

#[test]
fn acts_fault_action_count() {
    let mut bytes = acts_bytes();
    set_u16(&mut bytes, 0, 257);
    assert_acts_fault(&bytes, SequenceFault::ActionCount);
}

#[test]
fn acts_fault_path_count() {
    let mut bytes = acts_bytes();
    set_u16(&mut bytes, PATH_COUNT, 257);
    assert_acts_fault(&bytes, SequenceFault::PathCount);
}

#[test]
fn acts_fault_sequence_count() {
    let mut bytes = acts_bytes();
    set_u16(&mut bytes, SEQUENCE_COUNT, 257);
    assert_acts_fault(&bytes, SequenceFault::SequenceCount);
}

#[test]
fn acts_fault_action_layer() {
    let mut bytes = acts_bytes();
    bytes[ACTION_LAYER] = 9;
    assert_acts_fault(&bytes, SequenceFault::ActionLayer);
}

#[test]
fn acts_fault_action_ticks() {
    let mut bytes = acts_bytes();
    set_i32(&mut bytes, ACTION_TICKS_AT, -1);
    assert_acts_fault(&bytes, SequenceFault::ActionTicks);
}

#[test]
fn acts_fault_action_var_value_and_requirement() {
    let mut bytes = acts_bytes();
    set_u16(&mut bytes, ACTION_VAR, 1);
    assert_acts_fault(&bytes, SequenceFault::StateVariable);

    let mut bytes = acts_bytes();
    bytes[ACTION_FROM] = 2;
    assert_acts_fault(&bytes, SequenceFault::StateValue);
    let mut bytes = acts_bytes();
    bytes[ACTION_TO] = 2;
    assert_acts_fault(&bytes, SequenceFault::StateValue);

    let mut bytes = acts_bytes();
    set_i32(&mut bytes, ACTION_LIFE, 0);
    assert_acts_fault(&bytes, SequenceFault::ActionLife);
    let mut bytes = acts_bytes();
    set_i32(&mut bytes, ACTION_REQUIREMENT, 1);
    assert_acts_fault(&bytes, SequenceFault::ActionRequirement);
}

#[test]
fn acts_fault_path_length() {
    let mut bytes = acts_bytes();
    set_u16(&mut bytes, PATH_LEN, 1);
    assert_acts_fault(&bytes, SequenceFault::PathLength);
}

#[test]
fn acts_fault_action_and_path_indexes() {
    let mut bytes = acts_bytes();
    set_u16(&mut bytes, SEQUENCE_ACTION, 1);
    assert_acts_fault(&bytes, SequenceFault::ActionIndex);

    let mut bytes = acts_bytes();
    set_u16(&mut bytes, SEQUENCE_PATH, 1);
    assert_acts_fault(&bytes, SequenceFault::PathIndex);
}

#[test]
fn acts_valid_fixture_decodes() {
    assert!(decode_acts(&acts_bytes()).is_ok());
}

// ---- Cross-row and collision sequence checks ----

#[test]
fn sequence_fault_sequence_index() {
    assert_fault(SequenceFault::SequenceIndex, |_, rows, _, _| {
        rows[1].3 = Some(9);
    });
}

#[test]
fn sequence_fault_path_start() {
    assert_fault(SequenceFault::PathStart, |tables, _, _, _| {
        tables.paths[0] = vec![MID, TAKEOFF].into();
    });
}

#[test]
fn sequence_fault_path_level() {
    assert_fault(SequenceFault::PathLevel, |tables, _, _, _| {
        tables.paths[0] = vec![STAND, WorldTile { level: 1, ..MID }, TAKEOFF].into();
    });
}

#[test]
fn sequence_fault_path_step() {
    assert_fault(SequenceFault::PathStep, |tables, _, _, _| {
        tables.paths[0] = vec![STAND, TAKEOFF].into();
    });
}

#[test]
fn sequence_fault_path_stand() {
    assert_fault(SequenceFault::PathStand, |_, _, _, collision| {
        collision.blocked[0] |= 1 << STAND.x;
    });
}

#[test]
fn sequence_fault_path_takeoff() {
    assert_fault(SequenceFault::PathTakeoff, |tables, _, _, _| {
        tables.paths[0] = vec![STAND, MID, TAKEOFF, LANDING].into();
    });
}

#[test]
fn sequence_fault_crossing_index() {
    assert_fault(SequenceFault::CrossingIndex, |tables, _, _, _| {
        tables.sequences[0].crossing = 9;
    });
}

#[test]
fn sequence_fault_crossing_row() {
    assert_fault(SequenceFault::CrossingRow, |_, rows, _, _| {
        rows[0].3 = Some(0);
    });
}

#[test]
fn sequence_fault_crossing_state() {
    assert_fault(SequenceFault::CrossingState, |_, rows, _, _| {
        rows[0].1.clear();
    });
}

#[test]
fn sequence_fault_action_index_in_sequence_row() {
    assert_fault(SequenceFault::ActionIndex, |tables, _, _, _| {
        tables.sequences[0].action = 9;
    });
}

#[test]
fn sequence_fault_path_index_in_sequence_row() {
    assert_fault(SequenceFault::PathIndex, |tables, _, _, _| {
        tables.sequences[0].path = 9;
    });
}

#[test]
fn sequence_fault_sequence_takeoff() {
    assert_fault(SequenceFault::SequenceTakeoff, |_, _, edges, _| {
        edges[1].takeoff = Some(MID);
    });
}

#[test]
fn sequence_fault_sequence_walk_through() {
    assert_fault(SequenceFault::SequenceWalkThrough, |_, rows, _, _| {
        rows[1].2 = true;
    });
}

#[test]
fn sequence_fault_sequence_shape() {
    assert_fault(SequenceFault::SequenceShape, |_, _, edges, _| {
        edges[1].ticks += 1;
    });
}

#[test]
fn sequence_fault_crossing_requirement() {
    assert_fault(SequenceFault::CrossingRequirement, |_, rows, _, _| {
        rows[1].1.push(Condition::State(term(1)));
    });
}

#[test]
fn valid_sequence_fixture_passes() {
    let tables = tables();
    let mut graph = TransportGraphBuilder {
        edges: vec![edges()[0].clone(), edges()[1].clone()],
        ..TransportGraphBuilder::default()
    }
    .build();
    graph.install_state(tables, rows());
    assert!(validate_sequences(&collision(), &graph).is_ok());
}
