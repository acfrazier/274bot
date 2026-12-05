use super::cache::ArrivalStepCache;
use super::*;

/// Opposite direction index for component edge symmetry.
const ARRIVAL_COMPONENT_INVERSE: [usize; 8] = [1, 0, 3, 2, 7, 6, 5, 4];

/// Mutable state for one component flood.
struct ComponentScan<'a> {
    components: &'a mut [u32],
    queue: &'a mut Vec<usize>,
    offsets: [isize; 8],
}

/// Sorting context for uncertain arrival entries.
struct UncertainOrder<'a> {
    entries: &'a mut [(usize, usize)],
    components: &'a [u32],
    side: usize,
}

impl<'a> ComponentScan<'a> {
    async fn flood_component<Y: ArrivalYield>(
        &mut self,
        cache: &ArrivalStepCache<'_, impl Fn(WorldTile) -> Option<i32>>,
        goals: &[usize],
        start: usize,
        component: u32,
        yield_unit: &mut Y,
    ) -> u8 {
        self.queue.clear();
        self.queue.push(start);
        self.components[start] = component;
        let mut fact = 0u8;
        let mut head = 0;
        while head < self.queue.len() {
            let index = self.queue[head];
            head += 1;
            fact |= u8::from(goals.contains(&index));
            for (bit, &offset) in self.offsets.iter().enumerate() {
                let next = index.wrapping_add_signed(offset);
                if !cache.prepared(next) {
                    fact |= u8::from(cache.step(index) & (1 << bit) != 0) << 1;
                } else if self.components[next] == u32::MAX
                    && flags_open(cache.flags[next], CollisionFlag::SQ_BLOCKED)
                    && (cache.step(index) & (1 << bit) != 0
                        || cache.step(next) & (1 << ARRIVAL_COMPONENT_INVERSE[bit]) != 0)
                {
                    self.components[next] = component;
                    self.queue.push(next);
                }
            }
            yield_unit.yield_unit().await;
        }
        fact
    }
}

impl<'a> UncertainOrder<'a> {
    async fn sift_down<Y: ArrivalYield>(
        &mut self,
        mut root: usize,
        end: usize,
        yield_unit: &mut Y,
    ) {
        loop {
            let child = root * 2 + 1;
            if child >= end {
                yield_unit.yield_unit().await;
                return;
            }
            let mut larger = child;
            if child + 1 < end
                && arrival_uncertain_key(self.entries[child], self.components, self.side)
                    <= arrival_uncertain_key(self.entries[child + 1], self.components, self.side)
            {
                larger = child + 1;
            }
            if arrival_uncertain_key(self.entries[root], self.components, self.side)
                >= arrival_uncertain_key(self.entries[larger], self.components, self.side)
            {
                yield_unit.yield_unit().await;
                return;
            }
            self.entries.swap(root, larger);
            root = larger;
            yield_unit.yield_unit().await;
        }
    }

    async fn sort<Y: ArrivalYield>(&mut self, yield_unit: &mut Y) {
        for start in (0..self.entries.len() / 2).rev() {
            self.sift_down(start, self.entries.len(), yield_unit).await;
        }
        for end in (1..self.entries.len()).rev() {
            self.entries.swap(0, end);
            self.sift_down(0, end, yield_unit).await;
        }
    }
}

/// Group reachable origins into components that share a goal fact.
pub(super) async fn arrival_components<Y: ArrivalYield>(
    cache: &ArrivalStepCache<'_, impl Fn(WorldTile) -> Option<i32>>,
    goals: &[usize],
    yield_unit: &mut Y,
) -> (Vec<u32>, Vec<u8>) {
    let dense_cells = cache.len();
    let mut components = arrival_filled_vec(dense_cells, u32::MAX, yield_unit).await;
    let mut facts = Vec::with_capacity(dense_cells);
    let mut queue = Vec::with_capacity(dense_cells);
    let offsets = DIRS.map(|(dx, dz)| dx as isize * cache.side as isize + dz as isize);
    let mut scan = ComponentScan {
        components: &mut components,
        queue: &mut queue,
        offsets,
    };
    for start in 0..cache.len() {
        if !cache.prepared(start)
            || scan.components[start] != u32::MAX
            || !flags_open(cache.flags[start], CollisionFlag::SQ_BLOCKED)
        {
            yield_unit.yield_unit().await;
            continue;
        }
        let component = facts.len() as u32;
        let fact = scan
            .flood_component(cache, goals, start, component, yield_unit)
            .await;
        facts.push(fact);
        yield_unit.yield_unit().await;
    }
    (components, facts)
}

fn arrival_uncertain_key(
    entry: (usize, usize),
    components: &[u32],
    side: usize,
) -> (u32, usize, usize, usize) {
    let start = entry.1;
    (components[start], start / side / 8, start % side / 8, start)
}

pub(super) async fn sort_arrival_uncertain<Y: ArrivalYield>(
    entries: &mut [(usize, usize)],
    components: &[u32],
    side: usize,
    yield_unit: &mut Y,
) {
    let mut order = UncertainOrder {
        entries,
        components,
        side,
    };
    order.sort(yield_unit).await;
}
