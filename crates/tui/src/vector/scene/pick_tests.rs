//! The pick list's order, its minimum hit size and the ground ray.

use std::sync::Arc;

use frontend_core::OpRef;

use super::super::ground::Ground;
use super::super::project::{orbit_eye, Projector, Pt, TILE};
use super::{Outline, PickList, Shape};

const DOTS: (usize, usize) = (128, 96);

fn npc(index: i32) -> OpRef {
    OpRef::Npc {
        index,
        type_id: Some(1),
    }
}

fn player(index: i32) -> OpRef {
    OpRef::Player { index }
}

fn item(id: i32) -> OpRef {
    OpRef::GroundItem { id, x: 1, z: 1 }
}

fn loc(typecode: i32) -> OpRef {
    OpRef::Loc {
        typecode,
        x: 1,
        z: 1,
    }
}

fn shape(target: OpRef, depth: f32, at: (f32, f32)) -> Shape {
    Shape {
        target,
        depth,
        at,
        outline: Outline::Rect {
            x0: 20.0,
            y0: 20.0,
            x1: 60.0,
            y1: 60.0,
        },
    }
}

fn list(shapes: Vec<Shape>) -> PickList {
    PickList { shapes, eye: None }
}

const CELL: (u16, u16) = (20, 10);

#[test]
fn hits_are_ordered_npc_player_ground_item_loc() {
    let list = list(vec![
        shape(loc(1), 100.0, (0.0, 0.0)),
        shape(item(2), 90.0, (0.0, 0.0)),
        shape(player(3), 80.0, (0.0, 0.0)),
        shape(npc(4), 70.0, (0.0, 0.0)),
    ]);
    assert_eq!(
        list.entities_at(CELL.0, CELL.1),
        vec![npc(4), player(3), item(2), loc(1)],
        "kind outranks depth: a loc nearer the camera than an NPC still ranks after it"
    );
}

#[test]
fn within_a_kind_the_nearer_one_wins_and_equal_depth_keeps_drawn_order() {
    let list = list(vec![
        shape(npc(1), 500.0, (0.0, 0.0)),
        shape(npc(2), 300.0, (0.0, 0.0)),
        shape(npc(3), 300.0, (0.0, 0.0)),
        shape(npc(4), 400.0, (0.0, 0.0)),
    ]);
    assert_eq!(
        list.entities_at(CELL.0, CELL.1),
        vec![npc(2), npc(3), npc(4), npc(1)]
    );
}

#[test]
fn only_shapes_under_the_cell_centre_are_hit() {
    let list = list(vec![shape(npc(1), 1.0, (0.0, 0.0))]);
    assert_eq!(list.entities_at(CELL.0, CELL.1), vec![npc(1)]);
    assert!(list.entities_at(5, 10).is_empty(), "left of the box");
    assert!(list.entities_at(20, 2).is_empty(), "above the box");
    assert!(list.entities_at(20, 20).is_empty(), "below the box");
}

#[test]
fn a_shape_a_dot_wide_can_still_be_pointed_at() {
    let tiny = Shape {
        target: npc(1),
        depth: 1.0,
        at: (0.0, 0.0),
        outline: Outline::Rect {
            x0: 40.0,
            y0: 40.0,
            x1: 40.5,
            y1: 40.5,
        },
    };
    let list = list(vec![tiny]);
    assert_eq!(list.entities_at(20, 10), vec![npc(1)], "the cell it is in");
    assert_eq!(
        list.entities_at(19, 10),
        vec![npc(1)],
        "and the one beside it"
    );
    assert!(list.entities_at(22, 10).is_empty());
    assert!(list.entities_at(20, 14).is_empty());
}

#[test]
fn a_ground_item_diamond_misses_the_corners_of_its_box() {
    let diamond = Shape {
        target: item(1),
        depth: 1.0,
        at: (0.0, 0.0),
        outline: Outline::Diamond {
            cx: 41.0,
            cy: 42.0,
            rx: 12.0,
            ry: 12.0,
        },
    };
    let list = list(vec![diamond]);
    assert_eq!(list.entities_at(20, 10), vec![item(1)]);
    assert!(
        list.entities_at(25, 12).is_empty(),
        "(51, 50) is inside the box and outside the diamond"
    );
}

#[test]
fn stepping_goes_nearest_the_player_first_and_ties_go_by_kind_then_drawn_order() {
    let list = list(vec![
        shape(loc(1), 1.0, (300.0, 0.0)),
        shape(item(2), 1.0, (100.0, 0.0)),
        shape(player(3), 1.0, (100.0, 0.0)),
        shape(npc(4), 1.0, (-100.0, 0.0)),
        shape(npc(5), 1.0, (50.0, 0.0)),
    ]);
    assert_eq!(
        list.nearest_first((0.0, 0.0)),
        vec![npc(5), npc(4), player(3), item(2), loc(1)],
        "npc 4 and the player and the item are 100 away: NPC, player, item"
    );
}

fn flat() -> Arc<[i32]> {
    vec![0; 105 * 105].into()
}

fn camera(pitch: i32, yaw: i32) -> (PickList, Projector) {
    let target = Pt::new(52.0 * TILE, 0.0, 52.0 * TILE);
    let eye = orbit_eye(target.up(50.0), yaw, pitch, 1.0);
    let proj = Projector::new(eye, yaw, pitch, DOTS.0 as f32 / DOTS.1 as f32);
    let mut picks = PickList::default();
    picks.begin(proj, DOTS);
    (picks, proj)
}

fn cell_centre_ndc(col: u16, row: u16) -> (f32, f32) {
    let (w, h) = (DOTS.0 as f32 - 1.0, DOTS.1 as f32 - 1.0);
    let scale = w.min(h) * 0.5;
    (
        (f32::from(col) * 2.0 + 1.0 - w * 0.5) / scale,
        (h * 0.5 - (f32::from(row) * 4.0 + 2.0)) / scale,
    )
}

#[test]
fn a_ray_over_flat_ground_lands_where_the_cell_projects_from() {
    let (heights, none): (Arc<[i32]>, Arc<[i32]>) = (flat(), Arc::from(Vec::new()));
    let links: Arc<[u8]> = Arc::from(Vec::new());
    let ground = Ground::of(&heights, &none, &links);
    for yaw in [0, 700, 1500] {
        let (picks, proj) = camera(200, yaw);
        for (col, row) in [(32, 12), (20, 18), (45, 22), (10, 20), (60, 23)] {
            let (x, z) = picks
                .ground_at(col, row, ground)
                .unwrap_or_else(|| panic!("yaw {yaw}: cell {col},{row} sees the ground"));
            let back = proj.project(Pt::new(x, 0.0, z)).expect("in front");
            let want = cell_centre_ndc(col, row);
            assert!(
                (back.x - want.0).abs() < 0.01 && (back.y - want.1).abs() < 0.01,
                "yaw {yaw} cell {col},{row}: {back:?} vs {want:?}"
            );
        }
    }
}

#[test]
fn a_ray_above_the_horizon_hits_no_ground() {
    let (heights, none): (Arc<[i32]>, Arc<[i32]>) = (flat(), Arc::from(Vec::new()));
    let links: Arc<[u8]> = Arc::from(Vec::new());
    let ground = Ground::of(&heights, &none, &links);
    let (picks, _) = camera(0, 0);
    assert_eq!(picks.ground_at(32, 0, ground), None, "sky");
    assert!(picks.ground_at(32, 23, ground).is_some(), "the floor below");
}

#[test]
fn a_ray_stops_on_a_hill_before_the_flat_ground_behind_it() {
    let (flat_heights, none): (Arc<[i32]>, Arc<[i32]>) = (flat(), Arc::from(Vec::new()));
    let links: Arc<[u8]> = Arc::from(Vec::new());
    let (picks, proj) = camera(250, 512);
    let (col, row) = (32, 8);
    let flat_hit = picks
        .ground_at(col, row, Ground::of(&flat_heights, &none, &links))
        .expect("flat ground");
    let ridge = (flat_hit.0 / TILE) as usize + 1;
    let mut hill: Vec<i32> = vec![0; 105 * 105];
    for x in ridge..ridge + 2 {
        for z in 0..105 {
            hill[x * 105 + z] = -400;
        }
    }
    let hill: Arc<[i32]> = hill.into();
    let hill_ground = Ground::of(&hill, &none, &links);
    let hill_hit = picks.ground_at(col, row, hill_ground).expect("the hill");
    let eye = proj.ray(0.0, 0.0).0;
    let away = |p: (f32, f32)| (p.0 - eye.x).hypot(p.1 - eye.z);
    assert!(
        away(hill_hit) < away(flat_hit) - TILE * 0.5,
        "the ridge is met first: {hill_hit:?} against {flat_hit:?}"
    );
    let (ndc_x, ndc_y) = cell_centre_ndc(col, row);
    let (origin, dir) = proj.ray(ndc_x, ndc_y);
    let along = (hill_hit.0 - origin.x) / dir.0;
    let ray_y = origin.y + dir.1 * along;
    let surface = hill_ground.height(hill_hit.0, hill_hit.1);
    assert!(
        (ray_y - surface).abs() < 8.0,
        "the hit is on the surface: ray at {ray_y}, ground {surface}"
    );
}

#[test]
fn stepping_skips_what_is_drawn_off_the_scope() {
    let mut picks = PickList::default();
    let (_, proj) = camera(200, 0);
    picks.begin(proj, DOTS);
    let at = |x0: f32| Outline::Rect {
        x0,
        y0: 20.0,
        x1: x0 + 10.0,
        y1: 30.0,
    };
    for (target, outline) in [(npc(1), at(20.0)), (npc(2), at(500.0)), (npc(3), at(-80.0))] {
        picks.shapes.push(Shape {
            target,
            depth: 1.0,
            at: (0.0, 0.0),
            outline,
        });
    }
    assert_eq!(picks.nearest_first((0.0, 0.0)), vec![npc(1)]);
}
