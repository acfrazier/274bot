use super::cache::ArrivalStepCache;
use super::*;

pub(super) struct WindowReachScratch {
    dense_marks: Vec<u64>,
    page_marks: Vec<[u64; WINDOW_MARK_WORDS]>,
    queue: Vec<usize>,
}

impl WindowReachScratch {
    pub(super) async fn new<Y: ArrivalYield>(
        dense_cells: usize,
        page_capacity: usize,
        queue_capacity: usize,
        yield_unit: &mut Y,
    ) -> Self {
        let dense_marks =
            arrival_filled_vec(dense_cells.div_ceil(u64::BITS as usize), 0u64, yield_unit).await;
        Self {
            dense_marks,
            page_marks: Vec::with_capacity(page_capacity),
            queue: Vec::with_capacity(queue_capacity),
        }
    }

    async fn insert<Y: ArrivalYield>(
        &mut self,
        index: usize,
        dense_cells: usize,
        yield_unit: &mut Y,
    ) -> bool {
        if index < dense_cells {
            let word = &mut self.dense_marks[index / u64::BITS as usize];
            let bit = 1 << (index % u64::BITS as usize);
            let fresh = *word & bit == 0;
            *word |= bit;
            return fresh;
        }
        let offset = index - dense_cells;
        let page_slot = offset / ARRIVAL_PAGE_CELLS;
        while self.page_marks.len() <= page_slot {
            self.page_marks.push([0; WINDOW_MARK_WORDS]);
            yield_unit.yield_unit().await;
        }
        let local = offset % ARRIVAL_PAGE_CELLS;
        let word = &mut self.page_marks[page_slot][local / u64::BITS as usize];
        let bit = 1 << (local % u64::BITS as usize);
        let fresh = *word & bit == 0;
        *word |= bit;
        fresh
    }

    fn clear_mark(&mut self, index: usize, dense_cells: usize) {
        if index < dense_cells {
            self.dense_marks[index / u64::BITS as usize] &= !(1 << (index % u64::BITS as usize));
            return;
        }
        let offset = index - dense_cells;
        let page_slot = offset / ARRIVAL_PAGE_CELLS;
        let local = offset % ARRIVAL_PAGE_CELLS;
        self.page_marks[page_slot][local / u64::BITS as usize] &=
            !(1 << (local % u64::BITS as usize));
    }
}

/// Window flood state: dequeue target, adjacent goal set, step budget and
/// dense cell count for the shared mark scratch.
#[derive(Clone, Copy)]
struct WindowFlood<'a> {
    index: usize,
    goals: &'a [usize],
    budget: usize,
    dense_cells: usize,
}

#[inline]
async fn window_reach<const ADJACENT: bool, Y: ArrivalYield>(
    cache: &mut ArrivalStepCache<'_, impl Fn(WorldTile) -> Option<i32>>,
    scratch: &mut WindowReachScratch,
    flood: WindowFlood<'_>,
    yield_unit: &mut Y,
) -> (bool, usize) {
    let side = cache.side as isize;
    let offsets = [-side, side, -1, 1, -side - 1, side - 1, -side + 1, side + 1];
    let mut head = 0;
    while head < scratch.queue.len() {
        let index = scratch.queue[head];
        if index == flood.index || (ADJACENT && flood.goals.contains(&index)) {
            return (true, head);
        }
        if head >= flood.budget {
            return (false, head);
        }
        let Some(mask) = cache.mask(index) else {
            break;
        };
        head += 1;
        for (bit, &offset) in offsets.iter().enumerate() {
            if mask & (1 << bit) != 0 {
                let next = index.wrapping_add_signed(offset);
                if scratch.insert(next, cache.flags.len(), yield_unit).await {
                    scratch.queue.push(next);
                }
            }
        }
        yield_unit.yield_unit().await;
    }
    (false, head)
}

/// Exact forward dequeue order over cached steps, continuing through lazy
/// dense pages outside the window. Its boundary never becomes a collision wall.
pub(super) struct WindowArrivalProbe<'cache, 'input, C> {
    pub(super) cache: &'cache mut ArrivalStepCache<'input, C>,
    pub(super) goals: &'cache [usize],
    pub(super) base: WorldTile,
    pub(super) side: usize,
    pub(super) scratch: WindowReachScratch,
}

impl<C: Fn(WorldTile) -> Option<i32>> WindowArrivalProbe<'_, '_, C> {
    pub(super) async fn can_reach_from<const ADJACENT: bool, Y: ArrivalYield>(
        &mut self,
        origin: WorldTile,
        destination: WorldTile,
        budget: usize,
        yield_unit: &mut Y,
    ) -> bool {
        if origin.level != destination.level
            || (!ADJACENT && !self.walkable(destination) && origin != destination)
        {
            return false;
        }
        let x = origin.x - self.base.x;
        let z = origin.z - self.base.z;
        if x < 0 || z < 0 || x >= self.side as i32 || z >= self.side as i32 {
            return self
                .probe_outside_box((origin, destination), budget, ADJACENT, yield_unit)
                .await;
        }
        let start = x as usize * self.side + z as usize;
        if !self.probeable(origin) {
            return false;
        }
        let target_x = destination.x - self.base.x;
        let target_z = destination.z - self.base.z;
        let flood = WindowFlood {
            index: target_x as usize * self.side + target_z as usize,
            goals: self.goals,
            budget,
            dense_cells: self.cache.flags.len(),
        };
        self.scratch.queue.push(start);
        self.scratch
            .insert(start, flood.dense_cells, yield_unit)
            .await;
        let (arrived, head) = if ADJACENT {
            window_reach::<true, _>(self.cache, &mut self.scratch, flood, yield_unit).await
        } else {
            window_reach::<false, _>(self.cache, &mut self.scratch, flood, yield_unit).await
        };
        if arrived || head >= flood.budget || head == self.scratch.queue.len() {
            self.clear_scratch(flood.dense_cells, yield_unit).await;
            return arrived;
        }
        self.drain_window_flood::<ADJACENT, _>(flood, head, yield_unit)
            .await
    }

    async fn probe_outside_box<Y: ArrivalYield>(
        &mut self,
        arrival: (WorldTile, WorldTile),
        budget: usize,
        adjacent: bool,
        yield_unit: &mut Y,
    ) -> bool {
        let (origin, destination) = arrival;
        let flags = |lx: i32, lz: i32| {
            (self.cache.collision_at)(WorldTile {
                x: lx,
                z: lz,
                level: origin.level,
            })
        };
        let capacity = budget.saturating_mul(8).saturating_add(1);
        let mut scratch = ReachScratch::with_capacity(capacity);
        let reach = LocalReach {
            flags: &flags,
            from: (origin.x, origin.z),
            to: (destination.x, destination.z),
            max_steps: budget as u32,
            adjacent_ok: adjacent,
        };
        let arrived = can_reach_local_cooperative(&reach, &mut scratch, yield_unit).await;
        clear_reach_scratch(&mut scratch, yield_unit).await;
        arrived
    }

    async fn drain_window_flood<const ADJACENT: bool, Y: ArrivalYield>(
        &mut self,
        flood: WindowFlood<'_>,
        mut head: usize,
        yield_unit: &mut Y,
    ) -> bool {
        while head < self.scratch.queue.len() {
            let index = self.scratch.queue[head];
            if index == flood.index || (ADJACENT && flood.goals.contains(&index)) {
                self.clear_scratch(flood.dense_cells, yield_unit).await;
                return true;
            }
            if head >= flood.budget {
                self.clear_scratch(flood.dense_cells, yield_unit).await;
                return false;
            }
            head += 1;
            let mut mask = self.cache.forward_mask(index);
            while mask != 0 {
                let bit = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let next = self.cache.neighbor(index, bit);
                if self
                    .scratch
                    .insert(next, flood.dense_cells, yield_unit)
                    .await
                {
                    self.scratch.queue.push(next);
                }
            }
            yield_unit.yield_unit().await;
        }
        self.clear_scratch(flood.dense_cells, yield_unit).await;
        false
    }

    async fn clear_scratch<Y: ArrivalYield>(&mut self, dense_cells: usize, yield_unit: &mut Y) {
        for position in 0..self.scratch.queue.len() {
            let index = self.scratch.queue[position];
            self.scratch.clear_mark(index, dense_cells);
            yield_unit.yield_unit().await;
        }
        self.scratch.queue.clear();
    }

    pub(super) fn walkable(&self, tile: WorldTile) -> bool {
        flags_open((self.cache.collision_at)(tile), CollisionFlag::SQ_BLOCKED)
    }

    pub(super) fn probeable(&self, tile: WorldTile) -> bool {
        (self.cache.collision_at)(tile).is_some()
    }
}
