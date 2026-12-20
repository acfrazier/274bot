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
        ..Default::default()
    };
    let target = LocType {
        id: 11,
        name: "target".into(),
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

fn bot(cache: Arc<Cache>) -> Client {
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
    client.map_build_base_x = 0;
    client.map_build_base_z = 0;
    client.map_build_centre_zone_x = 6;
    client.map_build_centre_zone_z = 6;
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
    let first = bot(cache.clone());
    let second = bot(cache);
    let first_rows = publish(&first);
    let second_rows = publish(&second);
    assert!(first_rows.key.is_some());
    assert!(second_rows.key.is_some());
    assert!(Arc::ptr_eq(&first_rows.rows, &second_rows.rows));
}

#[test]
fn morph_varp_change_does_not_poison_other_client() {
    let cache = Arc::new(base_cache());
    let first = bot(cache.clone());
    let mut second = bot(cache);
    let first_rows = publish(&first);
    second.var[100] = 1;
    second.gens.varp += 1;
    let second_rows = publish(&second);
    assert!(!Arc::ptr_eq(&first_rows.rows, &second_rows.rows));
    let first_again = publish(&first);
    assert!(Arc::ptr_eq(&first_rows.rows, &first_again.rows));
}

#[test]
fn dynamic_loc_change_does_not_poison_other_client() {
    let cache = Arc::new(base_cache());
    let first = bot(cache.clone());
    let mut second = bot(cache);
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
