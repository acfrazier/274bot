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

#[test]
fn a_wall_hull_without_its_view_is_a_slab_along_its_long_side() {
    let hull = ProjectionLocView {
        half_width: 64,
        half_length: 16,
        ..ProjectionLocView::default()
    };
    let seg = slab(&hull, (192.0, 192.0), 200.0);
    assert_eq!((seg.from, seg.to), ((128.0, 192.0), (256.0, 192.0)));
}
