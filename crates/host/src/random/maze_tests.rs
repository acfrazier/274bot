use super::*;
use api::snapshot::{LocLayer, LocView, WorldTile};

fn loc_row(wx: i32, wz: i32, id: i32, shape: i32, angle: i32) -> LocView {
    LocView {
        typecode: 0,
        info: 0,
        id,
        name: None,
        description: None,
        actions: Vec::new(),
        tile: WorldTile::new(wx, wz, 0),
        distance: 0,
        layer: LocLayer::Wall,
        shape,
        angle,
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: true,
        block_range: true,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}

#[test]
fn scene_locs_build_maze_graph_and_solve_one_way_door_route() {
    let mut snap = GameSnapshot::default();
    snap.seed_tile(WorldTile::new(2908, 4576, 0));
    snap.seed_locs(vec![
        loc_row(2909, 4575, WALL_ID, 0, 0),
        loc_row(2909, 4577, WALL_ID, 0, 0),
        loc_row(2909, 4576, 3628, 0, 0),
        loc_row(2910, 4576, 3628, 0, 2),
        loc_row(2911, 4575, MAZE_SHRINE_LOC, 10, 0),
    ]);

    let graph = MazeGraph::from_snapshot(&snap);
    assert_eq!(graph.shrine, (2911, 4575));
    assert_eq!(graph.door_id.get(&(2909, 4576)), Some(&3628));
    assert_eq!(graph.door_id.get(&(2910, 4576)), Some(&3628));

    let route = select_route(&graph, (2908, 4576)).expect("route from live scene locs");
    assert_eq!(route, vec![(2909, 4576), (2910, 4576)]);
}

#[test]
fn one_way_door_blocks_wrong_approach_side() {
    let door = DoorInfo {
        tile: (2910, 4576),
        id: 3629,
        angle: 2,
    };
    assert!(door_passable(&door, (2910, 4576)));
    assert!(!door_passable(&door, (2911, 4576)));
}

#[test]
fn walled_in_spawn_returns_no_route() {
    let graph = build_maze_world(&[
        (2905, 4576, WALL_ID, 0, 0),
        (2905, 4576, WALL_ID, 0, 1),
        (2905, 4576, WALL_ID, 0, 2),
        (2905, 4576, WALL_ID, 0, 3),
        (2911, 4575, MAZE_SHRINE_LOC, 10, 0),
    ]);
    assert_eq!(select_route(&graph, (2905, 4576)), None);
}
