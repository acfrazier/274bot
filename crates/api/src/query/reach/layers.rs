use super::cache::ArrivalStepCache;
use super::*;

/// Incoming edges read and update these states together.
#[derive(Clone, Copy, Default)]
pub(super) struct ArrivalLayerCell {
    low: u64,
    middle: u64,
    high: u64,
}

impl ArrivalLayerCell {
    const HISTORICAL: u8 = 1;
    const FRONTIER: u8 = 2;
    const FRONTIER_BEFORE: u8 = 3;
    const NEXT: u8 = 4;
    const NEXT_BEFORE: u8 = 5;

    fn visited(self) -> u64 {
        self.low | self.middle | self.high
    }

    fn frontier(self) -> u64 {
        self.middle & !self.high
    }

    fn next(self) -> u64 {
        self.high & !self.middle
    }

    fn before(self) -> u64 {
        self.low & self.frontier()
    }

    fn next_before(self) -> u64 {
        self.low & self.next()
    }

    fn set_state(&mut self, origins: u64, state: u8) {
        self.low = (self.low & !origins) | if state & 1 != 0 { origins } else { 0 };
        self.middle = (self.middle & !origins) | if state & 2 != 0 { origins } else { 0 };
        self.high = (self.high & !origins) | if state & 4 != 0 { origins } else { 0 };
    }
}

pub(super) struct ArrivalLayerPage {
    slots: [u16; ARRIVAL_PAGE_CELLS],
    states: Vec<ArrivalLayerCell>,
}

impl ArrivalLayerPage {
    fn new() -> Self {
        Self {
            slots: [u16::MAX; ARRIVAL_PAGE_CELLS],
            states: Vec::new(),
        }
    }
}

pub(super) struct ArrivalLayerContext<'a> {
    pub(super) goals: &'a [usize],
    pub(super) budget: u32,
    pub(super) goal_depth: &'a [u32],
}

pub(super) struct ArrivalLayers {
    cells: Vec<ArrivalLayerCell>,
    touched: Vec<usize>,
    pages: Vec<Option<Box<ArrivalLayerPage>>>,
    queue: Vec<usize>,
}

/// Bit-parallel working state for one `classify` run: the origin cohort,
/// live goal masks, per-plane vertex counts and canonical prefix tracking.
struct ClassifyRun<'a> {
    starts: &'a [usize],
    goals: &'a [usize],
    budget: u32,
    goal_depth: &'a [u32],
    canonical: u64,
    dense_cells: usize,
    count_bits: usize,
    active: u64,
    accepted: u64,
    uncertain: u64,
    previous_above: u64,
    layer_start: usize,
    layer_end: usize,
    counts: [u64; 19],
    prior_counts: [u64; 19],
    positions: [usize; 64],
    next_positions: [usize; 64],
    prefix_before: [u64; 8],
    equal_positions: [(usize, u64); 64],
    equal_len: usize,
}

impl<'a> ClassifyRun<'a> {
    fn new(
        starts: &'a [usize],
        context: ArrivalLayerContext<'a>,
        canonical: u64,
        dense_cells: usize,
    ) -> Self {
        let ArrivalLayerContext {
            goals,
            budget,
            goal_depth,
        } = context;
        let count_bits = (u32::BITS - budget.leading_zeros() + 3) as usize;
        let all = u64::MAX >> (64 - starts.len());
        let mut counts = [0u64; 19];
        counts[0] = all;
        Self {
            starts,
            goals,
            budget,
            goal_depth,
            canonical,
            dense_cells,
            count_bits,
            active: all,
            accepted: 0,
            uncertain: 0,
            previous_above: 0,
            layer_start: 0,
            layer_end: 0,
            counts,
            prior_counts: [0u64; 19],
            positions: [usize::MAX; 64],
            next_positions: [usize::MAX; 64],
            prefix_before: [0u64; 8],
            equal_positions: [(usize::MAX, 0u64); 64],
            equal_len: 0,
        }
    }
}

/// Per-vertex layer state consumed by the frontier expansion.
struct FrontierEdge {
    index: usize,
    origins: u64,
    before: u64,
    equal: u64,
}

impl ArrivalLayers {
    pub(super) fn cell(&self, index: usize, dense_cells: usize) -> ArrivalLayerCell {
        if index < dense_cells {
            return self.cells[index];
        }
        let offset = index - dense_cells;
        let Some(page) = self
            .pages
            .get(offset / ARRIVAL_PAGE_CELLS)
            .and_then(Option::as_ref)
        else {
            return ArrivalLayerCell::default();
        };
        let local = offset % ARRIVAL_PAGE_CELLS;
        let slot = page.slots[local];
        if slot == u16::MAX {
            ArrivalLayerCell::default()
        } else {
            page.states[usize::from(slot)]
        }
    }

    pub(super) async fn cell_mut<Y: ArrivalYield>(
        &mut self,
        index: usize,
        dense_cells: usize,
        yield_unit: &mut Y,
    ) -> &mut ArrivalLayerCell {
        if index < dense_cells {
            return &mut self.cells[index];
        }
        let offset = index - dense_cells;
        let page_slot = offset / ARRIVAL_PAGE_CELLS;
        let local = offset % ARRIVAL_PAGE_CELLS;
        self.grow_page_slot(page_slot, yield_unit).await;
        if page_needs_growth(
            self.pages[page_slot]
                .as_ref()
                .expect("the arrival layer page was initialized above"),
            local,
        ) {
            self.reserve_page_states(page_slot);
            yield_unit.yield_unit().await;
        }
        let page = self.pages[page_slot]
            .as_mut()
            .expect("the arrival layer page was initialized above");
        let mut slot = page.slots[local];
        if slot == u16::MAX {
            slot = u16::try_from(page.states.len())
                .expect("arrival layer page has at most 1024 cells");
            page.states.push(ArrivalLayerCell::default());
            page.slots[local] = slot;
        }
        &mut page.states[usize::from(slot)]
    }

    pub(super) async fn new<Y: ArrivalYield>(
        cells: usize,
        page_capacity: usize,
        queue_capacity: usize,
        yield_unit: &mut Y,
    ) -> Self {
        let states = arrival_filled_vec(cells, ArrivalLayerCell::default(), yield_unit).await;
        Self {
            cells: states,
            touched: Vec::with_capacity(cells),
            pages: Vec::with_capacity(page_capacity),
            queue: Vec::with_capacity(queue_capacity),
        }
    }

    pub(super) async fn clear<Y: ArrivalYield>(&mut self, yield_unit: &mut Y) {
        for position in 0..self.touched.len() {
            let index = self.touched[position];
            self.cells[index] = ArrivalLayerCell::default();
            yield_unit.yield_unit().await;
        }
        self.touched.clear();
        while let Some(page) = self.pages.pop() {
            drop(page);
            yield_unit.yield_unit().await;
        }
        self.queue.clear();
    }

    pub(super) async fn classify<Y: ArrivalYield>(
        &mut self,
        starts: &[usize],
        context: ArrivalLayerContext<'_>,
        canonical: u64,
        cache: &mut ArrivalStepCache<'_, impl Fn(WorldTile) -> Option<i32>>,
        yield_unit: &mut Y,
    ) -> (u64, u64) {
        self.clear(yield_unit).await;
        let mut run = ClassifyRun::new(starts, context, canonical, cache.flags.len());
        self.seed_origins(&mut run, yield_unit).await;
        while run.layer_start < self.queue.len() {
            run.layer_end = self.queue.len();
            if !self.advance_layer(&mut run, cache, yield_unit).await {
                break;
            }
            run.layer_start = run.layer_end;
        }
        let classified = (run.accepted, run.uncertain);
        self.clear(yield_unit).await;
        classified
    }

    async fn seed_origins<Y: ArrivalYield>(
        &mut self,
        run: &mut ClassifyRun<'_>,
        yield_unit: &mut Y,
    ) {
        for (bit, &start) in run.starts.iter().enumerate() {
            let origin = 1 << bit;
            if self.cell(start, run.dense_cells).visited() == 0 {
                if start < run.dense_cells {
                    self.touched.push(start);
                }
                self.queue.push(start);
            }
            self.cell_mut(start, run.dense_cells, yield_unit)
                .await
                .set_state(origin, ArrivalLayerCell::FRONTIER);
            if run.canonical & origin != 0 {
                run.positions[bit] = start;
            }
            yield_unit.yield_unit().await;
        }
    }

    async fn advance_layer<Y: ArrivalYield, C: Fn(WorldTile) -> Option<i32>>(
        &mut self,
        run: &mut ClassifyRun<'_>,
        cache: &mut ArrivalStepCache<'_, C>,
        yield_unit: &mut Y,
    ) -> bool {
        let at_goal = run.goals.iter().fold(0, |found, &goal| {
            found | self.cell(goal, run.dense_cells).visited()
        }) & run.active;
        let exact = at_goal & run.canonical;
        if exact != 0 {
            let mut ranks = run.prior_counts;
            self.rank_layer(&mut ranks[..run.count_bits], exact, run, yield_unit)
                .await;
            run.accepted |= exact & !arrival_counts_above(&ranks[..run.count_bits], run.budget);
            run.active &= !exact;
        }
        let at_goal = at_goal & run.active;
        let above = arrival_counts_above(&run.counts[..run.count_bits], run.budget);
        let within = !arrival_counts_above(&run.counts[..run.count_bits], run.budget + 1);
        let yes = at_goal & within;
        let no = (at_goal & run.previous_above) | (run.active & !at_goal & above);
        let maybe = at_goal & !yes & !no;
        run.accepted |= yes;
        run.uncertain |= maybe;
        run.active &= !(yes | no | maybe);
        if run.active == 0 {
            return false;
        }
        run.previous_above = above;
        track_prefixes(run, cache, yield_unit).await;
        self.advance_frontier(run, cache, yield_unit).await;
        self.promote_counts(run, yield_unit).await;
        true
    }

    async fn rank_layer<Y: ArrivalYield>(
        &mut self,
        ranks: &mut [u64],
        exact: u64,
        run: &ClassifyRun<'_>,
        yield_unit: &mut Y,
    ) {
        for q in run.layer_start..run.layer_end {
            let index = self.queue[q];
            let mut carry = self.cell(index, run.dense_cells).before() & exact;
            for plane in &mut *ranks {
                let next_carry = *plane & carry;
                *plane ^= carry;
                carry = next_carry;
                if carry == 0 {
                    break;
                }
            }
            yield_unit.yield_unit().await;
        }
    }

    async fn advance_frontier<Y: ArrivalYield, C: Fn(WorldTile) -> Option<i32>>(
        &mut self,
        run: &ClassifyRun<'_>,
        cache: &mut ArrivalStepCache<'_, C>,
        yield_unit: &mut Y,
    ) {
        for q in run.layer_start..run.layer_end {
            let index = self.queue[q];
            let cell = self.cell(index, run.dense_cells);
            let origins = cell.frontier() & run.active;
            let before = cell.before() & origins;
            let equal = run.equal_positions[..run.equal_len]
                .binary_search_by_key(&index, |&(at, _)| at)
                .ok()
                .map_or(0, |slot| run.equal_positions[slot].1)
                & origins;
            self.cell_mut(index, run.dense_cells, yield_unit)
                .await
                .set_state(origins, ArrivalLayerCell::HISTORICAL);
            if origins == 0 {
                yield_unit.yield_unit().await;
                continue;
            }
            self.expand_frontier_cell(
                run,
                FrontierEdge {
                    index,
                    origins,
                    before,
                    equal,
                },
                cache,
                yield_unit,
            )
            .await;
            yield_unit.yield_unit().await;
        }
    }

    async fn expand_frontier_cell<Y: ArrivalYield, C: Fn(WorldTile) -> Option<i32>>(
        &mut self,
        run: &ClassifyRun<'_>,
        edge: FrontierEdge,
        cache: &mut ArrivalStepCache<'_, C>,
        yield_unit: &mut Y,
    ) {
        let mut mask = cache.forward_mask(edge.index);
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let next = cache.neighbor(edge.index, bit);
            let cell = self.cell(next, run.dense_cells);
            let visited = cell.visited();
            let fresh = edge.origins & !visited;
            let prior_next = cell.next();
            let same_layer = fresh | (edge.origins & prior_next);
            let next_before = same_layer & (edge.before | (edge.equal & run.prefix_before[bit]));
            if fresh == 0 {
                self.cell_mut(next, run.dense_cells, yield_unit)
                    .await
                    .set_state(next_before, ArrivalLayerCell::NEXT_BEFORE);
                continue;
            }
            if visited == 0 && next < run.dense_cells {
                self.touched.push(next);
            }
            if prior_next == 0 {
                self.queue.push(next);
            }
            let cell = self.cell_mut(next, run.dense_cells, yield_unit).await;
            cell.set_state(fresh, ArrivalLayerCell::NEXT);
            cell.set_state(next_before, ArrivalLayerCell::NEXT_BEFORE);
        }
    }

    async fn promote_counts<Y: ArrivalYield>(
        &mut self,
        run: &mut ClassifyRun<'_>,
        yield_unit: &mut Y,
    ) {
        run.positions = run.next_positions;
        run.prior_counts[..run.count_bits].copy_from_slice(&run.counts[..run.count_bits]);
        for q in run.layer_end..self.queue.len() {
            let index = self.queue[q];
            let cell = self.cell(index, run.dense_cells);
            let origins = cell.next();
            let mut carry = origins;
            for plane in &mut run.counts[..run.count_bits] {
                let next_carry = *plane & carry;
                *plane ^= carry;
                carry = next_carry;
                if carry == 0 {
                    break;
                }
            }
            let before = cell.next_before();
            let cell = self.cell_mut(index, run.dense_cells, yield_unit).await;
            cell.set_state(origins, ArrivalLayerCell::FRONTIER);
            cell.set_state(before, ArrivalLayerCell::FRONTIER_BEFORE);
            yield_unit.yield_unit().await;
        }
    }

    async fn grow_page_slot<Y: ArrivalYield>(&mut self, page_slot: usize, yield_unit: &mut Y) {
        while self.pages.len() <= page_slot {
            self.pages.push(None);
            yield_unit.yield_unit().await;
        }
        if self.pages[page_slot].is_none() {
            self.pages[page_slot] = Some(Box::new(ArrivalLayerPage::new()));
            yield_unit.yield_unit().await;
        }
    }

    fn reserve_page_states(&mut self, page_slot: usize) {
        let page = self.pages[page_slot]
            .as_ref()
            .expect("the arrival layer page was initialized above");
        let additional = page
            .states
            .len()
            .max(4)
            .min(ARRIVAL_PAGE_CELLS - page.states.len());
        self.pages[page_slot]
            .as_mut()
            .expect("the arrival layer page was initialized above")
            .states
            .reserve_exact(additional);
    }
}

fn page_needs_growth(page: &ArrivalLayerPage, local: usize) -> bool {
    page.slots[local] == u16::MAX && page.states.len() == page.states.capacity()
}

async fn track_prefixes<Y: ArrivalYield, C: Fn(WorldTile) -> Option<i32>>(
    run: &mut ClassifyRun<'_>,
    cache: &mut ArrivalStepCache<'_, C>,
    yield_unit: &mut Y,
) {
    run.prefix_before = [0u64; 8];
    run.next_positions = run.positions;
    sort_equal_origins(run, yield_unit).await;
    walk_canonical_prefixes(run, cache, yield_unit).await;
}

async fn sort_equal_origins<Y: ArrivalYield>(run: &mut ClassifyRun<'_>, yield_unit: &mut Y) {
    run.equal_len = 0;
    for (bit, &index) in run.positions.iter().take(run.starts.len()).enumerate() {
        let origin = 1 << bit;
        if run.canonical & run.active & origin != 0 {
            let mut slot = 0;
            while slot < run.equal_len && run.equal_positions[slot].0 < index {
                slot += 1;
            }
            if slot < run.equal_len && run.equal_positions[slot].0 == index {
                run.equal_positions[slot].1 |= origin;
            } else {
                for move_index in (slot..run.equal_len).rev() {
                    run.equal_positions[move_index + 1] = run.equal_positions[move_index];
                }
                run.equal_positions[slot] = (index, origin);
                run.equal_len += 1;
            }
        }
        yield_unit.yield_unit().await;
    }
}

fn mark_prefix_before(run: &mut ClassifyRun<'_>, direction: usize, bit: usize) {
    for before in &mut run.prefix_before[..direction] {
        *before |= 1 << bit;
    }
}

async fn walk_canonical_prefixes<Y: ArrivalYield, C: Fn(WorldTile) -> Option<i32>>(
    run: &mut ClassifyRun<'_>,
    cache: &mut ArrivalStepCache<'_, C>,
    yield_unit: &mut Y,
) {
    let mut prefixes = run.canonical & run.active;
    while prefixes != 0 {
        let bit = prefixes.trailing_zeros() as usize;
        prefixes &= prefixes - 1;
        let index = run.positions[bit];
        let mut mask = cache.forward_mask(index);
        while mask != 0 {
            let direction = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let next = cache.neighbor(index, direction);
            if next < run.goal_depth.len()
                && run.goal_depth[next].checked_add(1) == Some(run.goal_depth[index])
            {
                mark_prefix_before(run, direction, bit);
                run.next_positions[bit] = next;
                break;
            }
        }
        yield_unit.yield_unit().await;
    }
}

/// Compare 64 bit-sliced unsigned counts with one scalar threshold.
fn arrival_counts_above(counts: &[u64], threshold: u32) -> u64 {
    let mut equal = u64::MAX;
    let mut above = 0;
    for bit in (0..counts.len()).rev() {
        if threshold & (1 << bit) == 0 {
            above |= equal & counts[bit];
            equal &= !counts[bit];
        } else {
            equal &= counts[bit];
        }
    }
    above
}
