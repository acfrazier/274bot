//! Failure-mode and decode tests for `rebuild_main_make`.

use std::sync::Arc;

use super::ComponentType;
use client::client::{Client, ClientConfig};
use client::config::{Cache, IfType, ObjType};

use crate::snapshot::{GameSnapshot, ItemActionFamily, ItemContainer};

fn test_client(objs: Vec<ObjType>, ifaces: Vec<Option<Box<IfType>>>) -> Client {
    let mut client = Client::new(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: String::new(),
        members: true,
        lowmem: false,
    });
    client.cache = Arc::new(Cache {
        objs,
        ..Cache::default()
    });
    client.ifaces = Arc::new(ifaces);
    client.gens.iface = 1;
    client.gens.inv = 1;
    client
}

fn obj_with_ops(id: i32, name: &str, ops: &[Option<&str>; 5]) -> ObjType {
    ObjType {
        id,
        name: name.into(),
        iop: ops.map(|op| op.map(str::to_owned)),
        ..ObjType::default()
    }
}

fn root_layer(id: i32, children: Vec<i32>) -> Option<Box<IfType>> {
    Some(Box::new(IfType {
        id,
        layer_id: id,
        r#type: ComponentType::TYPE_LAYER,
        children: Some(children),
        ..IfType::default()
    }))
}

fn inv_grid(id: i32, obj_ops: bool, iop: [Option<&str>; 5]) -> Option<Box<IfType>> {
    Some(Box::new(IfType {
        id,
        layer_id: 1,
        r#type: ComponentType::TYPE_INV,
        obj_ops,
        iop: iop.map(|op| op.map(str::to_owned)),
        ..IfType::default()
    }))
}

fn seed_slots(client: &mut Client, com_id: usize, items: &[(i32, i32)]) {
    let overlay = client.iface_mut(com_id).expect("overlay slot");
    overlay.link_obj_type = Some(
        items
            .iter()
            .map(|(id, _)| if *id >= 0 { *id + 1 } else { 0 })
            .collect(),
    );
    overlay.link_obj_number = Some(items.iter().map(|(_, count)| *count).collect());
}

#[test]
fn main_make_ignores_obj_ops_containers_whose_items_lack_make_ops() {
    let objs = vec![
        obj_with_ops(0, "Puzzle tile", &[Some("Move"), None, None, None, None]),
        obj_with_ops(1, "Logs", &[None, None, None, None, None]),
    ];
    let ifaces = vec![
        None,
        root_layer(1, vec![2]),
        inv_grid(2, true, [None, None, None, None, None]),
    ];
    let mut client = test_client(objs, ifaces);
    client.main_modal_id = 1;
    seed_slots(&mut client, 2, &[(0, 1), (1, 1)]);

    let mut snapshot = GameSnapshot::new();
    assert!(snapshot.rebuild_main_make(&client));
    assert!(
        snapshot.main_make().is_empty(),
        "puzzle boards and plain held items must not masquerade as make panels"
    );
}

#[test]
fn main_make_ignores_shop_and_trade_component_ops() {
    let objs = vec![obj_with_ops(0, "Hammer", &[None, None, None, None, None])];
    let ifaces = vec![
        None,
        root_layer(1, vec![2]),
        inv_grid(
            2,
            false,
            [
                Some("Value"),
                Some("Buy 1"),
                Some("Buy 5"),
                Some("Buy 10"),
                None,
            ],
        ),
    ];
    let mut client = test_client(objs, ifaces);
    client.main_modal_id = 1;
    seed_slots(&mut client, 2, &[(0, 5)]);

    let mut snapshot = GameSnapshot::new();
    assert!(snapshot.rebuild_main_make(&client));
    assert!(snapshot.main_make().is_empty());
}

#[test]
fn main_make_reads_obj_ops_items_whose_held_ops_start_with_make() {
    let objs = vec![
        obj_with_ops(0, "Blank ring", &[None, None, None, None, None]),
        obj_with_ops(1, "Gold ring", &[Some("Make"), None, None, None, None]),
        obj_with_ops(
            2,
            "Sapphire ring",
            &[Some("Make"), Some("Make 5"), Some("Make 10"), None, None],
        ),
    ];
    let ifaces = vec![
        None,
        root_layer(1, vec![2]),
        inv_grid(2, true, [None, None, None, None, None]),
    ];
    let mut client = test_client(objs, ifaces);
    client.main_modal_id = 1;
    seed_slots(&mut client, 2, &[(0, 1), (1, 1), (-1, 0), (2, 1)]);

    let mut snapshot = GameSnapshot::new();
    assert!(snapshot.rebuild_main_make(&client));
    let rows = snapshot.main_make();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (
            rows[0].def.id,
            rows[0].slot,
            rows[0].container,
            rows[0].action_family
        ),
        (1, 1, ItemContainer::MainMake, ItemActionFamily::Held)
    );
    assert_eq!(rows[0].actions[0].as_deref(), Some("Make"));
    assert_eq!(
        (
            rows[1].def.id,
            rows[1].slot,
            rows[1].container,
            rows[1].action_family
        ),
        (2, 3, ItemContainer::MainMake, ItemActionFamily::Held)
    );
    assert_eq!(rows[1].actions[1].as_deref(), Some("Make 5"));
    assert_eq!(rows[1].actions[2].as_deref(), Some("Make 10"));
}

#[test]
fn main_make_prefers_component_make_ops_over_obj_ops() {
    let objs = vec![obj_with_ops(
        0,
        "Steel nails",
        &[Some("Make"), None, None, None, None],
    )];
    let ifaces = vec![
        None,
        root_layer(1, vec![2]),
        inv_grid(
            2,
            true,
            [Some("Make"), Some("Make 5"), Some("Make 10"), None, None],
        ),
    ];
    let mut client = test_client(objs, ifaces);
    client.main_modal_id = 1;
    seed_slots(&mut client, 2, &[(0, 1)]);

    let mut snapshot = GameSnapshot::new();
    assert!(snapshot.rebuild_main_make(&client));
    let rows = snapshot.main_make();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].action_family, ItemActionFamily::Component);
    assert_eq!(rows[0].actions[2].as_deref(), Some("Make 10"));
}
