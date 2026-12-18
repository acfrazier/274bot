//! An attached slot attacks an NPC only through the engine's own "Attack"
//! operation, whatever the tick budget; it never falls back to a blind `OPNPC2`.

use std::sync::Arc;

use crate::SlotInput;
use api::selected::ClientRevision;
use api::snapshot::{GameSnapshot, NpcView, WorldTile};
use client_adapter::client_types::ClientConfig;
use client_adapter::config::Cache;
use client_adapter::io::Isaac;
use client_adapter::Client;

use super::action_combat::emit_npc_attack_packets;
use super::observer::{bind_lockstep_observer, LockstepWireObserver};

fn offline_client() -> Client {
    let mut client = Client::from_shared_with_revision(
        ClientConfig {
            host: "127.0.0.1".to_owned(),
            port: 43594,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        Arc::new(Cache::default()),
        Arc::new(Vec::new()),
        Vec::new(),
        ClientRevision::R289,
    );
    client.set_draw(false);
    client.as_raw_mut().ingame = true;
    client.as_raw_mut().scene_state = 2;
    client.as_raw_mut().out.random = Some(Isaac::new(&[5, 6, 7, 8]));
    client
}

fn npc_with_actions(actions: Vec<Option<String>>) -> NpcView {
    let tile = WorldTile::new(3135, 3542, 0);
    NpcView {
        index: 10,
        r#type: Some(1158),
        name: Some("Kalphite Queen".to_owned()),
        actions,
        tile,
        distance: 2,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 120,
        total_health: 255,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 333,
        size: 3,
        network: tile,
        x: 0,
        z: 0,
        yaw: 0,
    }
}

fn snapshot(attached: bool) -> GameSnapshot {
    let mut snap = GameSnapshot::new();
    snap.seed_ingame(2);
    snap.seed_tile(WorldTile::new(3133, 3542, 0));
    snap.seed_attached(attached);
    snap
}

/// Run one attack and report what it returned and how many bytes it put on the wire.
fn attack(snap: &GameSnapshot, npc: &NpcView, budget: u8) -> (u8, u64) {
    let mut client = offline_client();
    let slot_input = SlotInput::new();
    let observer: Arc<LockstepWireObserver> = bind_lockstep_observer(&mut client, &slot_input);
    let used = emit_npc_attack_packets(snap, &mut client, npc, budget);
    client.as_raw_mut().out.finish_packet();
    (used, observer.take_pending_bytes())
}

#[test]
fn an_attached_slot_refuses_an_npc_without_attack_at_every_budget() {
    let snap = snapshot(true);
    let npc = npc_with_actions(vec![None, Some("Talk-to".to_owned())]);
    for budget in [1, 2] {
        assert_eq!(
            attack(&snap, &npc, budget),
            (0, 0),
            "budget {budget}: no Attack operation means no packet"
        );
    }
}

#[test]
fn an_attached_single_packet_attack_sends_one_packet_for_the_attack_operation() {
    let snap = snapshot(true);
    let npc = npc_with_actions(vec![
        Some("Examine".to_owned()),
        None,
        Some("Attack".to_owned()),
    ]);
    let (used, bytes) = attack(&snap, &npc, 1);
    assert_eq!(used, 1);
    assert!(bytes > 0, "one OPNPC packet reached the wire");
}

#[test]
fn an_unattached_slot_keeps_the_blind_opnpc2_of_the_offline_fixtures() {
    let snap = snapshot(false);
    let npc = npc_with_actions(vec![None, Some("Talk-to".to_owned())]);
    let (used, bytes) = attack(&snap, &npc, 1);
    assert_eq!(used, 1);
    assert!(bytes > 0);
}
