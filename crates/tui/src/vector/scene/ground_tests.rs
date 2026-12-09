//! Tests of [`super`].

use super::*;

fn ramp() -> Arc<[i32]> {
    let heights: Vec<i32> = (0..CORNERS * CORNERS)
        .map(|i| (i / CORNERS) as i32 * 10)
        .collect();
    heights.into()
}

#[test]
fn heights_interpolate_between_corners() {
    let (heights, none, link): (_, Arc<[i32]>, Arc<[u8]>) = (ramp(), Arc::from([]), Arc::from([]));
    let ground = Ground::of(&heights, &none, &link);
    assert_eq!(ground.height(0.0, 0.0), 0.0);
    assert_eq!(ground.height(TILE, 7.0), 10.0);
    assert!((ground.height(TILE * 2.5, TILE * 3.5) - 25.0).abs() < 1.0e-3);
}

#[test]
fn an_unbuilt_grid_is_flat_and_unavailable() {
    let empty: Arc<[i32]> = Arc::from([]);
    let link: Arc<[u8]> = Arc::from([]);
    let ground = Ground::of(&empty, &empty, &link);
    assert!(!ground.available());
    assert_eq!(ground.height(500.0, 500.0), 0.0);
}

#[test]
fn a_link_below_tile_reads_the_plane_above() {
    let heights = ramp();
    let above: Arc<[i32]> = vec![-300; CORNERS * CORNERS].into();
    let mut flags = vec![0_u8; TILES * TILES];
    flags[2 * TILES + 2] = 1;
    let link: Arc<[u8]> = flags.into();
    let ground = Ground::of(&heights, &above, &link);
    assert_eq!(ground.height(TILE * 2.0, TILE * 2.0), -300.0);
    assert_eq!(ground.height(TILE * 5.0, TILE * 5.0), 50.0);
}

#[test]
fn the_plane_above_has_its_own_height_and_the_top_plane_has_none() {
    let heights = ramp();
    let above: Arc<[i32]> = vec![-300; CORNERS * CORNERS].into();
    let link: Arc<[u8]> = Arc::from([]);
    let ground = Ground::of(&heights, &above, &link);
    assert_eq!(ground.height_above(TILE * 5.0, TILE * 5.0), Some(-300.0));
    assert_eq!(
        ground.height(TILE * 5.0, TILE * 5.0),
        50.0,
        "the bot's plane is untouched"
    );
    let none: Arc<[i32]> = Arc::from([]);
    let top = Ground::of(&heights, &none, &link);
    assert_eq!(top.height_above(TILE * 5.0, TILE * 5.0), None);
}
