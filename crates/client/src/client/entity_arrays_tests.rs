use super::*;

#[test]
fn fresh_client_entity_arrays_start_empty() {
    let client = Client::new(ClientConfig {
        host: String::new(),
        port: 0,
        cache_dir: String::new(),
        members: false,
        lowmem: true,
    });
    assert_eq!(client.npc.capacity(), 0);
    assert_eq!(client.npc_ids.capacity(), 0);
    assert_eq!(client.players.capacity(), 0);
    assert_eq!(client.player_ids.capacity(), 0);
    assert_eq!(client.entity_update_ids.capacity(), 0);
    assert_eq!(client.entity_removal_ids.capacity(), 0);
    assert_eq!(client.player_appearance_buffer.capacity(), 0);
    assert_eq!(client.pick_typecodes.capacity(), 0);
}

#[test]
fn entity_growth_respects_bounds_without_panic() {
    let mut ids: Vec<i32> = Vec::new();
    set_indexed_i32(&mut ids, 2, 4, 42);
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[2], 42);
    set_indexed_i32(&mut ids, 4, 4, 99);
    assert_eq!(ids.len(), 3);
    assert!(ensure_index(&mut ids, 4, 4, || 0).is_none());
    assert!(ensure_index(&mut ids, 3, 4, || 0).is_some());
    assert_eq!(ids.len(), 4);

    let mut slots: Vec<Option<Box<ClientNpc>>> = Vec::new();
    let Some(slot) = ensure_slot(&mut slots, 1, 4, || Box::new(ClientNpc::default())) else {
        panic!("slot 1 must grow");
    };
    assert!(slot.is_some());
    assert!(ensure_slot(&mut slots, 4, 4, || Box::new(ClientNpc::default())).is_none());
    assert_eq!(slots.len(), 2);
    set_slot(&mut slots, 4, 4, None);
    assert_eq!(slots.len(), 2);
    set_slot(&mut slots, 3, 4, None);
    assert_eq!(slots.len(), 4);
    assert!(take_slot(&mut slots, 3, 4).is_none());
    assert!(take_slot(&mut slots, 4, 4).is_none());
}
