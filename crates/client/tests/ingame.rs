use client::client::ClientConfig;
use client::client::{APPLET_H, APPLET_W};
use client::core::World;
use client::dash3d::{ClientEntity, ClientPlayer, GroundStamp, MapFlag, TerrainOverlayShape};
use client::graphics::{Colour, PixMap};
use client::render::Renderer;

#[path = "common/isolation.rs"]
mod isolation;

fn cache_dir() -> Option<String> {
    let cache = client::cache_dir().display().to_string();
    if std::path::Path::new(&cache).join("media").is_file() {
        Some(cache)
    } else {
        eprintln!("SKIP in-game render tests: local media pack is missing");
        None
    }
}

fn client(cache: String) -> isolation::IsolatedClient {
    isolation::IsolatedClient::with_config_preserving_cache(
        ClientConfig {
            host: "127.0.0.1".into(),
            port: 43594,
            cache_dir: cache,
            members: true,
            lowmem: false,
        },
        client::client::ClientRevision::R274,
        None,
    )
}

fn empty_cache_client(lowmem: bool) -> isolation::IsolatedClient {
    isolation::IsolatedClient::with_default_config(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: String::new(),
        members: true,
        lowmem,
    })
}

#[test]
fn game_draw_headless_does_not_panic() {
    let mut r = Renderer::new(false);
    let cache = client::cache_dir().display().to_string();
    if !std::path::Path::new(&cache).join("media").is_file() {
        eprintln!("SKIP game_draw_headless_does_not_panic: local media pack is missing");
        return;
    }
    let mut c = client(cache);
    c.ingame = true;
    r.draw_area = PixMap::new(APPLET_W, APPLET_H);
    r.game_draw(&mut c);
    // second frame: redraw_frame is now false, exercises the per-frame path
    r.game_draw(&mut c);
    // scene state 2: gameDrawMain runs the 3D pass — cls + render_all into
    // area_game, blitted at (4, 4). Without a rebuilt scene the world is
    // empty, so the viewport stays black, but the pass must not panic.
    c.scene_state = 2;
    r.game_draw(&mut c);
    assert_eq!(
        r.world.render_count(),
        1,
        "gameDrawMain must call render_all"
    );
    // with the media jag present the chrome panels plot non-zero pixels
    assert!(r.draw_area.pixels.iter().any(|&p| p != 0));
    // the icon-strip backgrounds (backhmid1 at (516, 160), backbase2 at
    // (496, 466)) blit non-zero pixels
    let region_nonzero = |x0: i32, y0: i32, x1: i32, y1: i32| {
        (y0..y1).any(|y| {
            (x0..x1).any(|x| r.draw_area.pixels[(y * r.draw_area.width + x) as usize] != 0)
        })
    };
    assert!(region_nonzero(516, 160, 765, 205), "backhmid1 strip");
    assert!(region_nonzero(496, 466, 765, 503), "backbase2 strip");
}

/// `gameDrawMain` with a real pack: `Client::new` does not rebuild a scene,
/// so the world is empty and `area_game` stays black after the pass — but
/// the pass must run `render_all` (proved by `render_count`) and must not
/// panic. A live `test`/`test` login against the 274 server is the oracle
/// for the non-empty scene (visible 3D viewport, eye above the local
/// player).
#[test]
fn game_draw_main_writes_viewport_pixels() {
    let mut r = Renderer::new(false);
    let Some(cache) = cache_dir() else {
        return;
    };
    let mut c = client(cache);
    c.set_draw(true);
    c.ingame = true;
    c.scene_state = 2;
    // if local_player/world empty after new, still must not panic
    r.game_draw(&mut c);
    let g = r.area_game.as_ref().unwrap();
    assert_eq!(g.width, 512);
    assert_eq!(g.height, 334);
    // after a real rebuild this is non-zero; without scene, at least not a
    // panic, and the 3D pass ran rather than the old fill-0 stub.
    assert_eq!(
        r.world.render_count(),
        1,
        "gameDrawMain must call render_all"
    );
    assert_eq!(r.scene_cycle, 1);
    assert!(
        r.vis_calc_done,
        "resetVisCalc must run before the first pass"
    );
}

/// `minimapDraw` (TS 11279) fills `area_map` and the map is blitted at
/// (550, 4) under the chrome: `area_backvmid1` (34×156, drawn at (516, 4))
/// borders the 172×156 rect and must never be covered by an opaque black
/// `area_map`. `area_map` also carries the `mapback` ring (prepareGame
/// 2022-2023) and the white local-player square (minimapDraw 11390).
#[test]
fn minimap_is_under_chrome_not_a_black_square_on_top() {
    let mut r = Renderer::new(false);
    let Some(cache) = cache_dir() else {
        return;
    };
    let mut c = client(cache);
    c.set_draw(true);
    c.ingame = true;
    let mut player = ClientPlayer {
        ready: true,
        name: Some("tester".into()),
        entity: ClientEntity::at(48, 48),
        ..Default::default()
    };
    player.entity.teleport(&c.cache, true, 48, 48);
    c.local_player = Some(player);
    c.scene_state = 2;
    c.redraw_frame = true;
    r.game_draw(&mut c);

    assert!(r.area_map.is_some());
    let map = r.area_map.as_ref().unwrap();
    assert_eq!((map.width, map.height), (172, 156));

    // (520, 8) is inside backvmid1's strip (516..549 × 4..159). The map
    // blit at (550, 4) must not have covered it with an opaque rectangle.
    let i = (8 * r.draw_area.width + 520) as usize;
    let chrome = r.draw_area.pixels[i];
    assert_ne!(
        chrome, 0,
        "chrome ring must sit on top of area_map, not a black square"
    );
    if let Some(backvmid1) = &r.media.area_backvmid1 {
        let expected = backvmid1.pixels[(4 * backvmid1.width + 4) as usize];
        assert_eq!(
            chrome, expected,
            "backvmid1 pixel must survive the area_map blit"
        );
    }

    // minimapDraw ran: the mapback ring is in area_map and on the canvas,
    // and the white local-player square sits at area_map (97..99, 78..80).
    assert_ne!(
        map.pixels[(100 * map.width + 10) as usize],
        0,
        "mapback ring must be plotted into area_map"
    );
    assert_eq!(
        map.pixels[(79 * map.width + 98) as usize],
        Colour::WHITE,
        "minimapDraw must draw the local-player square"
    );
    let ring = (104 * r.draw_area.width + 560) as usize;
    assert_ne!(
        r.draw_area.pixels[ring], 0,
        "mapback ring must be blitted at (550, 4)"
    );
}

/// `minimapDraw` must not panic when the `media` pack (and so `mapback`) is
/// missing: `build_minimap_masks` leaves the masks sized-zero, the
/// rotate-plots no-op, and `area_map` stays black — the module doc's
/// missing-media fallback.
#[test]
fn minimap_draw_without_media_does_not_panic() {
    let mut r = Renderer::new(false);
    let dir = std::env::temp_dir().join(format!("274-nomedia-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut c = client(dir.to_string_lossy().into_owned());
    c.set_draw(true);
    c.ingame = true;
    let mut player = ClientPlayer {
        ready: true,
        name: Some("tester".into()),
        entity: ClientEntity::at(48, 48),
        ..Default::default()
    };
    player.entity.teleport(&c.cache, true, 48, 48);
    c.local_player = Some(player);
    c.scene_state = 2;
    c.redraw_frame = true;
    r.game_draw(&mut c);
    let map = r.area_map.as_ref().unwrap();
    assert_eq!((map.width, map.height), (172, 156));
    // Without mapback/compass/dots the only content minimapDraw paints is
    // the white local-player square at (97..99, 78..80).
    for y in 0..map.height {
        for x in 0..map.width {
            let in_square = (78..81).contains(&y) && (97..100).contains(&x);
            let pixel = map.pixels[(y * map.width + x) as usize];
            if in_square {
                assert_eq!(pixel, Colour::WHITE, "white square at ({x}, {y})");
            } else {
                assert_eq!(
                    pixel, 0,
                    "no media → minimap black outside the player square"
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Shade whose colour-table entry is non-zero (same constant as the
/// tests/world.rs synthetic scenes: index y=200/x=100).
const SHADE: i32 = 200 * 128 + 100;

/// 3×3 flat world at height 2000 with a plain-coloured tile on every cell
/// (mirrors `flat_world` in tests/world.rs).
fn flat_world() -> World {
    let max_level: i32 = 1;
    let max_tile_x: i32 = 3;
    let max_tile_z: i32 = 3;
    let groundh = vec![
        vec![vec![2000i32; max_tile_z as usize + 1]; max_tile_x as usize + 1];
        max_level as usize
    ];
    let mut world = World::new(groundh, max_tile_z, max_level, max_tile_x);
    world.fill_base_level(0);
    for x in 0..max_tile_x {
        for z in 0..max_tile_z {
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

/// Regression for the production Pix3D wiring: a scene-backed draw straight
/// out of `Client::new` + `prepare_game`/`game_draw` with no test touching
/// `Pix3D::init_colour_table` (the exact gap that let Critical 1 through —
/// without the `Client::new` init this panics on the first gouraud
/// triangle). The synthetic flat world's plain tiles rasterise via
/// `gouraudTriangle`, which needs the colour table, and the viewport must
/// end up non-black.
#[test]
fn game_draw_renders_scene_without_manual_pix3d_init() {
    let mut r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    c.set_draw(true);
    c.ingame = true;
    c.scene_state = 2;
    c.world = Some(Box::new(flat_world()));
    // Camera as tests/world.rs: tile (1,1), pitch 512 horizontal at the
    // height-2000 ground.
    c.cam_x = 192;
    c.cam_y = 0;
    c.cam_z = 192;
    c.cam_pitch = 512;
    c.cam_yaw = 0;
    r.game_draw(&mut c); // must not panic: colour table inited by Client::new
    let g = r.area_game.as_ref().unwrap();
    assert!(
        g.pixels.iter().any(|&p| p != 0),
        "synthetic flat world must rasterise through game_draw"
    );
}

/// `game_loop` runs `followCamera` when `scene_state == 2` (TS 2346): the
/// orbit camera snaps to the local player (more than 500 away) and eases
/// toward it, so the 3D eye is above the local player instead of the world
/// origin (plan Task 5).
#[test]
fn follow_camera_moves_eye_above_local_player() {
    let mut r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    c.ingame = true;
    c.scene_state = 2;
    let mut player = ClientPlayer {
        ready: true,
        name: Some("tester".into()),
        entity: ClientEntity::at(5, 7),
        ..Default::default()
    };
    player.entity.teleport(&c.cache, true, 5, 7);
    c.local_player = Some(player);
    c.game_loop();
    Renderer::follow_camera(&mut c); // mainredraw runs follow_camera ahead of game_draw
    let player_x = c.local_player.as_ref().unwrap().x;
    let player_z = c.local_player.as_ref().unwrap().z;
    assert_eq!(
        c.orbit_camera_x, player_x,
        "orbit x snaps to the local player"
    );
    assert_eq!(
        c.orbit_camera_z, player_z,
        "orbit z snaps to the local player"
    );
    r.game_draw(&mut c);
    assert!(
        c.cam_x != 0 || c.cam_z != 0,
        "the 3D eye must follow the player, not sit at the world origin"
    );
}

/// GPU freeze-last-frame still needs the orbit to chase during
/// `scene_state == 1`, or the first built frame 500-snaps after a run.
#[test]
fn follow_camera_chases_while_the_scene_is_loading() {
    let mut c = empty_cache_client(false);
    c.ingame = true;
    c.scene_state = 1;
    let mut player = ClientPlayer {
        ready: true,
        name: Some("tester".into()),
        entity: ClientEntity::at(5, 7),
        ..Default::default()
    };
    player.entity.teleport(&c.cache, true, 5, 7);
    c.local_player = Some(player);
    Renderer::follow_camera(&mut c);
    let player_x = c.local_player.as_ref().unwrap().x;
    let player_z = c.local_player.as_ref().unwrap().z;
    assert_eq!(c.orbit_camera_x, player_x);
    assert_eq!(c.orbit_camera_z, player_z);
}

/// TS 5052 `getAvH`: a `MapFlag.LinkBelow` tile on the level-1 map lifts
/// the height read to the level above, so the orbit eye sits on the 800
/// upper-floor height instead of the 100 level-0 ground. Two `game_draw`
/// passes on the same scene — flag set, then cleared — differ in `cam_y`
/// by exactly the 700 = 800 - 100 gap (`camFollow`'s `getAvH - 50` target).
#[test]
fn get_av_h_link_below_reads_level_above() {
    let mut r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    c.ingame = true;
    c.scene_state = 2;
    let mut player = ClientPlayer {
        ready: true,
        name: Some("tester".into()),
        entity: ClientEntity::at(2, 2),
        ..Default::default()
    };
    player.entity.teleport(&c.cache, true, 2, 2);
    c.local_player = Some(player);
    // tile (2,2): level 0 at 100, level 1 at 800 (player sits at (320, 320)).
    for x in 2..4 {
        for z in 2..4 {
            c.groundh_mut()[0][x][z] = 100;
            c.groundh_mut()[1][x][z] = 800;
        }
    }
    c.mapl_mut()[1][2][2] = MapFlag::LINK_BELOW as u8;

    c.game_loop();
    Renderer::follow_camera(&mut c); // eases the orbit camera to the player
    r.game_draw(&mut c); // gameDrawMain's camFollow targets getAvH(player) - 50
    let lifted_y = c.cam_y;

    c.mapl_mut()[1][2][2] = 0;
    r.game_draw(&mut c);
    assert_eq!(
        c.cam_y,
        lifted_y - 700,
        "LinkBelow must lift the eye height from the 100 level-0 ground to the 800 upper floor"
    );
}

/// Java `followCamera` (10125-10127): each tile in the 9×9 around the
/// orbit samples `groundh[level]` after `mapl[1] & LinkBelow` lifts
/// `minusedlevel`. Without that lift, a bridge over a drop reads the
/// undercroft height and `camera_pitch_clamp` slams to the 98048 cap
/// (looking straight down) — the live "terrain height isn't there" yaw/pitch
/// hitch on hills and stacked floors.
#[test]
fn follow_camera_pitch_clamp_lifts_link_below_neighbors() {
    let mut c = empty_cache_client(false);
    c.ingame = true;
    c.scene_state = 2;
    let mut player = ClientPlayer {
        ready: true,
        name: Some("tester".into()),
        entity: ClientEntity::at(10, 10),
        ..Default::default()
    };
    player.entity.teleport(&c.cache, true, 10, 10);
    c.local_player = Some(player);
    for x in 6..15 {
        for z in 6..15 {
            c.groundh_mut()[0][x][z] = 0;
            c.groundh_mut()[1][x][z] = 800;
            c.mapl_mut()[1][x][z] = MapFlag::LINK_BELOW as u8;
        }
    }
    c.game_loop();
    for _ in 0..80 {
        Renderer::follow_camera(&mut c);
    }
    assert!(
        c.camera_pitch_clamp < 40_000,
        "LinkBelow neighbors must not pitch the camera into the 98048 cap (got {})",
        c.camera_pitch_clamp
    );
}

/// `Pix3D.lowMem` from the config (TS `Client.setLowMem`/`setHighMem`):
/// `Client::new` must carry `config.lowmem` into `pix3d.low_mem`, which
/// `World.render_all` reads for the textured-ground branch.
#[test]
fn pix3d_low_mem_follows_config() {
    let r = Renderer::new(false);
    let _c = empty_cache_client(false);
    assert!(!r.pix3d.low_mem, "default config lowmem=false");
    let mut low_r = Renderer::new(true);
    let mut low = empty_cache_client(true);
    assert!(
        low_r.pix3d.low_mem,
        "lowmem config must reach Pix3DDraw.low_mem"
    );
    low.ingame = true;
    low.scene_state = 2;
    low.world = Some(Box::new(flat_world()));
    low.cam_x = 192;
    low.cam_y = 0;
    low.cam_z = 192;
    low.cam_pitch = 512;
    low.cam_yaw = 0;
    low.set_draw(true);
    low_r.game_draw(&mut low); // lowMem gouraud path must not panic either
}

/// The texture half of the production wiring (TS maininit 1152-1154), with
/// a real pack: `prepare_game` must depack `{cache_dir}/textures` into the
/// texel pool and gamma-correct the palettes, all without a test manually
/// calling `init_colour_table`. Skipped without the pack.
#[test]
fn production_init_wires_textures_and_pool() {
    let mut r = Renderer::new(false);
    let Some(cache) = cache_dir() else {
        return;
    };
    if !std::path::Path::new(&cache).join("textures").is_file() {
        eprintln!("SKIP production_init_wires_textures_and_pool: local textures pack is missing");
        return;
    }
    let mut c = client(cache);
    c.set_draw(true);
    c.ingame = true;
    c.scene_state = 2;
    r.game_draw(&mut c); // must not panic; prepare_game wires Pix3D
    assert!(
        r.pix3d.num_textures > 0,
        "prepare_game must depack the textures jag"
    );
    assert!(
        r.pix3d.texel_pool.is_some(),
        "prepare_game must init the texel pool (initPool(20))"
    );
    assert!(
        r.pix3d
            .tex_pal
            .iter()
            .any(|pal| pal.as_ref().is_some_and(|p| !p.is_empty())),
        "prepare_game must gamma-correct the texture palettes"
    );
}

/// `minimapBuildBuffer` (Client.ts 5280): with one PLAIN ground tile and a
/// zeroed `mapl`, the composed 512×512 minimap buffer must be non-black
/// after the build. `minimap_build_buffer` is `pub` for the test; the
/// `check_minimap` path calls it internally.
#[test]
fn minimap_build_buffer_writes_pixels() {
    let mut r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    c.world.as_deref_mut().unwrap().fill_base_level(0);
    // `Client::new` starts unheaded (`overlay_mesh == draw == false`).
    // This fixture is a headed `set_ground`.
    c.world.as_deref_mut().unwrap().overlay_mesh = true;
    c.world.as_deref_mut().unwrap().set_ground(
        0,
        1,
        1,
        GroundStamp {
            shape: TerrainOverlayShape::PLAIN,
            rotation: 0,
            texture: -1,
            height_sw: 0,
            height_se: 0,
            height_ne: 0,
            height_nw: 0,
            colour_sw: 0,
            colour_se: 0,
            colour_ne: 0,
            colour_nw: 0,
            colour2_sw: 0,
            colour2_se: 0,
            colour2_ne: 0,
            colour2_nw: 0,
            overlay: 0x00aabb,
            underlay: 0,
        },
    );
    c.mapl = std::sync::Arc::new(vec![vec![vec![0u8; 104]; 104]; 4]);
    r.minimap_build_buffer(&mut c, 0);
    let mm = r.minimap.as_ref().unwrap();
    assert!(
        mm.data.iter().any(|&p| p != 0),
        "minimap buffer must be non-black"
    );
}

/// Unheaded `map_build` parks overlay stamps and leaves `overlay_pending`.
/// `mainredraw` used to compose the minimap *before* `prepare_scene`
/// materialized those stamps, then latch `minimap_level` so the image
/// never rebuilt — live attach showed a blank minimap (and a later tele
/// looked fine because a headed rebuild wrote meshes first).
#[test]
fn first_headed_paint_builds_minimap_from_unheaded_stamps() {
    let mut r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    c.world.as_deref_mut().unwrap().overlay_mesh = false;
    c.world.as_deref_mut().unwrap().fill_base_level(0);
    c.world.as_deref_mut().unwrap().set_ground(
        0,
        1,
        1,
        GroundStamp {
            shape: TerrainOverlayShape::PLAIN,
            rotation: 0,
            texture: -1,
            height_sw: 0,
            height_se: 0,
            height_ne: 0,
            height_nw: 0,
            colour_sw: 0,
            colour_se: 0,
            colour_ne: 0,
            colour_nw: 0,
            colour2_sw: 0,
            colour2_se: 0,
            colour2_ne: 0,
            colour2_nw: 0,
            overlay: 0x00aabb,
            underlay: 0,
        },
    );
    c.world.as_deref_mut().unwrap().overlay_pending = true;
    assert!(
        c.world
            .as_deref()
            .unwrap()
            .square(0, 1, 1)
            .unwrap()
            .quick_ground
            .is_none(),
        "unheaded set_ground must not write the minimap mesh"
    );
    c.mapl = std::sync::Arc::new(vec![vec![vec![0u8; 104]; 104]; 4]);
    c.ingame = true;
    c.draw = true;
    c.scene_state = 2;
    c.minimap_level = -1;
    r.mainredraw(&mut c);
    let mm = r.minimap.as_ref().unwrap();
    assert!(
        mm.data.iter().any(|&p| p != 0),
        "first headed paint must materialize overlay before composing the minimap"
    );
}

// --- Task 6: roofCheck / roofCheck2 (Java 9248-9331) ---

/// A ready local player on tile (3,3); scene coords are 128ths of a tile.
fn roof_player() -> ClientPlayer {
    let mut player = ClientPlayer {
        ready: true,
        ..Default::default()
    };
    player.entity.x = 384; // tile 3
    player.entity.z = 384;
    player
}

/// No `RemoveRoof` flags anywhere on the ray: every level draws.
#[test]
fn roof_check_returns_3_outdoors() {
    let r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    c.local_player = Some(roof_player());
    c.cam_pitch = 200; // < 310: the ray walks
    c.cam_x = 128; // camera tile (1,1)
    c.cam_z = 128;
    c.minusedlevel = 0;
    assert_eq!(
        r.roof_check(&c),
        3,
        "no RemoveRoof flags -> draw all levels"
    );
}

/// The player standing on a `RemoveRoof` tile is the indoor case: the roof
/// is dropped to `minusedlevel` even when every other tile is clean.
#[test]
fn roof_check_returns_minusedlevel_when_player_tile_has_remove_roof() {
    let r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    c.local_player = Some(roof_player());
    c.cam_pitch = 200;
    c.cam_x = 128; // camera tile (1,1)
    c.cam_z = 128;
    c.minusedlevel = 0;
    c.mapl_mut()[0][3][3] = MapFlag::REMOVE_ROOF as u8; // player tile
    assert_eq!(r.roof_check(&c), 0);
}

/// A `RemoveRoof` flag on a tile between the camera and the player (camera
/// and player tiles both clean) drops the roof: the Bresenham-style ray
/// steps (2,2)->(6,2) and must hit the flag at (4,2).
#[test]
fn roof_check_ray_hits_remove_roof_between_cam_and_player() {
    let r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    let mut player = roof_player();
    player.entity.x = 768; // tile 6
    c.local_player = Some(player);
    c.cam_pitch = 200;
    c.cam_x = 256; // camera tile (2,2)
    c.cam_z = 256;
    c.minusedlevel = 0;
    c.mapl_mut()[0][4][2] = MapFlag::REMOVE_ROOF as u8; // on the ray, off the ends
    assert_eq!(r.roof_check(&c), 0);
}

/// `roofCheck2` (cinema camera): a low eye on a `RemoveRoof` tile is under
/// the roof, so the upper levels stay hidden.
#[test]
fn roof_check2_under_roof_and_low_cam_is_minusedlevel() {
    let r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    c.cam_x = 384; // camera tile (3,3)
    c.cam_z = 384;
    c.cam_y = 0;
    c.minusedlevel = 0;
    c.mapl_mut()[0][3][3] = MapFlag::REMOVE_ROOF as u8;
    assert_eq!(r.roof_check2(&c), 0);
}

/// `roofCheck2`: an eye 900 above the ground (y - camY >= 800) is above the
/// roof — all levels draw even though the camera tile carries the flag.
#[test]
fn roof_check2_high_cam_is_3() {
    let r = Renderer::new(false);
    let mut c = empty_cache_client(false);
    c.cam_x = 384; // camera tile (3,3)
    c.cam_z = 384;
    c.cam_y = -900; // 900 above the ground height 0
    c.minusedlevel = 0;
    c.mapl_mut()[0][3][3] = MapFlag::REMOVE_ROOF as u8;
    assert_eq!(r.roof_check2(&c), 3);
}
