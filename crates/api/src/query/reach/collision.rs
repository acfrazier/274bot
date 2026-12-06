use super::window::WindowArrivalProbe;
use super::*;

async fn collision_probe_reach<F, Y: ArrivalYield>(
    arrival: (WorldTile, WorldTile),
    options: &SceneReachOptions,
    collision_at: &F,
    scratch: &mut ReachScratch,
    yield_unit: &mut Y,
) -> bool
where
    F: Fn(WorldTile) -> Option<i32>,
{
    let (origin, destination) = arrival;
    if origin.level != destination.level
        || (!options.adjacent_ok
            && !flags_open(collision_at(destination), CollisionFlag::SQ_BLOCKED)
            && origin != destination)
    {
        return false;
    }
    let flags = |x, z| {
        collision_at(WorldTile {
            x,
            z,
            level: origin.level,
        })
    };
    let reach = LocalReach {
        flags: &flags,
        from: (origin.x, origin.z),
        to: (destination.x, destination.z),
        max_steps: options.max_steps.unwrap_or(400),
        adjacent_ok: options.adjacent_ok,
    };
    can_reach_local_cooperative(&reach, scratch, yield_unit).await
}

/// Guard phase shared by the cooperative arrival predicates: `None` means
/// "not arrived regardless of path"; `Some` carries the box distance and the
/// checked radius.
fn arrival_guard(me: WorldTile, destination: WorldTile, radius: i32) -> Option<(u32, u32)> {
    if me.level != destination.level {
        return None;
    }
    let distance =
        me.x.abs_diff(destination.x)
            .max(me.z.abs_diff(destination.z));
    let Ok(radius) = u32::try_from(radius) else {
        return None;
    };
    if distance > radius {
        return None;
    }
    Some((distance, radius))
}

async fn is_arrived_collision_cooperative<F, Y: ArrivalYield>(
    arrival: (WorldTile, WorldTile),
    radius: i32,
    collision_at: &F,
    scratch: &mut ReachScratch,
    yield_unit: &mut Y,
) -> bool
where
    F: Fn(WorldTile) -> Option<i32>,
{
    let (me, destination) = arrival;
    let Some((distance, radius)) = arrival_guard(me, destination, radius) else {
        return false;
    };
    if distance == 0 {
        return true;
    }
    collision_arrival_tail(arrival, radius, collision_at, scratch, yield_unit).await
}

async fn collision_arrival_tail<F, Y: ArrivalYield>(
    arrival: (WorldTile, WorldTile),
    radius: u32,
    collision_at: &F,
    scratch: &mut ReachScratch,
    yield_unit: &mut Y,
) -> bool
where
    F: Fn(WorldTile) -> Option<i32>,
{
    let (_, destination) = arrival;
    let side = u64::from(radius).saturating_mul(2).saturating_add(1);
    let max_steps = u32::try_from(side.saturating_mul(side)).unwrap_or(u32::MAX);
    let strict = SceneReachOptions {
        max_steps: Some(max_steps),
        adjacent_ok: false,
    };
    if collision_probe_reach(arrival, &strict, collision_at, scratch, yield_unit).await {
        return true;
    }
    if flags_open(collision_at(destination), CollisionFlag::SQ_BLOCKED) {
        return false;
    }
    if collision_at(destination).is_none() {
        return true;
    }
    let adjacent = SceneReachOptions {
        max_steps: Some(max_steps),
        adjacent_ok: true,
    };
    collision_probe_reach(arrival, &adjacent, collision_at, scratch, yield_unit).await
}

pub(super) async fn is_arrived_window_cooperative<Y: ArrivalYield>(
    me: WorldTile,
    destination: WorldTile,
    radius: i32,
    probe: &mut WindowArrivalProbe<'_, '_, impl Fn(WorldTile) -> Option<i32>>,
    yield_unit: &mut Y,
) -> bool {
    let Some((distance, radius)) = arrival_guard(me, destination, radius) else {
        return false;
    };
    if distance == 0 {
        return true;
    }
    window_arrival_tail(me, destination, radius, probe, yield_unit).await
}

async fn window_arrival_tail<Y: ArrivalYield>(
    me: WorldTile,
    destination: WorldTile,
    radius: u32,
    probe: &mut WindowArrivalProbe<'_, '_, impl Fn(WorldTile) -> Option<i32>>,
    yield_unit: &mut Y,
) -> bool {
    let side = u64::from(radius) * 2 + 1;
    let max_steps = u32::try_from(side.saturating_mul(side)).unwrap_or(u32::MAX) as usize;
    if probe
        .can_reach_from::<false, _>(me, destination, max_steps, yield_unit)
        .await
    {
        return true;
    }
    if probe.walkable(destination) {
        return false;
    }
    !probe.probeable(destination)
        || probe
            .can_reach_from::<true, _>(me, destination, max_steps, yield_unit)
            .await
}

pub(super) async fn retain_arrival_with_collision<F, Y: ArrivalYield>(
    candidates: &mut Vec<WorldTile>,
    destination: WorldTile,
    radius: i32,
    collision_at: &F,
    yield_unit: &mut Y,
) where
    F: Fn(WorldTile) -> Option<i32>,
{
    if candidates.is_empty() {
        return;
    }
    let side = u64::from(u32::try_from(radius).unwrap_or_default()) * 2 + 1;
    let budget = u32::try_from(side.saturating_mul(side)).unwrap_or(u32::MAX) as usize;
    let mut scratch = ReachScratch::with_capacity(budget.saturating_mul(8).saturating_add(1));
    let original_len = candidates.len();
    let mut write = 0;
    for read in 0..original_len {
        let tile = candidates[read];
        if is_arrived_collision_cooperative(
            (tile, destination),
            radius,
            collision_at,
            &mut scratch,
            yield_unit,
        )
        .await
        {
            candidates[write] = tile;
            write += 1;
        }
        yield_unit.yield_unit().await;
    }
    clear_reach_scratch(&mut scratch, yield_unit).await;
    candidates.truncate(write);
}
