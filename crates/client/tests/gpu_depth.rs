//! GPU vs CPU overlap probes: a bank booth flush against a bank wall (the
//! live Varrock layout) and a wall decoration against its wall. The GPU
//! draws the CPU painter's captured order, so the overlaps must resolve
//! as the CPU raster resolves them.
//!
//! The previous synthetic (real 2212 one full tile in front of real 1270)
//! showed 0 booth pixels — depth works across a gap. This binary checks
//! the coincident-face case the live scene actually has.
//!
//! `cargo test -p client --test gpu_depth -- --nocapture`
//!
//! The camera-sweep capture that only prints counts is an explicit,
//! ignored diagnostic:
//! `cargo test -p client --test gpu_depth -- --ignored --nocapture sharelight_wall_run_cpu_vs_gpu_diagnostic`

use std::path::Path;

use client::config::{Cache, CornerHeights};
use client::core::build::{DecorGeometry, Placement, SceneryFootprint};
use client::core::World;
use client::dash3d::{GroundStamp, LocAngle, LocShape, Model, SceneModel, TerrainOverlayShape};
use client::graphics::{Pix2D, Pix3D, Pix3DDraw, PixMap};
use client::io::JagFile;
use client::render::backend::GpuBackend;
use client::render::world::{SceneEye, SceneMesh};
use client::render::RenderWorld;
use client::unpack::version_hash;

const SHADE: i32 = 200 * 128 + 100;
/// Saturated red / green so a read-back can count them without a palette.
const BOOTH_RED: i32 = (7 << 7) | 100;
const WALL_GREEN: i32 = (21 << 10) | (7 << 7) | 100;

const WALL_MODEL: i32 = 2212; // loc 1602
const BOOTH_MODEL: i32 = 1270; // loc 2213
const SCENE_W: usize = 512;
const SCENE_H: usize = 334;

fn cache_dir() -> Option<String> {
    let _home = std::env::var("HOME").ok()?;
    let cache = client::cache_dir().display().to_string();
    Path::new(&cache)
        .join("versionlist")
        .is_file()
        .then_some(cache)
}

fn load_snapshot_models(pack: &str) -> Option<()> {
    let home = std::env::var("HOME").ok()?;
    let versionlist = std::fs::read(format!("{pack}/versionlist")).ok()?;
    let version = version_hash(&versionlist);
    let models_bin = format!("{home}/.274bot/unpack/{version}/models.bin");
    let bytes = std::fs::read(&models_bin).ok()?;
    let mut pos = 0usize;
    while pos + 8 <= bytes.len() {
        let id = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?) as i32;
        let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        pos += 8;
        Model::unpack(id, Some(&bytes[pos..pos + len]));
        pos += len;
    }
    Some(())
}

fn game_distance_table() -> [i32; 9] {
    let mut distance = [0i32; 9];
    for (x, slot) in distance.iter_mut().enumerate() {
        let angle = x as i32 * 32 + 128 + 15;
        let offset = angle * 3 + 600;
        let sin = Pix3D::sin_table()[angle as usize];
        *slot = (offset * sin) >> 16;
    }
    distance
}

fn flat_world(max_tile: i32) -> World {
    let max_level: i32 = 1;
    let groundh =
        vec![vec![vec![2000i32; max_tile as usize + 1]; max_tile as usize + 1]; max_level as usize];
    let mut world = World::new(groundh, max_tile, max_level, max_tile);
    world.fill_base_level(0);
    for x in 0..max_tile {
        for z in 0..max_tile {
            world.set_ground(
                0,
                x,
                z,
                GroundStamp {
                    shape: TerrainOverlayShape::PLAIN,
                    rotation: 0,
                    texture: -1,
                    height_sw: 0,
                    height_se: 0,
                    height_ne: 0,
                    height_nw: 0,
                    colour_sw: SHADE,
                    colour_se: SHADE,
                    colour_ne: SHADE,
                    colour_nw: SHADE,
                    colour2_sw: SHADE,
                    colour2_se: SHADE,
                    colour2_ne: SHADE,
                    colour2_nw: SHADE,
                    overlay: 0,
                    underlay: 0,
                },
            );
        }
    }
    world
}

fn prep_model(id: i32, angle: i32) -> Model {
    let mut model = Model::load(id).unwrap_or_else(|| panic!("model {id} missing from snapshot"));
    for _ in 0..angle {
        model.rotate90();
    }
    model.calculate_normals(64, 768, -50, -10, -50, true);
    model
}

fn bounds(model: &Model) -> (i32, i32, i32, i32, i32, i32) {
    let xs = model
        .point_x
        .as_ref()
        .expect("loaded model has vertex x positions");
    let ys = model
        .point_y
        .as_ref()
        .expect("loaded model has vertex y positions");
    let zs = model
        .point_z
        .as_ref()
        .expect("loaded model has vertex z positions");
    const NON_EMPTY: &str = "loaded model has at least one vertex";
    (
        *xs.iter().min().expect(NON_EMPTY),
        *xs.iter().max().expect(NON_EMPTY),
        *ys.iter().min().expect(NON_EMPTY),
        *ys.iter().max().expect(NON_EMPTY),
        *zs.iter().min().expect(NON_EMPTY),
        *zs.iter().max().expect(NON_EMPTY),
    )
}

fn paint_flat(model: &mut Model, shade: i32) {
    let n = model.num_faces as usize;
    if let Some(rt) = model.face_render_type.as_mut() {
        for t in rt.iter_mut() {
            if *t != -1 {
                *t = 1;
            }
        }
    } else {
        model.face_render_type = Some(vec![1; n]);
    }
    model.face_colour_a = Some(vec![shade; n]);
    model.face_colour_b = Some(vec![shade; n]);
    model.face_colour_c = Some(vec![shade; n]);
    model.face_alpha = None;
}

fn dump_model(tag: &str, model: &Model) {
    let (xmin, xmax, ymin, ymax, zmin, zmax) = bounds(model);
    eprintln!(
        "{tag}: points={} faces={} x=[{xmin},{xmax}] y=[{ymin},{ymax}] z=[{zmin},{zmax}]",
        model.num_points, model.num_faces
    );
    if let Some(fp) = model.face_priority.as_ref() {
        let mut hist = [0u32; 12];
        for &p in fp {
            if (0..12).contains(&p) {
                hist[p as usize] += 1;
            }
        }
        eprintln!(
            "{tag} face_priority hist={hist:?} model.priority={}",
            model.priority
        );
    } else {
        eprintln!("{tag} face_priority=none model.priority={}", model.priority);
    }
    let hidden = model
        .face_render_type
        .as_ref()
        .map(|rt| rt.iter().filter(|&&t| t == -1).count())
        .unwrap_or(0);
    let trans = model
        .face_alpha
        .as_ref()
        .map(|a| a.iter().filter(|&&t| t != 0).count())
        .unwrap_or(0);
    eprintln!("{tag} hidden={hidden} translucent_faces={trans}");
}

fn save_ppm(pixels: &[i32], path: &str) {
    let mut ppm = format!("P6\n{SCENE_W} {SCENE_H}\n255\n").into_bytes();
    for &p in pixels {
        ppm.push(((p >> 16) & 0xff) as u8);
        ppm.push(((p >> 8) & 0xff) as u8);
        ppm.push((p & 0xff) as u8);
    }
    std::fs::write(path, ppm).expect("diagnostic PPM path is writable");
    eprintln!("wrote {path}");
}

fn count_rgb(scene: &[i32]) -> (usize, usize, usize) {
    let mut red = 0usize;
    let mut green = 0usize;
    let mut other = 0usize;
    for &rgb in scene {
        let r = (rgb >> 16) & 0xff;
        let g = (rgb >> 8) & 0xff;
        let b = rgb & 0xff;
        // Shader gamma 0.6 turns sat-green into ~#b7fdb8 (r stays high);
        // classify by channel dominance, not a tight max-channel cap.
        if g > r + 20 && g > b + 20 && g > 180 {
            green += 1;
        } else if r > g + 20 && r > b + 20 && r > 140 {
            red += 1;
        } else if rgb != 0 {
            other += 1;
        }
    }
    (red, green, other)
}

fn dump_wall_planes(model: &Model) {
    let xs = model
        .point_x
        .as_ref()
        .expect("loaded model has vertex x positions");
    let ys = model
        .point_y
        .as_ref()
        .expect("loaded model has vertex y positions");
    let zs = model
        .point_z
        .as_ref()
        .expect("loaded model has vertex z positions");
    let a = model
        .face_vertex_a
        .as_ref()
        .expect("loaded model has face vertex a");
    let b = model
        .face_vertex_b
        .as_ref()
        .expect("loaded model has face vertex b");
    let c = model
        .face_vertex_c
        .as_ref()
        .expect("loaded model has face vertex c");
    let fp = model.face_priority.as_ref();
    let xmin = *xs
        .iter()
        .min()
        .expect("loaded model has at least one vertex");
    let xmax = *xs
        .iter()
        .max()
        .expect("loaded model has at least one vertex");
    let mut west_w = 0u32;
    let mut west_e = 0u32;
    let mut east_w = 0u32;
    let mut east_e = 0u32;
    let mut other = 0u32;
    for f in 0..model.num_faces as usize {
        let ia = a[f] as usize;
        let ib = b[f] as usize;
        let ic = c[f] as usize;
        let prio = fp.and_then(|p| p.get(f)).copied().unwrap_or(-1);
        let rt = model
            .face_render_type
            .as_ref()
            .and_then(|r| r.get(f))
            .copied()
            .unwrap_or(0);
        let tex = model
            .face_colour
            .as_ref()
            .and_then(|c| c.get(f))
            .copied()
            .unwrap_or(-1);
        // Model-space x-normal: (b-a) × (c-a). Positive nx faces +x (east).
        let _abx = xs[ib] - xs[ia];
        let aby = ys[ib] - ys[ia];
        let abz = zs[ib] - zs[ia];
        let _acx = xs[ic] - xs[ia];
        let acy = ys[ic] - ys[ia];
        let acz = zs[ic] - zs[ia];
        let nx = aby * acz - abz * acy;
        let fx = [xs[ia], xs[ib], xs[ic]];
        let faces_east = nx > 0;
        if fx.iter().all(|&x| x == xmin) {
            if faces_east {
                west_e += 1;
            } else {
                west_w += 1;
            }
            eprintln!(
                "  west-plane f{f} prio={prio} rt={rt} tex={tex} nx={nx} faces={}",
                if faces_east { "east" } else { "west" }
            );
        } else if fx.iter().all(|&x| x == xmax) {
            if faces_east {
                east_e += 1;
            } else {
                east_w += 1;
            }
            eprintln!(
                "  east-plane f{f} prio={prio} nx={nx} faces={}",
                if faces_east { "east" } else { "west" }
            );
        } else {
            other += 1;
        }
    }
    eprintln!(
        "wall planes: west-facing-west={west_w} west-facing-east={west_e} east-facing-west={east_w} east-facing-east={east_e} other={other}"
    );
    // Centroid-x of every face, bucketed, so we can see whether prio-11
    // timber sits in front of prio-3 plaster.
    for f in 0..model.num_faces as usize {
        let ia = a[f] as usize;
        let ib = b[f] as usize;
        let ic = c[f] as usize;
        let cx = (xs[ia] + xs[ib] + xs[ic]) / 3;
        let prio = fp.and_then(|p| p.get(f)).copied().unwrap_or(-1);
        if prio == 11 || (f < 6) {
            eprintln!("  centroid f{f} prio={prio} x={cx}");
        }
    }
    let mut prio11_x = Vec::new();
    let mut prio3_x = Vec::new();
    for f in 0..model.num_faces as usize {
        let ia = a[f] as usize;
        let ib = b[f] as usize;
        let ic = c[f] as usize;
        let cx = (xs[ia] + xs[ib] + xs[ic]) / 3;
        let prio = fp.and_then(|p| p.get(f)).copied().unwrap_or(-1);
        if prio == 11 {
            prio11_x.push(cx);
        } else if prio == 3 {
            prio3_x.push(cx);
        }
    }
    prio11_x.sort();
    prio3_x.sort();
    eprintln!("prio11 centroid-x={prio11_x:?}");
    eprintln!(
        "prio3 centroid-x min/max={:?}/{:?} n={}",
        prio3_x.first(),
        prio3_x.last(),
        prio3_x.len()
    );
}

fn shade_z_range(mesh: &SceneMesh, shade: i32) -> (f32, f32, usize) {
    let mut min_z = f32::MAX;
    let mut max_z = f32::MIN;
    let mut n = 0usize;
    for v in mesh.vertices() {
        if i32::from(v.shade()) != shade {
            continue;
        }
        n += 1;
        min_z = min_z.min(v.position()[2] as f32);
        max_z = max_z.max(v.position()[2] as f32);
    }
    (min_z, max_z, n)
}

fn scene_typecode(loc_id: i32) -> i32 {
    0x4000_0000i32 | (loc_id << 14)
}

struct Scene {
    world: World,
    rw: RenderWorld,
}

/// Camera placement passed to `capture_scene` / `render_all`.
#[derive(Clone, Copy)]
struct Eye {
    x: i32,
    y: i32,
    z: i32,
    yaw: i32,
    pitch: i32,
}

impl Eye {
    const fn new(x: i32, y: i32, z: i32, yaw: i32, pitch: i32) -> Self {
        Self {
            x,
            y,
            z,
            yaw,
            pitch,
        }
    }
}

/// West of the wall tile looking east, head-on at the plaster.
const HEAD_ON: Eye = Eye::new(192, 1950, 320, 1536, 128);

/// South of the same tile looking north.
const SOUTH_SAME: Eye = Eye::new(320, 1850, 192, 0, 160);

/// Captures `scene` from `eye` on plane 0 into `mesh`.
fn capture(scene: &mut Scene, pix: &mut Pix3DDraw, cache: &Cache, eye: Eye, mesh: &mut SceneMesh) {
    scene
        .rw
        .capture_scene(
            &mut scene.world,
            pix,
            cache,
            0,
            SceneEye {
                x: eye.x,
                y: eye.y,
                z: eye.z,
                max_level: 3,
                yaw: eye.yaw,
                pitch: eye.pitch,
            },
            mesh,
        )
        .expect("fixture scene captures within its render budget");
}

fn make_scene(booth_tile_x: i32, include_wall: bool, include_booth: bool) -> Scene {
    let wall_tile = 2i32;
    let z_tile = 2i32;
    let mut world = flat_world(6);
    if include_wall {
        world.set_wall(
            0,
            wall_tile,
            z_tile,
            4,
            0,
            &Placement {
                y: 2000,
                typecode: scene_typecode(1602),
                typecode2: 0,
                heights: CornerHeights {
                    sw: 2000,
                    se: 2000,
                    ne: 2000,
                    nw: 2000,
                },
            },
        );
    }
    if include_booth {
        assert!(world.add_scenery(
            0,
            booth_tile_x,
            z_tile,
            SceneryFootprint::SINGLE_TILE,
            &Placement {
                y: 2000,
                typecode: scene_typecode(2213),
                typecode2: (LocAngle::EAST << 6) + 10,
                heights: CornerHeights {
                    sw: 2000,
                    se: 2000,
                    ne: 2000,
                    nw: 2000,
                },
            },
        ));
    }
    let mut rw = RenderWorld::new();
    if include_wall {
        let mut wall = prep_model(WALL_MODEL, LocAngle::EAST);
        paint_flat(&mut wall, WALL_GREEN);
        rw.set_wall_model(
            &world,
            0,
            wall_tile,
            z_tile,
            Some(SceneModel::Model(wall.into())),
            None,
        )
        .expect("unscoped scene wall stays within its render budget");
    }
    if include_booth {
        let sprite_index = world.last_sprite_index().expect("booth sprite");
        let mut booth = prep_model(BOOTH_MODEL, LocAngle::EAST);
        paint_flat(&mut booth, BOOTH_RED);
        rw.set_sprite_model(&world, sprite_index, Some(SceneModel::Model(booth.into())))
            .expect("unscoped scene booth stays within its render budget");
    }
    rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
        .expect("visibility table fits the render budget");
    Scene { world, rw }
}

fn gpu_render(
    backend: &mut GpuBackend,
    scene: &mut Scene,
    eye: Eye,
    label: &str,
) -> (usize, usize, usize) {
    let mut pix = Pix3DDraw::default();
    pix.set_clipping(512, 334);
    let mut mesh = SceneMesh::default();
    capture(scene, &mut pix, &Cache::default(), eye, &mut mesh);
    let (wmin, wmax, wn) = shade_z_range(&mesh, WALL_GREEN);
    let (bmin, bmax, bn) = shade_z_range(&mesh, BOOTH_RED);
    eprintln!("{label} mesh wall verts={wn} z=[{wmin},{wmax}] booth verts={bn} z=[{bmin},{bmax}]");
    let pixels = backend.render_scene_for_test(&mesh, &pix);
    save_ppm(&pixels, &format!("/tmp/gpu_depth_{label}.ppm"));
    let counts = count_rgb(&pixels);
    eprintln!(
        "{label} pixels: booth_red={} wall_green={} other_nonzero={}",
        counts.0, counts.1, counts.2
    );
    counts
}

/// Flush placement (live bank): wall east-edge of tile 2, booth on tile 3.
/// Separated control: booth on tile 4 (one extra tile of air).
#[test]
fn flush_booth_occluded_by_wall() {
    Pix3D::init_colour_table(0.6);
    let Some(pack) = cache_dir() else {
        eprintln!("config jag missing; skip");
        return;
    };
    if load_snapshot_models(&pack).is_none() {
        eprintln!("274 snapshot models.bin missing; skip");
        return;
    }

    if let Ok(bytes) = std::fs::read(format!("{pack}/config")) {
        let cache = Cache::unpack(&JagFile::new(bytes));
        for id in [1602usize, 2213, 2214, 2215] {
            if id >= cache.locs.len() {
                continue;
            }
            let loc = cache.loc(id);
            eprintln!(
                "loc {id} name={:?} sharelight={} hillskew={} occlude={} models={:?} shapes={:?} ambient={} contrast={} wallwidth={} offset=({},{},{}) resize=({},{},{})",
                loc.name, loc.sharelight, loc.hillskew, loc.occlude, loc.model, loc.shape, loc.ambient, loc.contrast, loc.wallwidth,
                loc.offsetx, loc.offsety, loc.offsetz, loc.resizex, loc.resizey, loc.resizez
            );
        }
    }

    let wall = prep_model(WALL_MODEL, LocAngle::EAST);
    dump_model("wall", &wall);
    dump_wall_planes(&wall);
    let booth = prep_model(BOOTH_MODEL, LocAngle::EAST);
    dump_model("booth", &booth);
    let wall_origin_x = 2 * 128 + 64;
    let booth_origin_x = 3 * 128 + 64;
    let (_, wall_xmax, _, _, _, _) = bounds(&wall);
    let (booth_xmin, _, _, _, _, _) = bounds(&booth);
    eprintln!(
        "flush gap: wall_east={} booth_west={} gap={}",
        wall_origin_x + wall_xmax,
        booth_origin_x + booth_xmin,
        (booth_origin_x + booth_xmin) - (wall_origin_x + wall_xmax)
    );

    let Ok(mut backend) = GpuBackend::try_new() else {
        eprintln!("no adapter; skip GPU readback");
        return;
    };

    // Control: booth alone must actually paint red, otherwise the colour
    // threshold is lying.
    let mut booth_only = make_scene(3, false, true);
    let booth_ctrl = gpu_render(&mut backend, &mut booth_only, HEAD_ON, "booth_only");
    assert!(
        booth_ctrl.0 > 100,
        "booth-only control must draw red (got {} red px)",
        booth_ctrl.0
    );

    // Dead-on east-looking: the previous agent already showed a 128-unit
    // gap occludes. Confirm flush at the same camera.
    let mut sep = make_scene(4, true, true);
    let sep_c = gpu_render(&mut backend, &mut sep, HEAD_ON, "separated");
    let mut flush = make_scene(3, true, true);
    let flush_c = gpu_render(&mut backend, &mut flush, HEAD_ON, "flush_headon");
    eprintln!(
        "head-on RESULT separated red={} green={} | flush red={} green={}",
        sep_c.0, sep_c.1, flush_c.0, flush_c.1
    );

    // Live-like: stand southwest of the wall and sweep yaw. The live
    // poke-through is an angled view of the west plaster, not head-on.
    eprintln!("--- yaw sweep, camera (192,1880,192), flush ---");
    for yaw in [0, 256, 512, 768, 1024, 1280, 1536, 1792] {
        let mut s = make_scene(3, true, true);
        let c = gpu_render(
            &mut backend,
            &mut s,
            Eye::new(192, 1880, 192, yaw, 160),
            &format!("flush_yaw{yaw}"),
        );
        eprintln!("yaw {yaw}: red={} green={}", c.0, c.1);
    }

    // Interior poke-through = red pixels in the combined render that were
    // green in the wall-only render. Red that appears only around the
    // silhouette is "seeing around the edge", not the live plaster bug.
    for (tag, eye) in [
        ("headon", HEAD_ON),
        ("sw_edge", Eye::new(192, 1880, 192, 1536, 160)),
        ("front_south", Eye::new(128, 1850, 280, 1536, 180)),
        ("front_closer", Eye::new(80, 1800, 320, 1536, 200)),
        ("liveish", Eye::new(64, 1750, 240, 1600, 180)),
    ] {
        overlap_test(&mut backend, tag, eye);
    }
}

fn render_pixels(backend: &mut GpuBackend, scene: &mut Scene, eye: Eye) -> Vec<i32> {
    let mut pix = Pix3DDraw::default();
    pix.set_clipping(512, 334);
    let mut mesh = SceneMesh::default();
    capture(scene, &mut pix, &Cache::default(), eye, &mut mesh);
    backend.render_scene_for_test(&mesh, &pix)
}

fn is_green(rgb: i32) -> bool {
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    g > r + 20 && g > b + 20 && g > 180
}

fn is_red(rgb: i32) -> bool {
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    r > g + 20 && r > b + 20 && r > 140
}

fn overlap_test(backend: &mut GpuBackend, tag: &str, eye: Eye) {
    let mut wall_only = make_scene(3, true, false);
    let mut booth_only = make_scene(3, false, true);
    let mut both = make_scene(3, true, true);
    let wall = render_pixels(backend, &mut wall_only, eye);
    let booth = render_pixels(backend, &mut booth_only, eye);
    let comb = render_pixels(backend, &mut both, eye);
    save_ppm(&comb, &format!("/tmp/gpu_depth_overlap_{tag}.ppm"));
    let mut poke = 0usize;
    let mut around = 0usize;
    let mut wall_px = 0usize;
    let mut booth_px = 0usize;
    for i in 0..comb.len() {
        if is_green(wall[i]) {
            wall_px += 1;
        }
        if is_red(booth[i]) {
            booth_px += 1;
        }
        if is_red(comb[i]) {
            if is_green(wall[i]) {
                poke += 1;
            } else {
                around += 1;
            }
        }
    }
    eprintln!(
        "OVERLAP {tag} cam=({},{},{}) yaw={}: wall_px={wall_px} booth_px={booth_px} poke_through={poke} around_edge={around}",
        eye.x, eye.y, eye.z, eye.yaw
    );
}

fn wall_typecode2() -> i32 {
    (LocAngle::EAST << 6) + LocShape::WALL_STRAIGHT
}

fn booth_typecode2() -> i32 {
    (LocAngle::EAST << 6) + LocShape::CENTREPIECE_STRAIGHT
}

fn place_wall_run(world: &mut World, z_tiles: std::ops::RangeInclusive<i32>, booth: bool) {
    for z in z_tiles {
        world.set_wall(
            0,
            2,
            z,
            4,
            0,
            &Placement {
                y: 2000,
                typecode: scene_typecode(1602),
                typecode2: wall_typecode2(),
                heights: CornerHeights {
                    sw: 2000,
                    se: 2000,
                    ne: 2000,
                    nw: 2000,
                },
            },
        );
    }
    if booth {
        assert!(world.add_scenery(
            0,
            3,
            2,
            SceneryFootprint::SINGLE_TILE,
            &Placement {
                y: 2000,
                typecode: scene_typecode(2213),
                typecode2: booth_typecode2(),
                heights: CornerHeights {
                    sw: 2000,
                    se: 2000,
                    ne: 2000,
                    nw: 2000,
                },
            },
        ));
    }
    world.share_light_pending = true;
}

fn dump_hidden(tag: &str, model: &Model) {
    let hidden = model
        .face_render_type
        .as_ref()
        .map(|rt| rt.iter().filter(|&&t| t == -1).count())
        .unwrap_or(0);
    eprintln!("{tag}: faces={} hidden={hidden}", model.num_faces);
    let Some(rt) = model.face_render_type.as_ref() else {
        return;
    };
    let xs = model
        .point_x
        .as_ref()
        .expect("loaded model has vertex x positions");
    let a = model
        .face_vertex_a
        .as_ref()
        .expect("loaded model has face vertex a");
    let b = model
        .face_vertex_b
        .as_ref()
        .expect("loaded model has face vertex b");
    let c = model
        .face_vertex_c
        .as_ref()
        .expect("loaded model has face vertex c");
    let fp = model.face_priority.as_ref();
    let xmin = *xs
        .iter()
        .min()
        .expect("loaded model has at least one vertex");
    let xmax = *xs
        .iter()
        .max()
        .expect("loaded model has at least one vertex");
    let mut west = 0u32;
    let mut east = 0u32;
    let mut other = 0u32;
    for f in 0..model.num_faces as usize {
        if rt[f] != -1 {
            continue;
        }
        let fx = [xs[a[f] as usize], xs[b[f] as usize], xs[c[f] as usize]];
        let prio = fp.and_then(|p| p.get(f)).copied().unwrap_or(-1);
        let cx = (fx[0] + fx[1] + fx[2]) / 3;
        if fx.iter().all(|&x| x == xmin) {
            west += 1;
            eprintln!("  HIDDEN west-plane f{f} prio={prio} centroid_x={cx}");
        } else if fx.iter().all(|&x| x == xmax) {
            east += 1;
            eprintln!("  HIDDEN east-plane f{f} prio={prio} centroid_x={cx}");
        } else {
            other += 1;
            eprintln!("  HIDDEN other f{f} prio={prio} centroid_x={cx} xs={fx:?}");
        }
    }
    eprintln!("{tag} hidden planes: west={west} east={east} other={other}");
}

fn textured_pix(pack: &str) -> Pix3DDraw {
    let mut pix = Pix3DDraw::default();
    pix.set_clipping(512, 334);
    if let Ok(bytes) = std::fs::read(format!("{pack}/textures")) {
        pix.unpack_textures(&JagFile::new(bytes));
        pix.init_pool(20);
        pix.init_texture_palettes(0.6);
    }
    pix
}

fn cpu_render(
    scene: &mut Scene,
    cache: &Cache,
    pix: &mut Pix3DDraw,
    eye: Eye,
    label: &str,
) -> Vec<i32> {
    let mut map = PixMap::new(512, 334);
    {
        let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
        pix.set_render_clipping(&surface);
        scene
            .rw
            .render_all(
                &mut scene.world,
                pix,
                &mut surface,
                cache,
                0,
                SceneEye {
                    x: eye.x,
                    y: eye.y,
                    z: eye.z,
                    max_level: 3,
                    yaw: eye.yaw,
                    pitch: eye.pitch,
                },
            )
            .expect("fixture scene renders within its render budget");
    }
    save_ppm(&map.pixels, &format!("/tmp/gpu_depth_cpu_{label}.ppm"));
    map.pixels
}

fn gpu_render_cache(
    backend: &mut GpuBackend,
    scene: &mut Scene,
    cache: &Cache,
    pix: &mut Pix3DDraw,
    eye: Eye,
    label: &str,
) -> Vec<i32> {
    let mut mesh = SceneMesh::default();
    capture(scene, pix, cache, eye, &mut mesh);
    let pixels = backend.render_scene_for_test(&mesh, pix);
    save_ppm(&pixels, &format!("/tmp/gpu_depth_gpu_{label}.ppm"));
    pixels
}

/// The RGB distance (sum of channel deltas) above which two pixels differ.
const STRONG_RGB_DELTA: i32 = 40;

fn rgb_delta(a: i32, b: i32) -> i32 {
    (((a >> 16) & 0xff) - ((b >> 16) & 0xff)).abs()
        + (((a >> 8) & 0xff) - ((b >> 8) & 0xff)).abs()
        + ((a & 0xff) - (b & 0xff)).abs()
}

/// How far a correct GPU edge can sit from the CPU edge. The CPU projects
/// each vertex to whole screen pixels (`origin + (x << 9) / z`, truncated,
/// in `Model` draw) and then walks each triangle edge in 16.16 fixed point
/// truncated to whole pixels (`x >> 16` in `Pix3D`). The GPU gets the same
/// camera-space vertices as floats and samples pixel centres. Each of those
/// two truncations moves a CPU edge by less than one pixel, so a correct
/// GPU edge lies within two pixels of the CPU edge.
const EDGE_SHIFT_PX: i32 = 2;

/// Pixels (x, y) where the GPU frame differs strongly from the CPU frame
/// although no CPU pixel within [`EDGE_SHIFT_PX`] differs strongly from the
/// CPU pixel there: a wrong colour inside a face, a missing face, or a face
/// drawn in the wrong order — never an edge shift.
fn strong_diffs_off_cpu_edges(cpu: &[i32], gpu: &[i32]) -> Vec<(i32, i32)> {
    let (w, h) = (SCENE_W as i32, SCENE_H as i32);
    let near_cpu_edge = |x: i32, y: i32| {
        let centre = cpu[(y * w + x) as usize];
        (-EDGE_SHIFT_PX..=EDGE_SHIFT_PX).any(|dy| {
            (-EDGE_SHIFT_PX..=EDGE_SHIFT_PX).any(|dx| {
                let (nx, ny) = (x + dx, y + dy);
                (0..w).contains(&nx)
                    && (0..h).contains(&ny)
                    && rgb_delta(cpu[(ny * w + nx) as usize], centre) > STRONG_RGB_DELTA
            })
        })
    };
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let i = (y * w + x) as usize;
            rgb_delta(gpu[i], cpu[i]) > STRONG_RGB_DELTA && !near_cpu_edge(x, y)
        })
        .collect()
}

/// Production path: loc 1602 (sharelight) + loc 2213 resolved from the
/// config jag, share-light pending like `finishBuild`, then CPU vs GPU at
/// the same head-on camera. The GPU draws the CPU painter's captured order,
/// so the frames may differ only where an edge moved (see
/// [`EDGE_SHIFT_PX`]).
#[test]
fn sharelight_wall_run_gpu_matches_cpu_away_from_edges() {
    Pix3D::init_colour_table(0.6);
    let Some(pack) = cache_dir() else {
        eprintln!("config jag missing; skip");
        return;
    };
    if load_snapshot_models(&pack).is_none() {
        eprintln!("274 snapshot models.bin missing; skip");
        return;
    }
    let Ok(bytes) = std::fs::read(format!("{pack}/config")) else {
        eprintln!("config jag unreadable; skip");
        return;
    };
    let cache = Cache::unpack(&JagFile::new(bytes));
    let Ok(mut backend) = GpuBackend::try_new() else {
        eprintln!("no adapter; skip");
        return;
    };

    for (tag, z_lo, z_hi, booth) in [
        ("one_wall", 2, 2, true),
        ("five_wall", 2, 6, true),
        ("five_wall_nobooth", 2, 6, false),
    ] {
        let scene = || {
            let mut world = flat_world(8);
            place_wall_run(&mut world, z_lo..=z_hi, booth);
            let mut rw = RenderWorld::new();
            rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
                .expect("visibility table fits the render budget");
            Scene { world, rw }
        };
        let mut pix = textured_pix(&pack);
        let gpu = gpu_render_cache(&mut backend, &mut scene(), &cache, &mut pix, HEAD_ON, tag);
        // Fresh world for the CPU oracle (GPU emit stamps sprite.cycle).
        let cpu = cpu_render(&mut scene(), &cache, &mut pix, HEAD_ON, tag);
        let cpu_drawn = cpu.iter().filter(|&&p| p != 0).count();
        assert!(
            cpu_drawn * 2 > cpu.len(),
            "{tag}: the CPU oracle must draw the ground and the wall run (drawn {cpu_drawn}/{})",
            cpu.len()
        );
        let off_edge = strong_diffs_off_cpu_edges(&cpu, &gpu);
        assert!(
            off_edge.is_empty(),
            "{tag}: {} GPU pixels differ from the CPU raster more than {EDGE_SHIFT_PX} px from any CPU edge; first (x, y): {:?}",
            off_edge.len(),
            &off_edge[..off_edge.len().min(8)]
        );
    }
}

/// Diagnostic capture for the same layouts and a camera sweep: prints the
/// lit wall models and CPU/GPU difference counts and writes PPMs. It asserts
/// nothing about the counts; the asserting test is
/// `sharelight_wall_run_gpu_matches_cpu_away_from_edges`.
///
/// `cargo test -p client --test gpu_depth -- --ignored --nocapture sharelight_wall_run_cpu_vs_gpu_diagnostic`
#[test]
#[ignore = "diagnostic capture; prints counts only. Run with --ignored --nocapture"]
fn sharelight_wall_run_cpu_vs_gpu_diagnostic() {
    Pix3D::init_colour_table(0.6);
    let Some(pack) = cache_dir() else {
        eprintln!("config jag missing; skip");
        return;
    };
    if load_snapshot_models(&pack).is_none() {
        eprintln!("274 snapshot models.bin missing; skip");
        return;
    }
    let Ok(bytes) = std::fs::read(format!("{pack}/config")) else {
        eprintln!("config jag unreadable; skip");
        return;
    };
    let cache = Cache::unpack(&JagFile::new(bytes));
    {
        let loc = cache.loc(1602);
        eprintln!(
            "loc 1602 sharelight={} hillskew={} wallwidth={} offset=({},{},{}) resize=({},{},{}) raiseobject={}",
            loc.sharelight, loc.hillskew, loc.wallwidth, loc.offsetx, loc.offsety, loc.offsetz,
            loc.resizex, loc.resizey, loc.resizez, loc.raiseobject
        );
    }
    let Ok(mut backend) = GpuBackend::try_new() else {
        eprintln!("no adapter; skip");
        return;
    };

    for (tag, z_lo, z_hi, booth) in [
        ("one_wall", 2, 2, true),
        ("five_wall", 2, 6, true),
        ("five_wall_nobooth", 2, 6, false),
    ] {
        let mut world = flat_world(8);
        place_wall_run(&mut world, z_lo..=z_hi, booth);
        let mut rw = RenderWorld::new();
        rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
            .unwrap();
        let mut pix = textured_pix(&pack);
        let mut scene = Scene { world, rw };
        let gpu = gpu_render_cache(&mut backend, &mut scene, &cache, &mut pix, HEAD_ON, tag);
        // The capture ran the share-light pass; dump the lit walls.
        for z in z_lo..=z_hi {
            if let Some(SceneModel::Model(model)) = scene
                .rw
                .wall_model1(&scene.world, &cache, 0, 0, 2, z)
                .expect("fixture wall lookup stays within its render budget")
            {
                dump_hidden(&format!("{tag} wall z={z}"), model);
            } else {
                eprintln!("{tag} wall z={z}: no model");
            }
        }

        // Fresh world for the CPU oracle (GPU emit stamps sprite.cycle).
        let mut world = flat_world(8);
        place_wall_run(&mut world, z_lo..=z_hi, booth);
        let mut rw = RenderWorld::new();
        rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
            .unwrap();
        let mut scene = Scene { world, rw };
        let cpu = cpu_render(&mut scene, &cache, &mut pix, HEAD_ON, tag);

        let mut differ = 0usize;
        let mut gpu_only = 0usize;
        let mut cpu_only = 0usize;
        for i in 0..gpu.len() {
            let g = gpu[i];
            let c = cpu[i];
            if g == c {
                continue;
            }
            differ += 1;
            let gr = (g >> 16) & 0xff;
            let gg = (g >> 8) & 0xff;
            let gb = g & 0xff;
            let cr = (c >> 16) & 0xff;
            let cg = (c >> 8) & 0xff;
            let cb = c & 0xff;
            if (gr - cr).abs() + (gg - cg).abs() + (gb - cb).abs() > 40 {
                if g != 0 {
                    gpu_only += 1;
                } else {
                    cpu_only += 1;
                }
            }
        }
        eprintln!(
            "DIFF {tag}: changed={differ}/{} strong={gpu_only} cpu_nonzero_gpu_zero_ish={cpu_only}",
            gpu.len()
        );
    }

    // Angled / farther cameras of the five-wall+booth layout — the live
    // poke-through is an exterior view of a plaster panel, not head-on at
    // 176 units.
    eprintln!("--- five_wall+booth camera sweep (original models) ---");
    for (tag, eye_x, eye_y, eye_z, yaw, pitch) in [
        ("front_south", 128, 1850, 280, 1536, 180),
        ("liveish", 64, 1750, 240, 1600, 180),
        ("sw_edge", 192, 1880, 192, 1536, 160),
        ("street", 0, 1700, 320, 1536, 200),
        ("street_south", 0, 1700, 192, 1600, 200),
    ] {
        let mut world = flat_world(8);
        place_wall_run(&mut world, 2..=6, true);
        let mut rw = RenderWorld::new();
        rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
            .unwrap();
        let mut pix = textured_pix(&pack);
        let eye = Eye::new(eye_x, eye_y, eye_z, yaw, pitch);
        let mut scene = Scene { world, rw };
        let gpu = gpu_render_cache(&mut backend, &mut scene, &cache, &mut pix, eye, tag);
        let mut world = flat_world(8);
        place_wall_run(&mut world, 2..=6, true);
        let mut rw = RenderWorld::new();
        rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
            .unwrap();
        let mut scene = Scene { world, rw };
        let cpu = cpu_render(&mut scene, &cache, &mut pix, eye, tag);
        let mut strong = 0usize;
        for i in 0..gpu.len() {
            let g = gpu[i];
            let c = cpu[i];
            if g == c {
                continue;
            }
            let dr = ((g >> 16) & 0xff) - ((c >> 16) & 0xff);
            let dg = ((g >> 8) & 0xff) - ((c >> 8) & 0xff);
            let db = (g & 0xff) - (c & 0xff);
            if dr.abs() + dg.abs() + db.abs() > 40 {
                strong += 1;
            }
        }
        eprintln!("DIFF {tag} cam=({eye_x},{eye_y},{eye_z}) yaw={yaw}: strong={strong}");
    }

    // Same-tile south wall + booth: the booth's z[-56,56] overlaps the
    // south-edge wall's inner 8 units (wall z[-64,-48] after SOUTH rotate).
    eprintln!("--- same-tile SOUTH wall + booth ---");
    let mut world = flat_world(8);
    world.set_wall(
        0,
        2,
        2,
        8, // WSHAPE0[SOUTH]
        0,
        &Placement {
            y: 2000,
            typecode: scene_typecode(1602),
            typecode2: (LocAngle::SOUTH << 6) + LocShape::WALL_STRAIGHT,
            heights: CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
        },
    );
    assert!(world.add_scenery(
        0,
        2,
        2,
        SceneryFootprint::SINGLE_TILE,
        &Placement {
            y: 2000,
            typecode: scene_typecode(2213),
            typecode2: (LocAngle::EAST << 6) + LocShape::CENTREPIECE_STRAIGHT,
            heights: CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
        },
    ));
    world.share_light_pending = true;
    let wall_m = cache
        .loc(1602)
        .get_model(
            &cache,
            LocShape::WALL_STRAIGHT,
            LocAngle::SOUTH,
            CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
            -1,
        )
        .expect("south wall model");
    let booth_m = cache
        .loc(2213)
        .get_model(
            &cache,
            LocShape::CENTREPIECE_STRAIGHT,
            LocAngle::EAST,
            CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
            -1,
        )
        .expect("booth model");
    dump_model("south-wall", &wall_m);
    dump_model("south-booth", &booth_m);
    let (_, _, _, _, wz0, wz1) = bounds(&wall_m);
    let (bx0, bx1, _, _, bz0, bz1) = bounds(&booth_m);
    eprintln!(
        "south-wall z=[{wz0},{wz1}] booth x=[{bx0},{bx1}] z=[{bz0},{bz1}] overlap_z={}",
        wz1.max(bz0) - wz0.min(bz1)
    );
    let mut rw = RenderWorld::new();
    rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
        .unwrap();
    let mut pix = textured_pix(&pack);
    let mut scene = Scene { world, rw };
    // South of the tile, looking north (yaw 0).
    let gpu = gpu_render_cache(
        &mut backend,
        &mut scene,
        &cache,
        &mut pix,
        SOUTH_SAME,
        "south_same",
    );
    let mut world = flat_world(8);
    world.set_wall(
        0,
        2,
        2,
        8,
        0,
        &Placement {
            y: 2000,
            typecode: scene_typecode(1602),
            typecode2: (LocAngle::SOUTH << 6) + LocShape::WALL_STRAIGHT,
            heights: CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
        },
    );
    assert!(world.add_scenery(
        0,
        2,
        2,
        SceneryFootprint::SINGLE_TILE,
        &Placement {
            y: 2000,
            typecode: scene_typecode(2213),
            typecode2: (LocAngle::EAST << 6) + LocShape::CENTREPIECE_STRAIGHT,
            heights: CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
        },
    ));
    world.share_light_pending = true;
    let mut rw = RenderWorld::new();
    rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
        .unwrap();
    let mut scene = Scene { world, rw };
    let cpu = cpu_render(&mut scene, &cache, &mut pix, SOUTH_SAME, "south_same");
    let mut strong = 0usize;
    for i in 0..gpu.len() {
        let g = gpu[i];
        let c = cpu[i];
        let dr = ((g >> 16) & 0xff) - ((c >> 16) & 0xff);
        let dg = ((g >> 8) & 0xff) - ((c >> 8) & 0xff);
        let db = (g & 0xff) - (c & 0xff);
        if dr.abs() + dg.abs() + db.abs() > 40 {
            strong += 1;
        }
    }
    eprintln!("DIFF south_same strong={strong}");
    let _ = wall_m;

    // Control: same camera, wall only. If the gray bands remain, they are
    // wall self-z-fight, not the booth.
    let mut world = flat_world(8);
    world.set_wall(
        0,
        2,
        2,
        8,
        0,
        &Placement {
            y: 2000,
            typecode: scene_typecode(1602),
            typecode2: (LocAngle::SOUTH << 6) + LocShape::WALL_STRAIGHT,
            heights: CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
        },
    );
    world.share_light_pending = true;
    let mut rw = RenderWorld::new();
    rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
        .unwrap();
    let mut pix = textured_pix(&pack);
    let mut scene = Scene { world, rw };
    let gpu_w = gpu_render_cache(
        &mut backend,
        &mut scene,
        &cache,
        &mut pix,
        SOUTH_SAME,
        "south_nobooth",
    );
    let mut world = flat_world(8);
    world.set_wall(
        0,
        2,
        2,
        8,
        0,
        &Placement {
            y: 2000,
            typecode: scene_typecode(1602),
            typecode2: (LocAngle::SOUTH << 6) + LocShape::WALL_STRAIGHT,
            heights: CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
        },
    );
    world.share_light_pending = true;
    let mut rw = RenderWorld::new();
    rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
        .unwrap();
    let mut scene = Scene { world, rw };
    let cpu_w = cpu_render(&mut scene, &cache, &mut pix, SOUTH_SAME, "south_nobooth");
    let mut strong = 0usize;
    for i in 0..gpu_w.len() {
        let g = gpu_w[i];
        let c = cpu_w[i];
        let dr = ((g >> 16) & 0xff) - ((c >> 16) & 0xff);
        let dg = ((g >> 8) & 0xff) - ((c >> 8) & 0xff);
        let db = (g & 0xff) - (c & 0xff);
        if dr.abs() + dg.abs() + db.abs() > 40 {
            strong += 1;
        }
    }
    eprintln!("DIFF south_nobooth strong={strong}");

    // Recolor the booth red so poke-through is a pixel count, not a vibe.
    let mut world = flat_world(8);
    world.set_wall(
        0,
        2,
        2,
        8,
        0,
        &Placement {
            y: 2000,
            typecode: scene_typecode(1602),
            typecode2: (LocAngle::SOUTH << 6) + LocShape::WALL_STRAIGHT,
            heights: CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
        },
    );
    assert!(world.add_scenery(
        0,
        2,
        2,
        SceneryFootprint::SINGLE_TILE,
        &Placement {
            y: 2000,
            typecode: scene_typecode(2213),
            typecode2: (LocAngle::EAST << 6) + LocShape::CENTREPIECE_STRAIGHT,
            heights: CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
        },
    ));
    let sprite_index = world.last_sprite_index().expect("booth");
    let wall = cache
        .loc(1602)
        .get_model(
            &cache,
            LocShape::WALL_STRAIGHT,
            LocAngle::SOUTH,
            CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
            -1,
        )
        .expect("wall");
    let mut booth = cache
        .loc(2213)
        .get_model(
            &cache,
            LocShape::CENTREPIECE_STRAIGHT,
            LocAngle::EAST,
            CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
            -1,
        )
        .expect("booth");
    paint_flat(&mut booth, BOOTH_RED);
    let mut rw = RenderWorld::new();
    rw.set_wall_model(&world, 0, 2, 2, Some(SceneModel::Model(wall.into())), None)
        .expect("unscoped south wall stays within its render budget");
    rw.set_sprite_model(&world, sprite_index, Some(SceneModel::Model(booth.into())))
        .expect("unscoped booth sprite stays within its render budget");
    rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
        .unwrap();
    let mut pix = Pix3DDraw::default();
    pix.set_clipping(512, 334);
    let mut mesh = SceneMesh::default();
    rw.capture_scene(
        &mut world,
        &mut pix,
        &Cache::default(),
        0,
        SceneEye {
            x: 320,
            y: 1850,
            z: 192,
            max_level: 3,
            yaw: 0,
            pitch: 160,
        },
        &mut mesh,
    )
    .unwrap();
    let gpu_red = backend.render_scene_for_test(&mesh, &pix);
    save_ppm(&gpu_red, "/tmp/gpu_depth_gpu_south_red.ppm");
    let (red, green, other) = count_rgb(&gpu_red);
    eprintln!("south_red GPU pixels: booth_red={red} wall_green={green} other_nonzero={other}");
}

/// Live Varrock west facade: loc 1602 WALL_STRAIGHT angle=WEST and the
/// bank booth CENTREPIECE angle=EAST on the **same tile**. The booth's
/// x[-64,64] fills the wall's x[-64,-48] thickness; CPU plaster covers
/// the booth, GPU currently lets the booth poke through the panel.
fn make_same_tile_west(include_wall: bool, include_booth: bool) -> Scene {
    let tile_x = 2i32;
    let tile_z = 2i32;
    let mut world = flat_world(6);
    if include_wall {
        world.set_wall(
            0,
            tile_x,
            tile_z,
            1, // WSHAPE0[WEST]
            0,
            &Placement {
                y: 2000,
                typecode: scene_typecode(1602),
                typecode2: LocAngle::WEST,
                heights: CornerHeights {
                    sw: 2000,
                    se: 2000,
                    ne: 2000,
                    nw: 2000,
                },
            },
        );
    }
    if include_booth {
        assert!(world.add_scenery(
            0,
            tile_x,
            tile_z,
            SceneryFootprint::SINGLE_TILE,
            &Placement {
                y: 2000,
                typecode: scene_typecode(2213),
                typecode2: (LocAngle::EAST << 6) + LocShape::CENTREPIECE_STRAIGHT,
                heights: CornerHeights {
                    sw: 2000,
                    se: 2000,
                    ne: 2000,
                    nw: 2000,
                },
            },
        ));
    }
    let mut rw = RenderWorld::new();
    if include_wall {
        let mut wall = prep_model(WALL_MODEL, LocAngle::WEST);
        paint_flat(&mut wall, WALL_GREEN);
        rw.set_wall_model(
            &world,
            0,
            tile_x,
            tile_z,
            Some(SceneModel::Model(wall.into())),
            None,
        )
        .expect("unscoped west wall stays within its render budget");
    }
    if include_booth {
        let sprite_index = world.last_sprite_index().expect("booth sprite");
        let mut booth = prep_model(BOOTH_MODEL, LocAngle::EAST);
        paint_flat(&mut booth, BOOTH_RED);
        rw.set_sprite_model(&world, sprite_index, Some(SceneModel::Model(booth.into())))
            .expect("unscoped booth sprite stays within its render budget");
    }
    rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
        .expect("visibility table fits the render budget");
    Scene { world, rw }
}

fn overlap_counts(
    backend: &mut GpuBackend,
    wall_only: &mut Scene,
    booth_only: &mut Scene,
    both: &mut Scene,
    eye: Eye,
    tag: &str,
) -> (usize, usize, usize, usize) {
    let wall = render_pixels(backend, wall_only, eye);
    let booth = render_pixels(backend, booth_only, eye);
    let comb = render_pixels(backend, both, eye);
    save_ppm(&comb, &format!("/tmp/gpu_depth_overlap_{tag}.ppm"));
    let mut poke = 0usize;
    let mut around = 0usize;
    let mut wall_px = 0usize;
    let mut booth_px = 0usize;
    for i in 0..comb.len() {
        if is_green(wall[i]) {
            wall_px += 1;
        }
        if is_red(booth[i]) {
            booth_px += 1;
        }
        if is_red(comb[i]) {
            if is_green(wall[i]) {
                poke += 1;
            } else {
                around += 1;
            }
        }
    }
    eprintln!(
        "OVERLAP {tag}: wall_px={wall_px} booth_px={booth_px} poke_through={poke} around_edge={around}"
    );
    (wall_px, booth_px, poke, around)
}

/// Same-tile WEST wall + EAST booth (the live hanging-sign facade):
/// the wall plaster must occlude the booth on the GPU.
#[test]
fn same_tile_west_wall_occludes_booth() {
    Pix3D::init_colour_table(0.6);
    let Some(pack) = cache_dir() else {
        eprintln!("config jag missing; skip");
        return;
    };
    if load_snapshot_models(&pack).is_none() {
        eprintln!("274 snapshot models.bin missing; skip");
        return;
    }
    let Ok(mut backend) = GpuBackend::try_new() else {
        eprintln!("no adapter; skip");
        return;
    };

    let wall = prep_model(WALL_MODEL, LocAngle::WEST);
    dump_model("west-wall", &wall);
    let booth = prep_model(BOOTH_MODEL, LocAngle::EAST);
    dump_model("east-booth", &booth);
    let (wx0, wx1, _, _, _, _) = bounds(&wall);
    let (bx0, bx1, _, _, _, _) = bounds(&booth);
    eprintln!(
        "same-tile WEST: wall x=[{wx0},{wx1}] booth x=[{bx0},{bx1}] overlap={}",
        wx1.min(bx1) - wx0.max(bx0)
    );
    let _ = wall;
    let _ = booth;

    // West of the tile, looking east (HEAD_ON) — the live street view of the facade.
    let mut wall_only = make_same_tile_west(true, false);
    let mut booth_only = make_same_tile_west(false, true);
    let mut both = make_same_tile_west(true, true);
    let (wall_px, booth_px, poke, around) = overlap_counts(
        &mut backend,
        &mut wall_only,
        &mut booth_only,
        &mut both,
        HEAD_ON,
        "same_tile_west",
    );
    assert!(
        wall_px > 100,
        "wall-only must draw the green plaster (got {wall_px})"
    );
    assert!(
        booth_px > 100,
        "booth-only must draw the red booth (got {booth_px})"
    );
    assert!(
        poke == 0,
        "same-tile WEST plaster must occlude the booth (poke_through={poke} around_edge={around} wall_px={wall_px})"
    );
}

fn flat_quad(half_width: i32, top: i32, bottom: i32, z: i32, shade: i32) -> Model {
    let mut model = Model {
        num_points: 4,
        point_x: Some(vec![-half_width, half_width, half_width, -half_width]),
        point_y: Some(vec![top, top, bottom, bottom]),
        point_z: Some(vec![z; 4]),
        num_faces: 2,
        face_vertex_a: Some(vec![0, 0]),
        face_vertex_b: Some(vec![1, 2]),
        face_vertex_c: Some(vec![2, 3]),
        face_colour_a: Some(vec![shade; 2]),
        face_colour_b: Some(vec![shade; 2]),
        face_colour_c: Some(vec![shade; 2]),
        ..Model::default()
    };
    model.calc_bounding_cylinder();
    model
}

/// A wall decoration whose camera-facing plane sits 16 units behind its
/// supporting wall. Java paints the wall first and then the decoration on
/// the same tile, so the decoration remains visible despite being farther
/// from the camera throughout their overlapping projection.
fn embedded_decor_scene() -> Scene {
    let (tile_x, tile_z) = (2, 2);
    let mut world = World::new(vec![vec![vec![2000i32; 7]; 7]], 6, 1, 6);
    world.fill_base_level(0);
    world.set_wall(
        0,
        tile_x,
        tile_z,
        1,
        0,
        &Placement {
            y: 2000,
            typecode: scene_typecode(1911),
            typecode2: 0,
            heights: CornerHeights {
                sw: 2000,
                se: 2000,
                ne: 2000,
                nw: 2000,
            },
        },
    );
    {
        world.set_decor(
            0,
            tile_x,
            tile_z,
            DecorGeometry {
                offset: (0, 0),
                angle: 0,
                wshape: 1,
            },
            &Placement {
                y: 2000,
                typecode: scene_typecode(1938),
                typecode2: LocShape::WALLDECOR_STRAIGHT_NOOFFSET,
                heights: CornerHeights {
                    sw: 2000,
                    se: 2000,
                    ne: 2000,
                    nw: 2000,
                },
            },
        );
    }
    let mut rw = RenderWorld::new();
    rw.set_wall_model(
        &world,
        0,
        tile_x,
        tile_z,
        Some(SceneModel::Model(
            flat_quad(64, -10, -230, 0, WALL_GREEN).into(),
        )),
        None,
    )
    .expect("unscoped embedded wall stays within its render budget");
    {
        rw.set_decor_model(
            &world,
            0,
            tile_x,
            tile_z,
            SceneModel::Model(flat_quad(48, -10, -230, 16, BOOTH_RED).into()),
        )
        .expect("unscoped embedded decor stays within its render budget");
    }
    rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
        .expect("visibility table fits the render budget");
    Scene { world, rw }
}

/// The GPU composes a wall decoration and the wall around it exactly as
/// the CPU painter does (the captured draw order, not a depth test,
/// decides which one shows).
#[test]
fn wall_decor_composes_like_the_cpu_painter() {
    Pix3D::init_colour_table(0.6);
    let eye = Eye::new(320, 1750, 0, 0, 128);

    let mut depth_pix = Pix3DDraw::default();
    depth_pix.set_clipping(SCENE_W as i32, SCENE_H as i32);
    let mut depth_mesh = SceneMesh::default();
    capture(
        &mut embedded_decor_scene(),
        &mut depth_pix,
        &Cache::default(),
        eye,
        &mut depth_mesh,
    );
    let (wall_min_z, wall_max_z, wall_vertices) = shade_z_range(&depth_mesh, WALL_GREEN);
    let (decor_min_z, decor_max_z, decor_vertices) = shade_z_range(&depth_mesh, BOOTH_RED);
    assert_eq!((wall_vertices, decor_vertices), (6, 6));
    assert!(
        decor_min_z > wall_min_z && decor_max_z > wall_max_z,
        "the decoration plane must be farther than the wall in camera space: wall={wall_min_z}..{wall_max_z}, decor={decor_min_z}..{decor_max_z}"
    );

    let mut pix = Pix3DDraw::default();
    let cpu = cpu_render(
        &mut embedded_decor_scene(),
        &Cache::default(),
        &mut pix,
        eye,
        "embedded_decor",
    );
    let (cpu_red, cpu_green, _) = count_rgb(&cpu);
    assert!(
        cpu_red > 10_000,
        "the CPU painter must preserve a substantial decoration-coloured region (got {cpu_red})"
    );
    assert!(
        cpu_green > 5_000,
        "the decoration and wall must have overlapping projected regions with wall visible around the decoration (got {cpu_green})"
    );

    let Ok(mut backend) = GpuBackend::try_new() else {
        eprintln!("no adapter; skip GPU comparison");
        return;
    };
    let gpu = render_pixels(&mut backend, &mut embedded_decor_scene(), eye);
    let preserved_red = cpu
        .iter()
        .zip(&gpu)
        .filter(|(cpu, gpu)| is_red(**cpu) && is_red(**gpu))
        .count();
    assert!(
        preserved_red * 100 >= cpu_red * 99,
        "the GPU must preserve the CPU painter's decoration pixels: cpu={cpu_red}, preserved={preserved_red}"
    );
}
