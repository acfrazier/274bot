use std::sync::Arc;

use api::snapshot::Family;
use client::client::{Client, ClientConfig};
use client::config::{Cache, LocMorph, LocType, VarBitType, VarpType};
use client::dash3d::LocChange;
use client::io::ClientRevision;

use super::Snap;

fn base_cache() -> Cache {
    let mut cache = Cache::default();
    let loc = LocType {
        id: 10,
        name: "base".into(),
        active: true,
        anim: 0,
        ..Default::default()
    };
    let target = LocType {
        id: 11,
        name: "target".into(),
        active: true,
        anim: 0,
        ..Default::default()
    };
    cache.locs = (0..12).map(|_| LocType::default()).collect();
    cache.locs[10] = loc;
    cache.locs[11] = target;
    cache.varbits = vec![VarBitType {
        basevar: 100,
        startbit: 0,
        endbit: 0,
        debugname: String::new(),
    }];
    cache.varps = (0..101).map(|_| VarpType::default()).collect();
    cache.loc_morphs = vec![(
        10,
        LocMorph {
            varbit: 0,
            varp: -1,
            targets: vec![10, 11],
        },
    )];
    cache
}

fn empty_ground_square() -> Arc<Vec<u8>> {
    Arc::new(vec![0u8; 4 * 64 * 64])
}

fn single_loc_square(loc_id: u8) -> Arc<Vec<u8>> {
    // deltaId = loc_id + 1, raw (8, 8) -> offset (40, 40) on zone 50, wall (info 0),
    // inner pos terminator 0x00, outer id terminator 0x00.
    Arc::new(vec![loc_id + 1, 0x82, 0x09, 0x00, 0x00, 0x00])
}

fn unkeyed_bot(cache: Arc<Cache>) -> Client {
    let mut client = Client::from_shared_with_revision(
        ClientConfig {
            host: "127.0.0.1".into(),
            port: 43594,
            cache_dir: std::env::temp_dir()
                .join(format!("274bot-loc-cache-test-{}", std::process::id()))
                .to_str()
                .expect("temp path")
                .into(),
            members: true,
            lowmem: true,
        },
        cache,
        Arc::new(Vec::new()),
        Vec::new(),
        ClientRevision::R377,
    );
    client.set_render_world_wanted(false);
    client.var = vec![0; 101];
    client.gens.scene = 1;
    client.minusedlevel = 0;
    client
}

fn keyed_bot(cache: Arc<Cache>) -> Client {
    let mut client = unkeyed_bot(cache);
    client.ingame = true;
    client.scene_state = 1;
    client.map_build_centre_zone_x = 50;
    client.map_build_centre_zone_z = 50;
    client.map_build_base_x = (50 - 6) * 8;
    client.map_build_base_z = (50 - 6) * 8;
    client.map_build_index = vec![(6 << 8) + 6];
    client.map_build_ground_file = vec![-1];
    client.map_build_location_file = vec![-1];
    client.map_build_ground_data = vec![Some(empty_ground_square())];
    client.map_build_location_data = vec![Some(single_loc_square(10))];
    client.awaiting_player_info = false;
    client.check_scene();
    assert!(client.region().key().is_some());
    client
}

fn publish(client: &Client) -> Arc<api::snapshot::LocRows> {
    let mut snapshot = api::snapshot::GameSnapshot::default();
    Snap(&mut snapshot).rebuild_family(client, Family::Loc);
    std::mem::replace(&mut snapshot.loc, api::snapshot::LocRows::empty())
}

#[test]
fn two_clients_same_region_share_loc_rows() {
    let cache = Arc::new(base_cache());
    let first = keyed_bot(cache.clone());
    let second = keyed_bot(cache);
    let first_rows = publish(&first);
    let second_rows = publish(&second);
    assert!(!first_rows.rows.is_empty());
    assert!(Arc::ptr_eq(&first_rows.rows, &second_rows.rows));
}

#[test]
fn unkeyed_region_bypasses_global_loc_cache() {
    let cache = Arc::new(base_cache());
    let first = unkeyed_bot(cache.clone());
    let second = unkeyed_bot(cache);
    assert!(first.region().key().is_none());
    let first_rows = publish(&first);
    let second_rows = publish(&second);
    assert!(!Arc::ptr_eq(&first_rows.rows, &second_rows.rows));
}

#[test]
fn morph_varp_change_does_not_poison_other_client() {
    let cache = Arc::new(base_cache());
    let first = keyed_bot(cache.clone());
    let mut second = keyed_bot(cache);
    let first_rows = publish(&first);
    second.var[100] = 1;
    second.gens.varp += 1;
    let second_rows = publish(&second);
    assert_eq!(first_rows.rows[0].name.as_deref(), Some("base"));
    assert_eq!(second_rows.rows[0].name.as_deref(), Some("target"));
    assert!(!Arc::ptr_eq(&first_rows.rows, &second_rows.rows));
    let first_again = publish(&first);
    assert!(Arc::ptr_eq(&first_rows.rows, &first_again.rows));
}

#[test]
fn dynamic_loc_change_does_not_poison_other_client() {
    let cache = Arc::new(base_cache());
    let first = keyed_bot(cache.clone());
    let mut second = keyed_bot(cache);
    let first_rows = publish(&first);
    second.gens.scene += 1;
    second.loc_changes.push(LocChange {
        level: 0,
        layer: 0,
        x: 1,
        z: 1,
        old_type: 0,
        old_angle: 0,
        old_shape: 0,
        new_type: 11,
        new_angle: 0,
        new_shape: 0,
        start_time: 0,
        end_time: -1,
        ..LocChange::default()
    });
    let second_rows = publish(&second);
    assert!(!Arc::ptr_eq(&first_rows.rows, &second_rows.rows));
    let first_again = publish(&first);
    assert!(Arc::ptr_eq(&first_rows.rows, &first_again.rows));
}
