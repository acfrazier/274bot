//! Tests of [`super`].

use super::super::camera::Angles;
use super::super::draw::{draw_scene_with, SceneFrame};
use super::super::fixture::{self, BASE, HERE};
use super::super::ground::Ground;
use super::super::input::{tile_centre, Pawn, PawnKind};
use super::*;
use crate::vector::phosphor::Phosphor;
use crate::vector::test_meshes::{cube, quad, FakeSource};

const COLS: u16 = 64;
const ROWS: u16 = 26;

fn focus(input: &SceneInput) -> Pt {
    let ground = Ground::of(&input.heights, &input.heights_above, &input.link_below);
    let (x, z) = tile_centre(BASE, HERE.x, HERE.z);
    Pt::new(x, ground.height(x, z), z)
}

/// The bare ground and the bot, with `pawns` as the only actors.
fn bare(pawns: Vec<Pawn>) -> SceneInput {
    let mut input = fixture::lumbridge();
    input.shapes = Default::default();
    input.items.clear();
    input.shots.clear();
    input.pawns = pawns;
    input
}

fn npc(index: usize, npc_type: Option<usize>, x: f32, z: f32) -> Pawn {
    Pawn {
        kind: PawnKind::Npc,
        index,
        npc_type,
        x,
        z,
        yaw: 0,
        size: 1,
    }
}

fn lit(phosphor: &Phosphor) -> usize {
    phosphor.intensity().iter().filter(|&&i| i > 0.0).count()
}

fn draw(input: &SceneInput, models: &ModelSet, angles: Angles) -> Phosphor {
    let mut phosphor = Phosphor::new();
    phosphor.resize(COLS, ROWS);
    let frame = SceneFrame {
        input,
        outlines: &[],
        route: &[],
        focus: focus(input),
        angles,
        zoom: 1.0,
        dots: (phosphor.dot_width(), phosphor.dot_height()),
        models,
        look: None,
    };
    draw_scene_with(&frame, &mut phosphor, &mut WireScratch::default());
    phosphor
}

fn placed(wire: Wireframe, at: &Pawn, yaw: i32) -> ModelSet {
    let mut set = ModelSet::default();
    set.npcs.push((
        0,
        Placed {
            wire: Arc::new(wire),
            x: at.x,
            z: at.z,
            yaw,
        },
    ));
    set
}

const FRONT: Angles = Angles { yaw: 0, pitch: 200 };

#[test]
fn a_model_faces_the_camera_by_its_own_winding_and_turns_with_its_yaw() {
    let (x, z) = tile_centre(BASE, HERE.x + 1, HERE.z + 4);
    let pawn = npc(0, Some(1), x, z);
    let input = bare(vec![pawn]);
    let empty = bare(Vec::new());
    let baseline = lit(&draw(&empty, &ModelSet::default(), FRONT));
    let facing = lit(&draw(&input, &placed(quad(600.0, 600.0), &pawn, 0), FRONT));
    let turned = lit(&draw(
        &input,
        &placed(quad(600.0, 600.0), &pawn, 1024),
        FRONT,
    ));
    assert!(
        facing > baseline + 20,
        "the face towards the camera draws: {facing} vs {baseline}"
    );
    assert_eq!(
        turned, baseline,
        "a half turn shows its back: only the stand-in's absence"
    );
}

#[test]
fn a_cube_draws_its_visible_creases_and_hides_the_far_ones() {
    let (x, z) = tile_centre(BASE, HERE.x + 1, HERE.z + 4);
    let pawn = npc(0, Some(1), x, z);
    let input = bare(vec![pawn]);
    let baseline = lit(&draw(&bare(Vec::new()), &ModelSet::default(), FRONT));
    let near = draw(&input, &placed(cube(500.0), &pawn, 100), FRONT);
    assert!(lit(&near) > baseline + 40, "a cube is a real drawing");
    let wire = cube(500.0);
    let mut scratch = crate::vector::model::Scratch::default();
    let mut seen = 0;
    struct Count<'a>(&'a mut usize);
    impl crate::vector::phosphor::Beam for Count<'_> {
        fn segment(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32) {
            *self.0 += 1;
        }
        fn trace(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32) {}
        fn point(&mut self, _: f32, _: f32, _: f32) {}
    }
    crate::vector::model::draw_wireframe_in(&wire, &mut scratch, 0.5, 0.4, &mut Count(&mut seen));
    assert_eq!(
        seen, 9,
        "a generic view of a cube shows nine of its twelve edges"
    );
}

#[test]
fn a_model_too_small_on_screen_is_left_to_its_stand_in() {
    let (x, z) = tile_centre(BASE, HERE.x + 1, HERE.z + 4);
    let pawn = npc(0, Some(1), x, z);
    let input = bare(vec![pawn]);
    let tiny = lit(&draw(&input, &placed(cube(12.0), &pawn, 0), FRONT));
    let stand_in = lit(&draw(&input, &ModelSet::default(), FRONT));
    assert_eq!(
        tiny, stand_in,
        "under {MIN_MODEL_DOTS} dots tall the pawn is drawn instead"
    );
}

fn feed<'a>(cache: &'a mut WireCache, source: &'a FakeSource) -> ModelFeed<'a> {
    ModelFeed { cache, source }
}

#[test]
fn only_near_npcs_with_a_model_are_resolved_and_a_missing_model_is_skipped() {
    let tile = |dx: i32, dz: i32| tile_centre(BASE, HERE.x + dx, HERE.z + dz);
    let near = tile(2, 0);
    let far = tile(30, 0);
    let pawns = vec![
        npc(0, Some(1), near.0, near.1),
        npc(1, Some(2), near.0, near.1 + 200.0),
        npc(2, Some(1), far.0, far.1),
        npc(3, None, near.0, near.1 + 400.0),
        npc(4, Some(9), near.0 + 200.0, near.1),
    ];
    let input = bare(pawns);
    let mut source = FakeSource::new(300.0);
    source.npcs = vec![(1, 10), (2, 11), (9, 99)];
    source.missing = vec![99];
    let mut cache = WireCache::default();
    let mut set = ModelSet::default();
    set.resolve(
        &input,
        focus(&input),
        &mut feed(&mut cache, &source),
        Instant::now(),
    );
    assert!(set.npc(0).is_some(), "near, has a model");
    assert!(
        set.npc(1).is_some(),
        "a second model is within the allowance"
    );
    assert!(set.npc(2).is_none(), "30 tiles away is not near");
    assert!(set.npc(3).is_none(), "no config type");
    assert!(set.npc(4).is_none(), "its model is missing: the pawn stays");
    assert!(Arc::ptr_eq(
        &set.npc(0).expect("0").wire,
        &cache.get(&[10], Instant::now(), |_| None).expect("cached")
    ));
}

#[test]
fn the_nearest_npcs_win_when_there_are_more_than_the_cap() {
    let pawns: Vec<Pawn> = (0..30)
        .map(|k| {
            let (x, z) = tile_centre(
                BASE,
                HERE.x + 1 + (k % 10) as i32,
                HERE.z + (k / 10) as i32 * 2,
            );
            npc(k, Some(1), x, z)
        })
        .collect();
    let input = bare(pawns);
    let mut source = FakeSource::new(300.0);
    source.npcs = vec![(1, 10)];
    let mut cache = WireCache::default();
    let mut set = ModelSet::default();
    set.resolve(
        &input,
        focus(&input),
        &mut feed(&mut cache, &source),
        Instant::now(),
    );
    assert_eq!(set.npcs.len(), MAX_NPC_MODELS);
    let farthest_kept = set.npcs.iter().map(|(i, _)| *i).max().expect("some");
    assert!(farthest_kept < 30);
    assert!(
        set.npcs.windows(2).all(|pair| pair[0].0 < pair[1].0),
        "sorted for lookup"
    );
}

#[test]
fn scenery_models_come_from_the_loc_type_and_shape_and_skip_the_plane_above() {
    let mut input = bare(Vec::new());
    let (x, z) = tile_centre(BASE, HERE.x + 3, HERE.z + 1);
    let hull = |upper: bool, id: i32, shape: i32, angle: i32| super::super::locs::HullBox {
        x,
        z,
        half_x: 64.0,
        half_z: 64.0,
        height: 400.0,
        upper,
        blocks: true,
        loc: super::super::locs::LocRef { id, shape, angle },
    };
    input.shapes.hulls = vec![
        hull(false, 5, 10, 3),
        hull(true, 5, 10, 0),
        hull(false, 6, 10, 0),
    ];
    let mut source = FakeSource::new(300.0);
    source.locs = vec![(5, 10, 20)];
    let mut cache = WireCache::default();
    let mut set = ModelSet::default();
    set.resolve(
        &input,
        focus(&input),
        &mut feed(&mut cache, &source),
        Instant::now(),
    );
    let first = set.loc(0).expect("a near loc with a model");
    assert_eq!(first.yaw, 3 * 512, "a quarter turn is 512 client units");
    assert!(
        set.loc(1).is_none(),
        "the plane above is not drawn from models"
    );
    assert!(set.loc(2).is_none(), "a type with no model for the shape");
}

#[test]
fn a_frame_builds_only_its_allowance_of_models() {
    let tile = |dx: i32| tile_centre(BASE, HERE.x + dx, HERE.z);
    let pawns: Vec<Pawn> = (0..6)
        .map(|k| {
            let (x, z) = tile(1 + k as i32);
            npc(k, Some(k), x, z)
        })
        .collect();
    let input = bare(pawns);
    let mut source = FakeSource::new(300.0);
    source.npcs = (0..6).map(|k| (k, 100 + k as i32)).collect();
    let mut cache = WireCache::default();
    let mut set = ModelSet::default();
    set.resolve(
        &input,
        focus(&input),
        &mut feed(&mut cache, &source),
        Instant::now(),
    );
    assert_eq!(
        set.npcs.len(),
        usize::from(crate::vector::wire_cache::LOADS_PER_FRAME)
    );
    set.resolve(
        &input,
        focus(&input),
        &mut feed(&mut cache, &source),
        Instant::now(),
    );
    assert_eq!(
        set.npcs.len(),
        4,
        "the next frame builds two more and reuses two"
    );
}
