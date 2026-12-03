use std::sync::Arc;

use api::snapshot::{LocLayer, WorldTile};
use nav_planner::collision::{WorldCollision, LEVELS};
use nav_planner::pack::{
    decode, PackError, PackTable, SectionId, KNOWN_SECTIONS, REQUIRED_SECTIONS,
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

#[test]
fn state_sections_are_optional_but_required_when_present() {
    let plain = encode_plain_pack();
    let table = PackTable::from_bytes(&plain).expect("plain V21 table");
    assert!(table.get(SectionId::STAT).is_none());
    assert!(table.get(SectionId::ACTS).is_none());
    let (_, graph, _) = decode(&plain).expect("Slice 1-3 pack still loads");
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
