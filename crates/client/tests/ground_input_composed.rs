//! Cache-free diagnostic of the real game_loop -> game_draw -> game_loop seam.
//! Geometry translates tests/world.rs's flat-world projection into the interior
//! of a 104-square scene. No expected pick or menu entry is assigned by the test.
#[path = "common/isolation.rs"]
mod isolation;

use client::client::{Client, ClientConfig, ClientPlayer, ClientRevision, MiniMenuAction};
use client::dash3d::{GroundStamp, TerrainOverlayShape};
use client::graphics::{Pix3D, PixMap};
use client::render::backend::{FrameOutput, GpuBackend};
use client::render::Renderer;

fn fixture(gpu: bool) -> (isolation::IsolatedClient, Renderer) {
    fixture_revision(gpu, ClientRevision::R289)
}

fn fixture_revision(gpu: bool, revision: ClientRevision) -> (isolation::IsolatedClient, Renderer) {
    let mut c = isolation::IsolatedClient::with_revision(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        revision,
    );
    let mut r = if gpu {
        Renderer::with_backend(
            Box::new(
                GpuBackend::try_new()
                    .expect("actual GPU adapter required for composed ground proof"),
            ),
            false,
        )
    } else {
        Renderer::new(false)
    };
    Pix3D::init_colour_table(0.6);
    c.ingame = true;
    c.draw = true;
    c.scene_state = 2;
    c.local_player = Some(ClientPlayer::at(50, 50));
    c.cinema_cam = true; // fixed synthetic camera, default move/look rates zero
    c.cam_x = 50 * 128 + 64;
    c.cam_z = 50 * 128 + 64;
    c.cam_y = 0;
    c.cam_pitch = 512;
    c.cam_yaw = 0;
    c.world = Some(Box::new(client::core::World::new(
        vec![vec![vec![2000; 105]; 105]; 4],
        104,
        4,
        104,
    )));
    c.world
        .as_deref_mut()
        .expect("client has a loaded world")
        .fill_base_level(0);
    for x in 49..=51 {
        for z in 49..=51 {
            c.world
                .as_deref_mut()
                .expect("client has a loaded world")
                .set_ground(
                    0,
                    x,
                    z,
                    GroundStamp {
                        shape: TerrainOverlayShape::PLAIN,
                        rotation: 0,
                        texture: -1,
                        height_sw: 2000,
                        height_se: 2000,
                        height_ne: 2000,
                        height_nw: 2000,
                        colour_sw: 25700,
                        colour_se: 25700,
                        colour_ne: 25700,
                        colour_nw: 25700,
                        colour2_sw: 25700,
                        colour2_se: 25700,
                        colour2_ne: 25700,
                        colour2_nw: 25700,
                        overlay: 0,
                        underlay: 0,
                    },
                );
        }
    }
    r.area_game = Some(PixMap::new(512, 334));
    (c, r)
}

fn draw(c: &mut Client, r: &mut Renderer, gpu: bool) {
    let output = r.game_draw(c);
    if gpu {
        let FrameOutput::Texture(handle) = output else {
            panic!("GPU output required")
        };
        assert_ne!(
            handle.read_back()[138 * 765 + 260],
            0,
            "real rendered terrain required"
        );
    } else {
        assert_ne!(
            r.area_game
                .as_ref()
                .expect("area_game buffer exists")
                .pixels[134 * 512 + 256],
            0,
            "real rendered terrain required"
        );
    }
}

fn tick(c: &mut Client) {
    c.shell.latch_click();
    c.game_loop();
}

fn composed(gpu: bool, menu: bool, oblique: bool, blocked: bool) {
    let (mut c, mut r) = fixture(gpu);
    if oblique {
        // A legal game pitch uses real visibility backing, not the 2000-height
        // bypass. At pitch256 equal sin/cos project this tile's Z edges near
        // screen Y151 and123; (256,134) remains strictly inside it.
        c.cam_pitch = 256;
        c.cam_y = 1000;
        c.cam_z -= 1000;
    }
    if blocked {
        // Enclose the player. try_nearest may still succeed at the source,
        // demonstrating that emitted movement does not guarantee displacement.
        for x in 49..=51 {
            for z in 49..=51 {
                if (x, z) != (50, 50) {
                    c.collision_mut(0).block_ground(x, z);
                }
            }
        }
    }
    // Scene-local (256,134) lies strictly inside tile (50,51), translated
    // from the independently projected (1,2) oracle in tests/world.rs.
    c.shell.apply_mouse_move(260, 138);
    draw(&mut c, &mut r, gpu); // real render-time build_minimenu, BEFORE input
    assert_eq!(c.menu_num_entries, 2);
    assert_eq!(c.menu_action[1], MiniMenuAction::WALK);
    c.shell.apply_mouse_down(if menu { 2 } else { 1 }, 260, 138);
    tick(&mut c);
    if menu {
        assert!(c.is_menu_open);
        assert!(!c.world.as_deref().expect("client has a loaded world").click);
        draw(&mut c, &mut r, gpu);
        // Select the real top menu row; WALK must use the saved ground
        // coordinates, not this different row-selection position.
        let x = c.menu_x + 5 + 4;
        let y = c.menu_y + 31 + 4;
        c.shell.apply_mouse_move(x, y);
        c.shell.apply_mouse_down(1, x, y);
        tick(&mut c);
        assert!(!c.is_menu_open);
    }
    assert!(
        c.world.as_deref().expect("client has a loaded world").click,
        "input must arm terrain picking"
    );
    assert_eq!(
        (
            c.world
                .as_deref()
                .expect("client has a loaded world")
                .click_x,
            c.world
                .as_deref()
                .expect("client has a loaded world")
                .click_y
        ),
        (256, 134)
    );
    assert_eq!(
        c.world
            .as_deref()
            .expect("client has a loaded world")
            .ground_x,
        -1,
        "no synthetic ground answer"
    );
    let before = c.out.pos; // retain real click telemetry; no buffer reset
    draw(&mut c, &mut r, gpu);
    assert_eq!(
        (
            c.world
                .as_deref()
                .expect("client has a loaded world")
                .ground_x,
            c.world
                .as_deref()
                .expect("client has a loaded world")
                .ground_z
        ),
        (50, 51)
    );
    assert!(!c.world.as_deref().expect("client has a loaded world").click);
    assert_eq!(
        c.out.pos, before,
        "render must defer movement to simulation"
    );
    c.shell.apply_mouse_up();
    tick(&mut c);
    // Primary J10163-10181: opcode234, length5, run0, p2 X then p2 Z.
    // Only a wall-clock NO_TIMEOUT (181) may follow the movement frame, when
    // the render above takes longer than the production idle interval.
    const NO_TIMEOUT: u8 = 181;
    let destination_z = if blocked { 50 } else { 51 };
    let movement = [234, 5, 0, 0, 50, 0, destination_z];
    let movement_end = before + movement.len();
    assert!(
        c.out.pos >= movement_end,
        "movement packet missing from {:?}",
        &c.out.data()[before..c.out.pos]
    );
    assert_eq!(&c.out.data()[before..movement_end], &movement);
    assert!(
        c.out.data()[movement_end..c.out.pos]
            .iter()
            .all(|&b| b == NO_TIMEOUT),
        "only NO_TIMEOUT may follow the movement frame: {:?}",
        &c.out.data()[before..c.out.pos]
    );
    assert_eq!(c.try_move_nearest, i32::from(blocked));
    eprintln!(
        "gpu={gpu} menu={menu} oblique={oblique} blocked={blocked}: picked (50,51), emitted {:?}",
        &c.out.data()[before..c.out.pos]
    );
    assert_eq!(
        c.world
            .as_deref()
            .expect("client has a loaded world")
            .ground_x,
        -1
    );
    assert_eq!(c.cross_mode, 1);
    let after_movement = c.out.pos;
    draw(&mut c, &mut r, gpu);
    tick(&mut c);
    assert!(
        c.out.data()[after_movement..c.out.pos]
            .iter()
            .all(|&b| b == NO_TIMEOUT),
        "no repeat movement without new mouse-down: {:?}",
        &c.out.data()[after_movement..c.out.pos]
    );
}

#[test]
fn cpu_ground_input_composed() {
    for menu in [false, true] {
        composed(false, menu, false, false);
        composed(false, menu, true, false);
        composed(false, menu, true, true);
    }
}

#[test]
fn ground_trace_receipt() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "cpu_ground_input_composed", "--nocapture"])
        .env("CLIENT_289_GROUND_TRACE", "1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let log = String::from_utf8(output.stderr).unwrap();
    for stage in [
        "input",
        "latch",
        "walk_arm",
        "post_render",
        "source",
        "movement",
        "route",
        "write",
        "complete",
    ] {
        assert!(
            log.contains(&format!("stage={stage} ")),
            "missing {stage}: {log}"
        );
    }
    assert!(log.contains("nearest=1"), "source fallback must be visible");
    assert_eq!(log.matches("stage=complete ").count(), 6);
    assert_eq!(log.matches("stage=walk_arm ").count(), 6);
    assert_eq!(log.matches("stage=movement ").count(), 6);
    assert_eq!(log.matches("reason=no_stream_write ").count(), 6);
    assert!(log.contains("abs_x=50 abs_z=50"));
    assert!(log.contains("abs_x=50 abs_z=51"));
    for value in [None, Some("0"), Some("true")] {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "cpu_ground_input_composed", "--nocapture"]);
        if let Some(value) = value {
            cmd.env("CLIENT_289_GROUND_TRACE", value);
        } else {
            cmd.env_remove("CLIENT_289_GROUND_TRACE");
        }
        let output = cmd.output().unwrap();
        assert!(output.status.success());
        assert!(!String::from_utf8(output.stderr)
            .unwrap()
            .contains("ground289"));
    }
    for (test, expected) in [
        ("trace_no_pick_control", Some("reason=no_pick_first_render")),
        ("trace_pending_control", Some("reason=no_walk_selected")),
        (
            "trace_missing_latch_control",
            Some("reason=no_latched_input"),
        ),
        ("trace_r274_control", None),
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("CLIENT_289_GROUND_TRACE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{test}: {:?}", output);
        let log = String::from_utf8(output.stderr).unwrap();
        if let Some(expected) = expected {
            assert!(log.contains(expected), "{log}");
            assert_eq!(log.matches("stage=complete ").count(), 1);
            assert!(!log.contains("stage=movement "));
        } else {
            assert!(!log.contains("ground289"));
        }
        assert!(!log.contains("PRIVATE_SENTINEL"));
    }
}

#[test]
fn trace_no_pick_control() {
    let (mut c, mut r) = fixture(false);
    c.shell.apply_mouse_move(20, 20);
    r.game_draw(&mut c);
    c.shell.apply_mouse_down(1, 20, 20);
    tick(&mut c);
    assert!(c.world.as_deref().unwrap().click);
    r.game_draw(&mut c);
    assert_eq!(c.world.as_deref().unwrap().ground_x, -1);
    for _ in 0..3 {
        tick(&mut c);
        r.game_draw(&mut c);
    }
}

#[test]
fn trace_pending_control() {
    let (mut c, mut r) = fixture(false);
    c.shell.apply_mouse_move(260, 138);
    r.game_draw(&mut c);
    c.tut_com_message = Some("PRIVATE_SENTINEL".into());
    c.shell.apply_mouse_down(1, 260, 138);
    tick(&mut c);
    assert!(c.tut_com_message.is_none());
    assert!(!c.world.as_deref().unwrap().click);
}

#[test]
fn trace_missing_latch_control() {
    let (mut c, mut r) = fixture(false);
    tick(&mut c); // enter ingame observation lifetime, before mouse-down
    c.shell.apply_mouse_move(260, 138);
    draw(&mut c, &mut r, false);
    c.shell.apply_mouse_down(1, 260, 138);
    c.game_loop(); // deliberately omit latch, never fake its answer
    assert!(!c.world.as_deref().unwrap().click);
}

#[test]
fn trace_r274_control() {
    let (mut c, mut r) = fixture_revision(false, ClientRevision::R274);
    c.shell.apply_mouse_move(260, 138);
    draw(&mut c, &mut r, false);
    c.shell.apply_mouse_down(1, 260, 138);
    tick(&mut c);
    assert!(c.world.as_deref().unwrap().click);
    draw(&mut c, &mut r, false);
    let before = c.out.pos;
    tick(&mut c);
    assert!(c.out.pos > before);
    assert_eq!(c.world.as_deref().unwrap().ground_x, -1);
}

#[test]
#[ignore = "requires actual GPU adapter; invoke explicitly with --ignored"]
fn gpu_ground_input_composed() {
    for menu in [false, true] {
        composed(true, menu, false, false);
        composed(true, menu, true, false);
        composed(true, menu, true, true);
    }
}
