#[path = "isolation.rs"]
pub(crate) mod isolation;

use client::client::{ClientConfig, ClientPlayer, ClientRevision};

use client::dash3d::{GroundStamp, TerrainOverlayShape};
use client::graphics::{Pix3D, PixMap};
use client::render::backend::{FrameOutput, GpuBackend};
use client::render::Renderer;

/// Construct the real GPU backend and the cache-free 3×3 terrain fixture
/// used by `ground_input_composed`. `None` means the adapter is unavailable.
pub fn gpu_scene() -> Option<(isolation::IsolatedClient, Renderer)> {
    if crate::gpu_serial::skipped() {
        return None;
    }

    let backend = GpuBackend::try_new().ok()?;
    let mut client = isolation::IsolatedClient::with_revision(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        ClientRevision::R289,
    );
    let mut renderer = Renderer::with_backend(Box::new(backend), false);
    Pix3D::init_colour_table(0.6);
    client.ingame = true;
    client.draw = true;
    client.scene_state = 2;
    client.local_player = Some(ClientPlayer::at(50, 50));
    client.cinema_cam = true;
    client.cam_x = 50 * 128 + 64;
    client.cam_z = 50 * 128 + 64;
    client.cam_y = 0;
    client.cam_pitch = 512;
    client.cam_yaw = 0;
    client.world = Some(Box::new(client::core::World::new(
        vec![vec![vec![2000; 105]; 105]; 4],
        104,
        4,
        104,
    )));
    let world = client
        .world
        .as_deref_mut()
        .expect("fixture world was installed above");
    world.fill_base_level(0);
    for x in 49..=51 {
        for z in 49..=51 {
            world.set_ground(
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
    renderer.area_game = Some(PixMap::new(512, 334));
    Some((client, renderer))
}

/// Read the terrain pixel pinned by `ground_input_composed::draw`.
pub fn terrain_pixel(output: FrameOutput) -> i32 {
    let FrameOutput::Texture(handle) = output else {
        panic!("the actual GPU scene fixture must return a texture frame");
    };
    handle.read_back()[138 * 765 + 260]
}
