//! A synthetic Lumbridge courtyard for the viewport's tests: rolling
//! ground, the castle's curtain wall with its gate, a store, trees, Hans
//! and a cow, another player, ground items, an armed route and the
//! collision outline of the castle footprint. World tile `(3222, 3218)`,
//! the bot's, is scene tile `(54, 50)`.

use std::sync::Arc;

use api::snapshot::WorldTile;
use frontend_core::OpRef;

use super::book::{Book, Entry, LocBox};
use super::camera::Angles;
use super::draw::{draw_scene, SceneFrame};
use super::ground::Ground;
use super::input::tile_centre;
use super::input::{Pawn, PawnKind, SceneInput, Shot, Vitals};
use super::locs::{HullBox, LocRef, WallSeg};
use super::models::ModelSet;
use super::project::{Pt, TILE};
use super::svg::SvgBeam;
use crate::vector::radar::WorldSeg;

/// The world tile of scene tile `(0, 0)`.
pub const BASE: (i32, i32) = (3168, 3168);
/// The bot.
pub const HERE: WorldTile = WorldTile {
    x: 3222,
    z: 3218,
    level: 0,
};
/// The camera the golden frame looks through.
pub const ANGLES: Angles = Angles {
    yaw: 1700,
    pitch: 200,
};

fn heights() -> Arc<[i32]> {
    let corner = |x: usize, z: usize| {
        let rolling = (x as f32 * 0.35).sin() * 30.0 + (z as f32 * 0.27).cos() * 25.0;
        let courtyard = (38..=62).contains(&x) && (46..=66).contains(&z);
        if courtyard {
            -64
        } else {
            rolling as i32
        }
    };
    (0..105 * 105)
        .map(|i| corner(i / 105, i % 105))
        .collect::<Vec<_>>()
        .into()
}

fn tile(x: i32, z: i32) -> (f32, f32) {
    (x as f32 * TILE, z as f32 * TILE)
}

fn wall(from: (i32, i32), to: (i32, i32), height: f32) -> WallSeg {
    WallSeg {
        from: tile(from.0, from.1),
        to: tile(to.0, to.1),
        height,
        upper: false,
    }
}

/// The castle's curtain wall (tiles 38-52 by 52-66, a gate gap in the
/// east side) and its keep.
fn walls() -> Vec<WallSeg> {
    let mut walls = Vec::new();
    for x in 38..52 {
        walls.push(wall((x, 52), (x + 1, 52), 420.0));
        walls.push(wall((x, 66), (x + 1, 66), 420.0));
    }
    for z in 52..66 {
        walls.push(wall((38, z), (38, z + 1), 420.0));
        if !(57..=60).contains(&z) {
            walls.push(wall((52, z), (52, z + 1), 420.0));
        }
    }
    walls
}

fn hulls() -> Vec<HullBox> {
    let hull = |x: f32, z: f32, half: f32, height: f32| HullBox {
        x: x * TILE,
        z: z * TILE,
        half_x: half * TILE,
        half_z: half * TILE,
        height,
        upper: false,
        blocks: true,
        loc: LocRef {
            id: 0,
            shape: 10,
            angle: 0,
        },
    };
    vec![
        hull(45.0, 59.0, 3.0, 620.0),
        hull(58.0, 56.0, 2.0, 360.0),
        hull(60.5, 47.5, 0.5, 300.0),
        hull(49.5, 46.5, 0.5, 280.0),
        hull(63.5, 52.5, 0.5, 300.0),
        hull(30.5, 70.5, 0.5, 300.0),
    ]
}

fn pawns() -> Vec<Pawn> {
    let pawn = |kind, index, x: f32, z: f32, yaw| Pawn {
        kind,
        index,
        npc_type: (kind == PawnKind::Npc).then_some(index),
        x: x * TILE + TILE / 2.0,
        z: z * TILE + TILE / 2.0,
        yaw,
        size: 1,
    };
    vec![
        pawn(PawnKind::Npc, 1, 49.0, 53.0, 1536),
        pawn(PawnKind::Npc, 2, 58.0, 62.0, 512),
        pawn(PawnKind::Player, 7, 56.0, 49.0, 0),
    ]
}

/// The castle footprint as the nav collision outline gives it, in world
/// tile corners.
pub fn outlines() -> Vec<WorldSeg> {
    let (x0, z0) = (BASE.0 as f32 + 38.0, BASE.1 as f32 + 52.0);
    let (x1, z1) = (BASE.0 as f32 + 52.0, BASE.1 as f32 + 66.0);
    let seg = |x0, z0, x1, z1| WorldSeg { x0, z0, x1, z1 };
    vec![
        seg(x0, z0, x1, z0),
        seg(x1, z0, x1, z1),
        seg(x1, z1, x0, z1),
        seg(x0, z1, x0, z0),
    ]
}

/// The route the bot has armed: west to the gate, then in.
pub fn route() -> Vec<WorldTile> {
    (0..=6)
        .map(|k| WorldTile {
            x: HERE.x - k,
            z: HERE.z,
            level: 0,
        })
        .collect()
}

/// A ready scene around the bot.
pub fn lumbridge() -> SceneInput {
    let mut input = SceneInput {
        ready: true,
        level: 0,
        base: BASE,
        heights: heights(),
        here: Some(HERE),
        here_yaw: 1024,
        name: "ada".to_owned(),
        pawns: pawns(),
        items: vec![(
            (HERE.x - BASE.0) as f32 * TILE + 64.0 + 2.0 * TILE,
            (HERE.z - BASE.1) as f32 * TILE + 64.0 - TILE,
        )],
        shots: vec![Shot {
            from: (49.0 * TILE, 53.0 * TILE),
            to: (54.0 * TILE, 50.0 * TILE),
            progress: 0.5,
        }],
        camera: ANGLES,
        vitals: Vitals {
            hitpoints: Some((10, 10)),
            run: Some(92),
        },
        ..SceneInput::default()
    };
    input.shapes.walls = walls();
    input.shapes.hulls = hulls();
    input.book = book();
    input
}

fn entry(target: OpRef, name: &str, ops: &[&str], (x, z): (i32, i32)) -> Entry {
    Entry {
        target,
        name: name.to_owned(),
        ops: ops
            .iter()
            .enumerate()
            .map(|(slot, op)| (slot as u8 + 1, (*op).to_owned()))
            .collect(),
        tile: WorldTile {
            x: BASE.0 + x,
            z: BASE.1 + z,
            level: 0,
        },
        note: None,
    }
}

/// Hans and the cow, another player standing on the bones, and a gate west
/// of the bot.
fn book() -> Book {
    let (hans, cow) = (npc(1), npc(2));
    let bones = OpRef::GroundItem {
        id: 526,
        x: BASE.0 + 56,
        z: BASE.1 + 49,
    };
    let gate = OpRef::Loc {
        typecode: 77,
        x: BASE.0 + 50,
        z: BASE.1 + 49,
    };
    Book {
        entries: vec![
            entry(hans, "Hans", &["Talk-to", "Attack"], (49, 53)),
            entry(cow, "Cow", &["Attack"], (58, 62)),
            entry(OpRef::Player { index: 7 }, "Ada", &["Follow"], (56, 49)),
            entry(bones, "Bones", &["Take"], (56, 49)),
            entry(gate, "Gate", &["Open"], (50, 49)),
        ],
        locs: vec![LocBox {
            target: gate,
            x: 50.0 * TILE,
            z: 49.0 * TILE,
            width: TILE,
            length: TILE,
            height: 160.0,
        }],
        items: vec![bones],
    }
}

/// The NPC of slot `index` (its type is its index in the fixture).
pub fn npc(index: i32) -> OpRef {
    OpRef::Npc {
        index,
        type_id: Some(index),
    }
}

/// The Lumbridge frame as strokes over a `dots` grid, within `budget` bytes
/// of path data; `xray` keeps what a wall covers as hidden strokes.
pub fn strokes(dots: (usize, usize), xray: bool, budget: usize) -> SvgBeam {
    let input = lumbridge();
    let (outlines, route) = (outlines(), route());
    let ground = Ground::of(&input.heights, &input.heights_above, &input.link_below);
    let (x, z) = tile_centre(BASE, HERE.x, HERE.z);
    let models = ModelSet::default();
    let frame = SceneFrame {
        input: &input,
        outlines: &outlines,
        route: &route,
        focus: Pt::new(x, ground.height(x, z), z),
        angles: ANGLES,
        zoom: 1.0,
        dots,
        models: &models,
        look: None,
    };
    let mut beam = SvgBeam::new(dots, xray, budget);
    draw_scene(&frame, &mut beam);
    beam
}
