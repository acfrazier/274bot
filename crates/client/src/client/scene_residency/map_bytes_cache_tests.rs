use super::*;

use crate::client::{Client, ClientConfig};
use crate::config::Cache;

#[test]
fn identical_bytes_share_and_different_bytes_never_alias() {
    let first = intern_map_square_bytes(ClientRevision::R274, false, 41, vec![1, 2, 3]);
    let second = intern_map_square_bytes(ClientRevision::R274, false, 41, vec![1, 2, 3]);
    assert!(Arc::ptr_eq(&first, &second));

    let different = intern_map_square_bytes(ClientRevision::R274, false, 41, vec![1, 2, 4]);
    assert!(!Arc::ptr_eq(&first, &different));
    assert_eq!(different.as_slice(), &[1, 2, 4]);
}

fn parked_client() -> Client {
    let mut client = Client::from_shared_with_revision(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        Arc::new(Cache::default()),
        Arc::new(Vec::new()),
        Arc::new(Vec::new()),
        ClientRevision::R274,
    );
    client.scene_state = 1;
    client.map_build_index = vec![0];
    client.map_build_ground_file = vec![73];
    client.map_build_location_file = vec![74];
    client.map_build_ground_data = vec![None];
    client.map_build_location_data = vec![None];
    client
}

#[test]
fn parked_clients_share_square_bytes_without_aliasing_different_data() {
    let mut first = parked_client();
    let mut second = parked_client();
    first.fill_map_build_square(73, vec![1, 2, 3]);
    second.fill_map_build_square(73, vec![1, 2, 3]);
    first.fill_map_build_square(74, vec![4, 5, 6]);
    second.fill_map_build_square(74, vec![4, 5, 6]);

    let Some(first_ground) = first.map_build_ground_data[0].as_ref() else {
        panic!("first ground bytes missing");
    };
    let Some(second_ground) = second.map_build_ground_data[0].as_ref() else {
        panic!("second ground bytes missing");
    };
    let Some(first_location) = first.map_build_location_data[0].as_ref() else {
        panic!("first location bytes missing");
    };
    let Some(second_location) = second.map_build_location_data[0].as_ref() else {
        panic!("second location bytes missing");
    };
    assert!(Arc::ptr_eq(first_ground, second_ground));
    assert!(Arc::ptr_eq(first_location, second_location));

    second.fill_map_build_square(73, vec![9, 8, 7]);
    let Some(changed) = second.map_build_ground_data[0].as_ref() else {
        panic!("changed ground bytes missing");
    };
    assert!(!Arc::ptr_eq(first_ground, changed));
    assert_eq!(changed.as_slice(), &[9, 8, 7]);
    assert_eq!(first_ground.as_slice(), &[1, 2, 3]);
}
