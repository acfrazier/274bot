use super::*;
use std::sync::Arc;

fn loc_view(x: i32, z: i32, level: i32) -> LocView {
    LocView {
        typecode: 0,
        info: 0,
        id: 1,
        name: None,
        description: None,
        actions: Vec::new(),
        tile: WorldTile::new(x, z, level),
        layer: LocLayer::Ground,
        shape: 0,
        angle: 0,
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: false,
        block_range: false,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}

#[test]
fn loc_distance_tracks_player_tile_without_cloning_loc_rows() {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_locs(vec![loc_view(3200, 3200, 0)]);
    let before = Arc::clone(&snapshot.loc);
    snapshot.seed_tile(WorldTile::new(3200, 3197, 0));
    assert_eq!(snapshot.loc_distance(&snapshot.locs()[0]), 3);
    snapshot.seed_tile(WorldTile::new(3203, 3200, 0));
    assert_eq!(snapshot.loc_distance(&snapshot.locs()[0]), 3);
    assert!(Arc::ptr_eq(&before, &snapshot.loc));
}

#[test]
fn distance_from_missing_origin_is_zero() {
    let loc = loc_view(3200, 3200, 0);
    assert_eq!(loc.distance_from(None), 0);
    assert_eq!(loc.distance_from(Some(WorldTile::new(3200, 3199, 0))), 1);
}
