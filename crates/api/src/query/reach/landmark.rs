use super::cache::ArrivalStepCache;
use super::*;

/// One forward landmark ball supplies a shared rank lower bound. Its tree's
/// reversible paths let nearby origins reach every vertex in the ball before
/// their earliest possible goal. Small closed components are decided outright.
#[derive(Clone, Copy)]
pub(super) struct ArrivalLandmarkCell {
    depth: u32,
    reversible: bool,
    goal_reachable: bool,
}

pub(super) struct ArrivalLandmark {
    cells: std::collections::HashMap<usize, ArrivalLandmarkCell>,
    pub(super) queue: Vec<usize>,
    goal_queue: Vec<usize>,
    pub(super) goal_lower: u32,
}

/// Goal set and exploration mode for one landmark ball flood.
pub(super) struct LandmarkGoals<'a> {
    pub(super) goals: &'a [usize],
    pub(super) explore_no_goal: bool,
}

#[derive(Default)]
struct BallFlood {
    first_depth: Option<u32>,
    stopped: bool,
}

impl ArrivalLandmark {
    pub(super) fn new(budget: u32) -> Self {
        let capacity = budget as usize * 2 + 1;
        Self {
            cells: std::collections::HashMap::with_capacity(capacity),
            queue: Vec::with_capacity(capacity),
            goal_queue: Vec::with_capacity(capacity),
            goal_lower: 0,
        }
    }

    pub(super) fn depth(&self, index: usize) -> u32 {
        self.cells.get(&index).map_or(u32::MAX, |cell| cell.depth)
    }

    pub(super) fn reversible(&self, index: usize) -> bool {
        self.cells.get(&index).is_some_and(|cell| cell.reversible)
    }

    pub(super) fn goal_reachable(&self, index: usize) -> bool {
        self.cells
            .get(&index)
            .is_some_and(|cell| cell.goal_reachable)
    }

    pub(super) async fn clear<Y: ArrivalYield>(&mut self, yield_unit: &mut Y) {
        for _ in self.cells.drain() {
            yield_unit.yield_unit().await;
        }
        self.queue.clear();
        self.goal_queue.clear();
    }

    pub(super) async fn prepare<Y: ArrivalYield>(
        &mut self,
        root: usize,
        budget: u32,
        goal_set: &LandmarkGoals<'_>,
        cache: &mut ArrivalStepCache<'_, impl Fn(WorldTile) -> Option<i32>>,
        yield_unit: &mut Y,
    ) -> (Option<u32>, u32, bool) {
        self.clear(yield_unit).await;
        self.queue.push(root);
        self.cells.insert(
            root,
            ArrivalLandmarkCell {
                depth: 0,
                reversible: true,
                goal_reachable: false,
            },
        );
        let inverse = [1, 0, 3, 2, 7, 6, 5, 4];
        let ball = self
            .grow_ball(budget, goal_set, cache, inverse, yield_unit)
            .await;
        if ball.stopped {
            self.goal_lower = self
                .goal_depth_min(goal_set.goals)
                .min(ball.first_depth.unwrap_or(u32::MAX));
            self.finish_ball(budget, yield_unit).await;
            return (ball.first_depth, u32::MAX, false);
        }
        self.mark_goal_reachable(goal_set, cache, inverse, yield_unit)
            .await;
        self.goal_lower = self.goal_depth_min(goal_set.goals);
        (ball.first_depth, u32::MAX, true)
    }

    fn goal_depth_min(&self, goals: &[usize]) -> u32 {
        goals
            .iter()
            .map(|&goal| self.depth(goal))
            .min()
            .unwrap_or(u32::MAX)
    }

    fn stop_ball(&self, goal_set: &LandmarkGoals<'_>) -> bool {
        !goal_set.explore_no_goal
            || goal_set
                .goals
                .iter()
                .any(|&goal| self.depth(goal) != u32::MAX)
    }

    async fn finish_ball<Y: ArrivalYield>(&mut self, budget: u32, yield_unit: &mut Y) {
        for &extra in &self.queue[budget as usize + 1..] {
            self.cells.remove(&extra);
            yield_unit.yield_unit().await;
        }
        self.queue.truncate(budget as usize + 1);
    }

    fn mark_cell_goal_reachable(&mut self, index: usize) {
        if let Some(cell) = self.cells.get_mut(&index) {
            cell.goal_reachable = true;
        }
    }

    async fn grow_ball<Y: ArrivalYield, C: Fn(WorldTile) -> Option<i32>>(
        &mut self,
        budget: u32,
        goal_set: &LandmarkGoals<'_>,
        cache: &mut ArrivalStepCache<'_, C>,
        inverse: [usize; 8],
        yield_unit: &mut Y,
    ) -> BallFlood {
        let mut head = 0;
        let mut ball = BallFlood::default();
        while head < self.queue.len() {
            let index = self.queue[head];
            head += 1;
            let (depth, reversible) = (self.depth(index), self.reversible(index));
            let mut mask = cache.forward_mask(index);
            while mask != 0 {
                let bit = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let next = cache.neighbor(index, bit);
                if self.depth(next) != u32::MAX {
                    continue;
                }
                let next_depth = depth + 1;
                let next_reversible =
                    reversible && cache.forward_mask(next) & (1 << inverse[bit]) != 0;
                self.cells.insert(
                    next,
                    ArrivalLandmarkCell {
                        depth: next_depth,
                        reversible: next_reversible,
                        goal_reachable: false,
                    },
                );
                self.queue.push(next);
                let stop = self.queue.len() > budget as usize
                    && (self.stop_ball(goal_set) || self.queue.len() > budget as usize * 2);
                if self.queue.len() > budget as usize {
                    ball.first_depth.get_or_insert(next_depth);
                }
                if stop {
                    return BallFlood {
                        first_depth: ball.first_depth,
                        stopped: true,
                    };
                }
            }
            yield_unit.yield_unit().await;
        }
        ball
    }

    async fn mark_goal_reachable<Y: ArrivalYield, C: Fn(WorldTile) -> Option<i32>>(
        &mut self,
        goal_set: &LandmarkGoals<'_>,
        cache: &mut ArrivalStepCache<'_, C>,
        inverse: [usize; 8],
        yield_unit: &mut Y,
    ) {
        if !goal_set
            .goals
            .iter()
            .any(|&goal| self.depth(goal) != u32::MAX)
        {
            return;
        }
        for &goal in goal_set.goals {
            if self.depth(goal) != u32::MAX {
                self.mark_cell_goal_reachable(goal);
                self.goal_queue.push(goal);
            }
            yield_unit.yield_unit().await;
        }
        let mut head = 0;
        while head < self.goal_queue.len() {
            let index = self.goal_queue[head];
            head += 1;
            for (bit, &inverse_bit) in inverse.iter().enumerate() {
                let predecessor = cache.neighbor(index, bit);
                if self.depth(predecessor) != u32::MAX
                    && !self.goal_reachable(predecessor)
                    && cache.step(predecessor) & (1 << inverse_bit) != 0
                {
                    self.mark_cell_goal_reachable(predecessor);
                    self.goal_queue.push(predecessor);
                }
            }
            yield_unit.yield_unit().await;
        }
    }
}
