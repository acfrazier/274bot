//! Tests of [`super`].

use super::*;

#[test]
fn a_straight_wall_stands_on_the_edge_its_angle_names() {
    let (from, to) = edge((192.0, 320.0), 0);
    assert_eq!((from, to), ((128.0, 256.0), (128.0, 384.0)), "west edge");
    let (from, to) = edge((192.0, 320.0), 2);
    assert_eq!((from, to), ((256.0, 384.0), (256.0, 256.0)), "east edge");
}

#[test]
fn a_diagonal_wall_runs_between_opposite_corners() {
    let c = (64.0, 64.0);
    assert_eq!(
        (diagonal(c, 0), diagonal(c, 2)),
        ((0.0, 0.0), (128.0, 128.0))
    );
    assert_eq!(
        (diagonal(c, 1), diagonal(c, 3)),
        ((0.0, 128.0), (128.0, 0.0))
    );
}

fn wall_hull(level: i32, shape: i32, angle: i32) -> ProjectionLocView {
    ProjectionLocView {
        level,
        rank: RANK_WALL,
        scene_x: 192,
        scene_z: 320,
        shape,
        angle,
        top_height: 300,
        ..ProjectionLocView::default()
    }
}

fn shapes(hulls: Vec<ProjectionLocView>, level: i32) -> LocShapes {
    let mut shapes = LocShapes::default();
    shapes.sync(&hulls.into(), level);
    shapes
}

#[test]
fn a_wall_is_placed_by_its_own_shape_and_angle_without_a_loc_view() {
    let shapes = shapes(vec![wall_hull(0, WALL_L, 2)], 0);
    let edges: Vec<_> = shapes
        .walls
        .iter()
        .map(|wall| (wall.from, wall.to))
        .collect();
    assert_eq!(
        edges,
        [edge((192.0, 320.0), 2), edge((192.0, 320.0), 3)],
        "an L wall is the edges of its angle and the next"
    );
}

#[test]
fn locs_on_the_plane_above_are_kept_as_upper_and_other_planes_are_not_drawn() {
    let scenery = |level| ProjectionLocView {
        level,
        rank: RANK_SCENERY,
        half_width: 64,
        half_length: 64,
        top_height: 200,
        id: 7,
        shape: 10,
        angle: 5,
        blocks: true,
        ..ProjectionLocView::default()
    };
    let shapes = shapes(
        vec![
            scenery(1),
            scenery(2),
            scenery(3),
            scenery(2),
            wall_hull(1, WALL_STRAIGHT, 0),
            wall_hull(2, WALL_STRAIGHT, 0),
            wall_hull(0, WALL_STRAIGHT, 0),
        ],
        1,
    );
    let own: Vec<_> = shapes.hulls.iter().map(|hull| hull.upper).collect();
    assert_eq!(
        own,
        [false, true, true],
        "levels 1, 2 and 2 relative to a bot on 1"
    );
    let walls: Vec<_> = shapes.walls.iter().map(|wall| wall.upper).collect();
    assert_eq!(walls, [false, true], "the plane below is dropped");
    let hull = shapes.hulls[0];
    assert_eq!(
        hull.loc,
        LocRef {
            id: 7,
            shape: 10,
            angle: 1
        }
    );
    assert!(hull.blocks);
}

#[test]
fn a_new_plane_rebuilds_even_for_the_same_list() {
    let hulls: Arc<[ProjectionLocView]> = vec![wall_hull(1, WALL_STRAIGHT, 0)].into();
    let mut shapes = LocShapes::default();
    shapes.sync(&hulls, 1);
    assert!(!shapes.walls[0].upper);
    shapes.sync(&hulls, 0);
    assert!(shapes.walls[0].upper, "the bot moved down a plane");
}
