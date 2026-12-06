//! The path camera: sampled yaw and eased orbit follow for nav-debug paint.

use super::*;

pub(in crate::session) fn camera_path_yaw(
    world: &NavWorld,
    route: Option<WalkRoutePath<'_>>,
    here: Option<WorldTile>,
) -> Option<i32> {
    const LOOK_AHEAD: usize = 12;
    let here = here?;
    let route = route.and_then(|route| route_view_for_paint(world, route))?;
    let first_leg = first_remaining_leg(route, Some(here));
    let mut tiles = [here; LOOK_AHEAD + 1];
    let mut transport = [false; LOOK_AHEAD + 1];
    let mut length = 0usize;
    let mut found_here = false;
    visit_remaining_path_tiles(route, Some(here), first_leg, |_, tile, hop| {
        if !found_here {
            if tile == here {
                found_here = true;
                tiles[0] = tile;
                transport[0] = hop;
                length = 1;
            }
        } else if length < tiles.len() {
            tiles[length] = tile;
            transport[length] = hop;
            length += 1;
        }
        Ok(())
    })
    .ok()?;
    found_here.then(|| {
        nav_planner::camera::path_facing_yaw(
            here,
            &tiles[..length],
            &transport[..length],
            LOOK_AHEAD,
        )
    })?
}

/// Ease orbit yaw toward the remaining path (host-write, no client opcode).
/// Desired heading is held until it moves ≥ `TARGET_RETARGET_MIN` so a
/// corridor does not twitch; ease velocity is ours, not the keycam field
/// (`follow_camera` would double-integrate it).
pub(in crate::session) fn apply_path_camera(client: &mut Client, sampled: Option<i32>) {
    if client.shell.key_held[1] == 1 || client.shell.key_held[2] == 1 {
        return;
    }
    let Some(sampled) = sampled else {
        return;
    };
    let mut hold = PATH_CAM.lock().expect("PATH_CAM lock is never poisoned");
    hold.desired = Some(nav_planner::camera::hold_desired(hold.desired, sampled));
    let Some(target) = hold.desired else {
        return;
    };
    let (yaw, v) = nav_planner::camera::ease_yaw(client.orbit_camera_yaw, target, hold.vel);
    hold.vel = v;
    client.orbit_camera_yaw = yaw;
    // Keycam must not also integrate our ease velocity.
    client.orbit_camera_yaw_velocity = 0;
}

struct PathCamHold {
    desired: Option<i32>,
    vel: f32,
}

static PATH_CAM: Mutex<PathCamHold> = Mutex::new(PathCamHold {
    desired: None,
    vel: 0.0,
});
