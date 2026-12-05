use super::*;

/// Legal cardinal approach stands, shared by live scenes and packed route goals.
/// A solid target is approachable only across an open wall edge; proximity on
/// the other side of a wall is not an interaction stand.
pub fn arrival_stands(
    destination: WorldTile,
    walkable: impl Fn(WorldTile) -> bool,
    collision_at: impl Fn(WorldTile) -> Option<i32>,
) -> impl Iterator<Item = WorldTile> {
    let approach = loc_approach::LocApproach {
        width: 1,
        length: 1,
        blocked_sides: 0,
    };
    let flags = move |x: i32, z: i32| {
        collision_at(WorldTile {
            x,
            z,
            level: destination.level,
        })
    };
    ORTHO.into_iter().filter_map(move |(dx, dz)| {
        let stand = WorldTile {
            x: destination.x + dx,
            z: destination.z + dz,
            level: destination.level,
        };
        let stand_flags = flags(stand.x, stand.z).unwrap_or(CollisionFlag::SQ_BLOCKED);
        (walkable(stand)
            && can_reach_adjacent_tile(&flags, destination.x, destination.z, -dx, -dz)
            && approach.can_operate(destination, stand, stand_flags))
        .then_some(stand)
    })
}

const WALL_STRAIGHT: u8 = 0;

/// A `WALL_STRAIGHT` loc's sides by angle: the facing offset, then the two
/// along-wall offsets (engine `ReachStrategy.reachWall1`).
fn straight_wall_sides(angle: u8) -> Option<[(i32, i32); 3]> {
    const WEST: u8 = 0;
    const NORTH: u8 = 1;
    const EAST: u8 = 2;
    const SOUTH: u8 = 3;

    Some(match angle {
        WEST => [(-1, 0), (0, 1), (0, -1)],
        NORTH => [(0, 1), (-1, 0), (1, 0)],
        EAST => [(1, 0), (0, 1), (0, -1)],
        SOUTH => [(0, -1), (-1, 0), (1, 0)],
        _ => return None,
    })
}

/// The tile on a `WALL_STRAIGHT` loc's angle-facing side: the doorstep across
/// the wall from the loc's own tile, from which the engine operates it.
/// `None` for other shapes or an unknown angle.
pub fn straight_wall_facing(destination: WorldTile, shape: u8, angle: u8) -> Option<WorldTile> {
    if shape != WALL_STRAIGHT {
        return None;
    }
    let [(dx, dz), _, _] = straight_wall_sides(angle)?;
    Some(WorldTile {
        x: destination.x.checked_add(dx)?,
        z: destination.z.checked_add(dz)?,
        level: destination.level,
    })
}

/// Engine `ReachStrategy.reachWall1` for `WALL_STRAIGHT`: its angle-facing
/// side is reachable across the wall; along-wall neighbours require an open
/// step into the loc tile, matching `CollisionMap.test_wall`.
pub fn straight_wall_reachable(
    from: WorldTile,
    destination: WorldTile,
    shape: u8,
    angle: u8,
    can_step: impl Fn(WorldTile, WorldTile) -> bool,
) -> bool {
    if from.level != destination.level {
        return false;
    }
    if from == destination {
        return true;
    }
    if shape != WALL_STRAIGHT {
        return false;
    }
    let at_offset = |dx: i32, dz: i32| {
        destination.x.checked_add(dx) == Some(from.x)
            && destination.z.checked_add(dz) == Some(from.z)
    };
    let Some([facing_side, along_wall_a, along_wall_b]) = straight_wall_sides(angle) else {
        return false;
    };
    at_offset(facing_side.0, facing_side.1)
        || ((at_offset(along_wall_a.0, along_wall_a.1)
            || at_offset(along_wall_b.0, along_wall_b.1))
            && can_step(from, destination))
}

/// A live door leaf offering Close is already open. Recovery may walk through
/// its passage but must never dispatch that operation to clear a route.
pub fn door_is_open<'a>(actions: impl IntoIterator<Item = &'a str>) -> bool {
    actions
        .into_iter()
        .any(|action| action.trim().eq_ignore_ascii_case("close"))
}

/// Walk arrival, shared by packed route goals, native walks and compat waits.
///
/// Same level, then Chebyshev `<= radius`; standing on `dest` arrives.
/// Otherwise, in order: exact reach arrives; a walkable but unreached dest
/// does not; an unwalkable dest arrives when it cannot be probed, or when
/// adjacent reach touches it through an open wall edge.
///
/// Both reach probes permit `(2 * radius + 1)^2` expansions: the number of
/// tiles the requested goal region can contain, saturated to the reach API's
/// budget type. Radius does not widen distance or wall tolerance.
///
/// `view` is asked only when a probe is needed (`0 < dist <= radius`).
/// Posted views read cached flood ranks in O(1), with no BFS or allocation;
/// a stale origin cannot answer either reach probe. Packed goals borrow their
/// collision surface and use the same bounded BFS as scene coordinate reach.
pub fn is_arrived<P: ArrivalProbe, V: std::ops::Deref<Target = P>>(
    me: WorldTile,
    dest: WorldTile,
    radius: i32,
    view: impl FnOnce() -> V,
) -> bool {
    let dist = me.x.abs_diff(dest.x).max(me.z.abs_diff(dest.z));
    let Ok(radius) = u32::try_from(radius) else {
        return false;
    };
    if me.level != dest.level || dist > radius {
        return false;
    }
    if dist == 0 {
        return true;
    }
    let view = view();
    let side = u64::from(radius) * 2 + 1;
    let max_steps = u32::try_from(side.saturating_mul(side)).unwrap_or(u32::MAX);
    let reach = |adjacent_ok| {
        view.can_reach_from(
            me,
            dest,
            &SceneReachOptions {
                max_steps: Some(max_steps),
                adjacent_ok,
            },
        )
    };
    if reach(false) {
        return true;
    }
    !view.walkable(dest) && (!view.probeable(dest) || reach(true))
}

/// Area arrival: the mover stands on any current-standable tile of the
/// same level within the Chebyshev `radius` of `centre`. There is no
/// path-to-centre requirement. The caller supplies the standability it
/// means: live walks pass the loaded scene's reach word, packed goals pass
/// the bake (`nav_planner::contract::CollisionView::arrived`). A negative radius
/// never arrives.
pub fn arrived_in_area(
    here: WorldTile,
    centre: WorldTile,
    radius: i32,
    standable: impl FnOnce(WorldTile) -> bool,
) -> bool {
    let Ok(radius) = u32::try_from(radius) else {
        return false;
    };
    here.level == centre.level
        && here.x.abs_diff(centre.x).max(here.z.abs_diff(centre.z)) <= radius
        && standable(here)
}
