use std::sync::Arc;

use api::snapshot::Family;
use client::client::{Client, ClientConfig};
use client::config::if_type::ComponentType;
use client::config::{Cache, IfType, IfTypeMut};
use client::io::{Packet, ServerProt};

use super::Snap;

const INV_COMPONENT: usize = 7;
const ROOT_COMPONENT: usize = 1;

fn inv_client() -> Client {
    let mut client = Client::from_shared(
        ClientConfig {
            host: "127.0.0.1".into(),
            port: 43594,
            cache_dir: std::env::temp_dir()
                .join(format!("274bot-split-gate-test-{}", std::process::id()))
                .to_str()
                .expect("temp path")
                .into(),
            members: true,
            lowmem: true,
        },
        Arc::new(Cache::default()),
        Arc::new(Vec::new()),
        Vec::new(),
    );
    client.set_iface(
        INV_COMPONENT,
        IfType {
            id: INV_COMPONENT as i32,
            r#type: ComponentType::TYPE_INV,
            obj_ops: true,
            ..IfType::default()
        },
    );
    client.set_iface_mut(
        INV_COMPONENT,
        IfTypeMut {
            link_obj_type: Some(vec![0; 4]),
            link_obj_number: Some(vec![0; 4]),
            ..IfTypeMut::default()
        },
    );
    client.set_iface(
        ROOT_COMPONENT,
        IfType {
            id: ROOT_COMPONENT as i32,
            children: Some(vec![INV_COMPONENT as i32]),
            ..IfType::default()
        },
    );
    client.side_icon = [ROOT_COMPONENT as i32; 14];
    client
}

fn send_inv_full(client: &mut Client, component: i32, entries: &[i32]) {
    let mut bytes = vec![(component >> 8) as u8, component as u8, entries.len() as u8];
    for entry in entries {
        bytes.extend_from_slice(&u16::try_from(*entry + 1).expect("id fits").to_be_bytes());
        bytes.push(1);
    }
    let mut packet = Packet::new(bytes);
    client.psize = i32::try_from(packet.data().len()).expect("packet fits");
    client.handle_packet(ServerProt::UPDATE_INV_FULL, &mut packet);
}

fn send_inv_partial(client: &mut Client, component: i32, slot: i32, id: i32, count: i32) {
    let mut bytes = vec![(component >> 8) as u8, component as u8, slot as u8];
    bytes.extend_from_slice(&u16::try_from(id + 1).expect("id fits").to_be_bytes());
    bytes.push(count as u8);
    let mut packet = Packet::new(bytes);
    client.psize = i32::try_from(packet.data().len()).expect("packet fits");
    client.handle_packet(ServerProt::UPDATE_INV_PARTIAL, &mut packet);
}

#[test]
fn inv_only_update_refreshes_inventory_without_structural_widget_rebuild() {
    let mut client = inv_client();
    let mut snapshot = api::snapshot::GameSnapshot::default();
    send_inv_full(&mut client, INV_COMPONENT as i32, &[10]);
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Inventory));
    assert_eq!(snapshot.inventory.len(), 1);
    client.gens.iface += 1;
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Widgets));
    assert_eq!(snapshot.widgets.len(), 2);
    assert_eq!(
        snapshot
            .widgets
            .iter()
            .find(|w| w.component_id == INV_COMPONENT as i32)
            .map(|w| w.items.len()),
        Some(1)
    );
    let structure_before = snapshot
        .widgets
        .iter()
        .map(|w| (w.component_id, w.parent_id, w.root_component_id))
        .collect::<Vec<_>>();
    let iface_gate_before = snapshot.widgets_gate.iface;
    send_inv_partial(&mut client, INV_COMPONENT as i32, 1, 20, 3);
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Inventory));
    assert_eq!(
        snapshot
            .inventory
            .iter()
            .map(|v| v.def.id)
            .collect::<Vec<_>>(),
        [10, 20]
    );
    let changed = Snap(&mut snapshot).rebuild_family(&client, Family::Widgets);
    assert!(!changed);
    assert_eq!(
        snapshot
            .widgets
            .iter()
            .map(|w| (w.component_id, w.parent_id, w.root_component_id))
            .collect::<Vec<_>>(),
        structure_before
    );
    assert_eq!(snapshot.widgets_gate.iface, iface_gate_before);
    assert_eq!(
        snapshot
            .widgets
            .iter()
            .find(|w| w.component_id == INV_COMPONENT as i32)
            .map(|w| w.items.len()),
        Some(2)
    );
}

#[test]
fn iface_only_update_preserves_inventory_items() {
    let mut client = inv_client();
    let mut snapshot = api::snapshot::GameSnapshot::default();
    send_inv_full(&mut client, INV_COMPONENT as i32, &[10]);
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Inventory));
    assert_eq!(snapshot.inventory.len(), 1);
    client.gens.iface += 1;
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Inventory));
    assert_eq!(
        snapshot
            .inventory
            .iter()
            .map(|v| v.def.id)
            .collect::<Vec<_>>(),
        [10]
    );
}

fn widget_client() -> Client {
    let mut client = inv_client();
    client.gens.iface += 1;
    client
}

#[test]
fn widgets_are_wanted_by_default_and_populate_widgets_and_side_tabs() {
    let client = widget_client();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    assert!(snapshot.widgets_wanted());
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Widgets));
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs));
    assert_eq!(snapshot.widgets.len(), 2);
    assert_eq!(snapshot.side_tabs.len(), 14);
    assert!(snapshot.side_tabs_available);
}

#[test]
fn unwanted_widgets_release_both_families_and_stay_empty() {
    let mut client = widget_client();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Widgets));
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs));
    snapshot.set_widgets_wanted(false);
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Widgets));
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs));
    assert!(snapshot.widgets.is_empty() && snapshot.widgets.capacity() == 0);
    assert!(snapshot.side_tabs.is_empty() && snapshot.side_tabs.capacity() == 0);
    assert!(!snapshot.side_tabs_available);
    client.gens.iface += 1;
    assert!(!Snap(&mut snapshot).rebuild_family(&client, Family::Widgets));
    assert!(!Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs));
    assert!(snapshot.widgets.is_empty());
    assert!(snapshot.side_tabs.is_empty());
}

#[test]
fn requesting_widgets_again_rebuilds_without_an_iface_change() {
    let client = widget_client();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Widgets));
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs));
    snapshot.set_widgets_wanted(false);
    let _ = Snap(&mut snapshot).rebuild_family(&client, Family::Widgets);
    let _ = Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs);
    snapshot.set_widgets_wanted(true);
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Widgets));
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs));
    assert_eq!(snapshot.widgets.len(), 2);
    assert_eq!(snapshot.side_tabs.len(), 14);
    assert!(snapshot.side_tabs_available);
}

#[test]
fn reconnect_release_preserves_session_iface_watermark() {
    let mut client = widget_client();
    client.gens.iface = 9;
    client.gens.inv = 6;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    snapshot.set_widgets_wanted(false);
    snapshot.reset_session(api::domain::ClientGens {
        iface: 9,
        inv: 6,
        ..Default::default()
    });
    let _ = Snap(&mut snapshot).rebuild_family(&client, Family::Widgets);
    let _ = Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs);
    client.gens.inv = 7;
    snapshot.inv_session_current = true;
    snapshot.set_widgets_wanted(true);
    let _ = Snap(&mut snapshot).rebuild_family(&client, Family::Widgets);
    let _ = Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs);
    assert!(snapshot.widgets.is_empty());
    assert!(snapshot.side_tabs.is_empty());
    client.gens.iface = 10;
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::Widgets));
    assert!(Snap(&mut snapshot).rebuild_family(&client, Family::SideTabs));
    assert_eq!(snapshot.widgets.len(), 2);
    assert_eq!(snapshot.side_tabs.len(), 14);
}
