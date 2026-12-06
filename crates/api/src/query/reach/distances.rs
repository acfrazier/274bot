use super::cache::ArrivalStepCache;
use super::*;

/// Shared geometry for the reverse and outside floods: cache borrow, side,
/// dense/paged neighbour offsets and the directed-edge bit inverse.
struct ReverseContext<'a, 'b, C>
where
    C: Fn(WorldTile) -> Option<i32>,
{
    cache: &'a ArrivalStepCache<'b, C>,
    side: usize,
    offsets: [isize; 8],
    inverse: [usize; 8],
}

impl<'a, 'b, C> ReverseContext<'a, 'b, C>
where
    C: Fn(WorldTile) -> Option<i32>,
{
    fn new(cache: &'a ArrivalStepCache<'b, C>) -> Self {
        let side = cache.side;
        Self {
            cache,
            side,
            offsets: DIRS.map(|(dx, dz)| dx as isize * side as isize + dz as isize),
            inverse: [1, 0, 3, 2, 7, 6, 5, 4],
        }
    }

    fn dense_flags(&self, x: i32, z: i32) -> Option<i32> {
        self.cache.flags[x as usize * self.side + z as usize]
    }
}

/// Mutable flood storage: distances, queues, connectivity and boundary seeds.
struct ReverseFloodState {
    depth: Vec<u32>,
    queue: Vec<usize>,
    connected: Vec<bool>,
    extra: Vec<usize>,
    boundary_seeds: Vec<usize>,
    boundary: u32,
}

impl ReverseFloodState {
    async fn new<const BOXED: bool, Y: ArrivalYield>(
        cache: &ArrivalStepCache<'_, impl Fn(WorldTile) -> Option<i32>>,
        seeds: &[usize],
        yield_unit: &mut Y,
    ) -> Self {
        let cells = cache.flags.len();
        let mut depth = arrival_filled_vec(cells, u32::MAX, yield_unit).await;
        let mut queue = Vec::with_capacity(cells.max(seeds.len()));
        let mut connected = if BOXED {
            Vec::new()
        } else {
            arrival_filled_vec(cells, false, yield_unit).await
        };
        let extra = if BOXED {
            Vec::new()
        } else {
            Vec::with_capacity(cells)
        };
        let boundary_seeds = Vec::with_capacity(if BOXED {
            0
        } else {
            cache.side.saturating_sub(1) * 4
        });
        for &seed in seeds {
            depth[seed] = 0;
            queue.push(seed);
            if !BOXED {
                connected[seed] = true;
            }
            yield_unit.yield_unit().await;
        }
        Self {
            depth,
            queue,
            connected,
            extra,
            boundary_seeds,
            boundary: u32::MAX,
        }
    }
}

/// Reverse directed distances, either in the prepared radius box or in the
/// larger flag cache. The shortest boundary distance lower-bounds every path
/// that might enter the cache from unknown outside collision.
pub(super) async fn arrival_distances<const BOXED: bool, Y: ArrivalYield>(
    cache: &ArrivalStepCache<'_, impl Fn(WorldTile) -> Option<i32>>,
    seeds: &[usize],
    yield_unit: &mut Y,
) -> (Vec<u32>, u32, Vec<bool>, Vec<u32>) {
    let ctx = ReverseContext::new(cache);
    let mut state = ReverseFloodState::new::<BOXED, _>(cache, seeds, yield_unit).await;
    reverse_flood_loop::<BOXED, _, _>(&ctx, &mut state, yield_unit).await;
    let outside = if BOXED || state.boundary == u32::MAX {
        Vec::new()
    } else {
        arrival_outside_distances(cache, &state.depth, &state.boundary_seeds, yield_unit).await
    };
    weak_closure_flood(&ctx, &mut state, yield_unit).await;
    (state.depth, state.boundary, state.connected, outside)
}

async fn reverse_flood_loop<const BOXED: bool, Y: ArrivalYield, C: Fn(WorldTile) -> Option<i32>>(
    ctx: &ReverseContext<'_, '_, C>,
    state: &mut ReverseFloodState,
    yield_unit: &mut Y,
) {
    let mut head = 0;
    while head < state.queue.len() {
        let index = state.queue[head];
        head += 1;
        let (x, z) = ((index / ctx.side) as i32, (index % ctx.side) as i32);
        let on_boundary = x == 0 || z == 0 || x + 1 == ctx.side as i32 || z + 1 == ctx.side as i32;
        if on_boundary {
            state.boundary = state.boundary.min(state.depth[index]);
            if !BOXED {
                state.boundary_seeds.push(index);
            }
        }
        reverse_expand::<BOXED, C>(ctx, state, index, on_boundary);
        yield_unit.yield_unit().await;
    }
}

fn reverse_expand<const BOXED: bool, C: Fn(WorldTile) -> Option<i32>>(
    ctx: &ReverseContext<'_, '_, C>,
    state: &mut ReverseFloodState,
    index: usize,
    on_boundary: bool,
) {
    let flags = |x: i32, z: i32| ctx.dense_flags(x, z);
    let (x, z) = ((index / ctx.side) as i32, (index % ctx.side) as i32);
    for (bit, &(dx, dz)) in DIRS.iter().enumerate() {
        if on_boundary {
            let (px, pz) = (x + dx, z + dz);
            if px < 0 || pz < 0 || px >= ctx.side as i32 || pz >= ctx.side as i32 {
                continue;
            }
        }
        let predecessor = index.wrapping_add_signed(ctx.offsets[bit]);
        if state.depth[predecessor] != u32::MAX
            || !ctx.cache.walkable(predecessor)
            || (BOXED && !ctx.cache.prepared(predecessor))
        {
            continue;
        }
        let allowed = if ctx.cache.prepared(predecessor) {
            ctx.cache.step(predecessor) & (1 << ctx.inverse[bit]) != 0
        } else {
            can_step_local(&flags, x + dx, z + dz, -dx, -dz)
        };
        if allowed {
            state.depth[predecessor] = state.depth[index] + 1;
            state.queue.push(predecessor);
            if !BOXED {
                state.connected[predecessor] = true;
            }
        } else if !BOXED && !state.connected[predecessor] && can_step_local(&flags, x, z, dx, dz) {
            state.connected[predecessor] = true;
            state.extra.push(predecessor);
        }
    }
}

/// Reverse reach alone omits forward-only dead ends. Include their weak
/// closure before using this set as a vertex-count upper bound.
async fn weak_closure_flood<Y: ArrivalYield, C: Fn(WorldTile) -> Option<i32>>(
    ctx: &ReverseContext<'_, '_, C>,
    state: &mut ReverseFloodState,
    yield_unit: &mut Y,
) {
    let mut head = 0;
    while head < state.extra.len() {
        let index = state.extra[head];
        head += 1;
        if state.depth[index] != u32::MAX {
            continue;
        }
        weak_closure_expand(ctx, state, index);
        yield_unit.yield_unit().await;
    }
}

fn weak_closure_expand<C: Fn(WorldTile) -> Option<i32>>(
    ctx: &ReverseContext<'_, '_, C>,
    state: &mut ReverseFloodState,
    index: usize,
) {
    let flags = |x: i32, z: i32| ctx.dense_flags(x, z);
    let (x, z) = ((index / ctx.side) as i32, (index % ctx.side) as i32);
    for (bit, &(dx, dz)) in DIRS.iter().enumerate() {
        let (nx, nz) = (x + dx, z + dz);
        if nx < 0 || nz < 0 || nx >= ctx.side as i32 || nz >= ctx.side as i32 {
            continue;
        }
        let next = nx as usize * ctx.side + nz as usize;
        if !state.connected[next]
            && ctx.cache.walkable(next)
            && ((if ctx.cache.prepared(index) {
                ctx.cache.step(index) & (1 << bit) != 0
            } else {
                can_step_local(&flags, x, z, dx, dz)
            }) || (if ctx.cache.prepared(next) {
                ctx.cache.step(next) & (1 << ctx.inverse[bit]) != 0
            } else {
                can_step_local(&flags, nx, nz, -dx, -dz)
            }))
        {
            state.connected[next] = true;
            state.extra.push(next);
        }
    }
}

/// Geometry for the outside flood: cache borrow, dense box side, contour span
/// and length, neighbour offsets and the directed-edge bit inverse.
struct OutsideContext<'a, 'b, C>
where
    C: Fn(WorldTile) -> Option<i32>,
{
    cache: &'a ArrivalStepCache<'b, C>,
    side: usize,
    cells: usize,
    span: usize,
    contour_len: usize,
    offsets: [isize; 8],
    inverse: [usize; 8],
}

impl<'a, 'b, C> OutsideContext<'a, 'b, C>
where
    C: Fn(WorldTile) -> Option<i32>,
{
    fn new(cache: &'a ArrivalStepCache<'b, C>) -> Self {
        let side = cache.side;
        let cells = cache.flags.len();
        let span = side + 1;
        Self {
            cache,
            side,
            cells,
            span,
            contour_len: span * 4,
            offsets: DIRS.map(|(dx, dz)| dx as isize * side as isize + dz as isize),
            inverse: [1, 0, 3, 2, 7, 6, 5, 4],
        }
    }

    fn dense_flags(&self, x: i32, z: i32) -> Option<i32> {
        self.cache.flags[x as usize * self.side + z as usize]
    }

    fn contour_index(&self, x: i32, z: i32) -> usize {
        if x == -1 && z < self.side as i32 {
            (z + 1) as usize
        } else if z == self.side as i32 && x < self.side as i32 {
            self.span + (x + 1) as usize
        } else if x == self.side as i32 && z > -1 {
            self.span * 2 + (self.side as i32 - z) as usize
        } else {
            self.span * 3 + (self.side as i32 - x) as usize
        }
    }

    fn in_box(&self, nx: i32, nz: i32) -> bool {
        nx >= 0 && nz >= 0 && nx < self.side as i32 && nz < self.side as i32
    }
}

/// Mutable outside-flood storage: distances, contour ring, merged queue and
/// the two queue heads.
struct OutsideState {
    outside: Vec<u32>,
    contour: Vec<u32>,
    queue: Vec<usize>,
    seed_head: usize,
    head: usize,
}

impl OutsideState {
    async fn new<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
        ctx: &OutsideContext<'_, '_, C>,
        yield_unit: &mut Y,
    ) -> Self {
        let outside = arrival_filled_vec(ctx.cells, u32::MAX, yield_unit).await;
        let contour = arrival_filled_vec(ctx.contour_len, u32::MAX, yield_unit).await;
        let queue = Vec::with_capacity(ctx.cells.saturating_add(ctx.contour_len));
        Self {
            outside,
            contour,
            queue,
            seed_head: 0,
            head: 0,
        }
    }

    /// Merge the distance-ordered boundary seeds with the unit-edge FIFO.
    /// Reverse BFS recorded boundary seeds in distance order. Merging those
    /// events with this unit-edge FIFO avoids a weighted priority queue.
    fn next_source<C: Fn(WorldTile) -> Option<i32>>(
        &mut self,
        ctx: &OutsideContext<'_, '_, C>,
        depth: &[u32],
        boundary_seeds: &[usize],
    ) -> (usize, bool, u32) {
        let seed_depth = boundary_seeds
            .get(self.seed_head)
            .map_or(u32::MAX, |&index| depth[index]);
        let queued_depth = self.queue.get(self.head).map_or(u32::MAX, |&index| {
            if index < ctx.cells {
                self.outside[index]
            } else {
                self.contour[index - ctx.cells]
            }
        });
        let seeded = seed_depth <= queued_depth && self.seed_head < boundary_seeds.len();
        let index = if seeded {
            let index = boundary_seeds[self.seed_head];
            self.seed_head += 1;
            index
        } else {
            let index = self.queue[self.head];
            self.head += 1;
            index
        };
        let next_depth = seed_depth.min(queued_depth).saturating_add(1);
        (index, seeded, next_depth)
    }
}

/// Collapse unknown outside collision to an open one-tile contour. Coordinate
/// clamping maps every real outside walk onto this contour without increasing
/// its length. Real directed edges remain intact inside the cache, including
/// paths that leave and re-enter several times.
pub(super) async fn arrival_outside_distances<Y: ArrivalYield>(
    cache: &ArrivalStepCache<'_, impl Fn(WorldTile) -> Option<i32>>,
    depth: &[u32],
    boundary_seeds: &[usize],
    yield_unit: &mut Y,
) -> Vec<u32> {
    let ctx = OutsideContext::new(cache);
    let mut state = OutsideState::new(&ctx, yield_unit).await;
    while state.seed_head < boundary_seeds.len() || state.head < state.queue.len() {
        let (index, seeded, next_depth) = state.next_source(&ctx, depth, boundary_seeds);
        if index >= ctx.cells {
            expand_outside_contour(&ctx, &mut state, index, next_depth);
        } else {
            expand_outside_inside(&ctx, &mut state, index, seeded, next_depth);
        }
        yield_unit.yield_unit().await;
    }
    state.outside
}

fn expand_outside_contour<C: Fn(WorldTile) -> Option<i32>>(
    ctx: &OutsideContext<'_, '_, C>,
    state: &mut OutsideState,
    index: usize,
    next_depth: u32,
) {
    let ring = index - ctx.cells;
    let offset = ring % ctx.span;
    let (x, z) = match ring / ctx.span {
        0 => (-1, offset as i32 - 1),
        1 => (offset as i32 - 1, ctx.side as i32),
        2 => (ctx.side as i32, ctx.side as i32 - offset as i32),
        _ => (ctx.side as i32 - offset as i32, -1),
    };
    record_outside_contour_edge(ctx, state, ring, offset, next_depth);
    for &(dx, dz) in &DIRS {
        let (nx, nz) = (x + dx, z + dz);
        if !ctx.in_box(nx, nz) {
            continue;
        }
        let next = nx as usize * ctx.side + nz as usize;
        if state.outside[next] == u32::MAX && ctx.cache.walkable(next) {
            state.outside[next] = next_depth;
            state.queue.push(next);
        }
    }
}

fn record_outside_contour_edge<C: Fn(WorldTile) -> Option<i32>>(
    ctx: &OutsideContext<'_, '_, C>,
    state: &mut OutsideState,
    ring: usize,
    offset: usize,
    next_depth: u32,
) {
    for next in [
        (ring + ctx.contour_len - 1) % ctx.contour_len,
        (ring + 1) % ctx.contour_len,
        if offset == 1 {
            (ring + ctx.contour_len - 2) % ctx.contour_len
        } else if offset + 1 == ctx.span {
            (ring + 2) % ctx.contour_len
        } else {
            ring
        },
    ] {
        if state.contour[next] == u32::MAX {
            state.contour[next] = next_depth;
            state.queue.push(ctx.cells + next);
        }
    }
}

fn expand_outside_inside<C: Fn(WorldTile) -> Option<i32>>(
    ctx: &OutsideContext<'_, '_, C>,
    state: &mut OutsideState,
    index: usize,
    seeded: bool,
    next_depth: u32,
) {
    let flags = |x: i32, z: i32| ctx.dense_flags(x, z);
    let (x, z) = ((index / ctx.side) as i32, (index % ctx.side) as i32);
    let on_boundary = x == 0 || z == 0 || x + 1 == ctx.side as i32 || z + 1 == ctx.side as i32;
    for (bit, &(dx, dz)) in DIRS.iter().enumerate() {
        if on_boundary {
            let (nx, nz) = (x + dx, z + dz);
            if !ctx.in_box(nx, nz) {
                mark_outside_contour_overflow(ctx, state, nx, nz, next_depth);
                continue;
            }
        }
        if !seeded {
            let predecessor = index.wrapping_add_signed(ctx.offsets[bit]);
            if state.outside[predecessor] != u32::MAX || !ctx.cache.walkable(predecessor) {
                continue;
            }
            let allowed = if ctx.cache.prepared(predecessor) {
                ctx.cache.step(predecessor) & (1 << ctx.inverse[bit]) != 0
            } else {
                can_step_local(&flags, x + dx, z + dz, -dx, -dz)
            };
            if allowed {
                state.outside[predecessor] = next_depth;
                state.queue.push(predecessor);
            }
        }
    }
}

/// A seed denotes a known inside-only goal path. Only queued vertices have
/// already crossed the contour. Boundary predecessors have no prepared
/// dense-window mask, so they are read just as the inside-only BFS reads them.
fn mark_outside_contour_overflow<C: Fn(WorldTile) -> Option<i32>>(
    ctx: &OutsideContext<'_, '_, C>,
    state: &mut OutsideState,
    nx: i32,
    nz: i32,
    next_depth: u32,
) {
    let next = ctx.contour_index(nx, nz);
    if state.contour[next] == u32::MAX {
        state.contour[next] = next_depth;
        state.queue.push(ctx.cells + next);
    }
}
