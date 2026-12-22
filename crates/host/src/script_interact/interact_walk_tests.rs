use super::*;
use crate::neural_combat::tests::make_npc;

const SHEEP: i32 = 43;
const SHEARED_SHEEP: i32 = 42;

fn npc_args<'a>() -> UseOnArgs<'a> {
    UseOnArgs {
        name: "Shears",
        kind: "npc",
        target_name: None,
        x: 3200,
        z: 3200,
        level: 0,
        index: Some(7),
        source_item_id: Some(1735),
        source_item_slot: Some(0),
        target_item_id: Some(SHEEP),
        target_item_slot: None,
    }
}

fn snapshot_with(type_id: i32) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    let tile = WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    snapshot.seed_npcs(vec![make_npc(7, type_id as usize, tile, 3, 3)]);
    snapshot
}

fn resolved_index(snapshot: &GameSnapshot) -> Option<usize> {
    let query = use_on_query(&npc_args());
    match resolve_op_target(snapshot, None, query) {
        Some(api::interact::OpTarget::Npc(npc)) => Some(npc.index),
        _ => None,
    }
}

#[test]
fn use_on_npc_resolves_the_requested_type_at_the_index() {
    assert_eq!(resolved_index(&snapshot_with(SHEEP)), Some(7));
}

#[test]
fn use_on_npc_refuses_an_index_whose_type_morphed() {
    assert_eq!(resolved_index(&snapshot_with(SHEARED_SHEEP)), None);
}
