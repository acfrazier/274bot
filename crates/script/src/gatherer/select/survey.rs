//! Fishing observation survey: which view-sized cells of a moving spot's
//! envelope have been seen, and the legal stands from which to observe them.

use super::danger::DangerCheck;
use super::region::{distance, has_area_arrival, region_loaded, region_visible};
use super::{
    NPC_VIEW_RADIUS, OBSERVATION_RADIUS, OBSERVATION_WIDTH, OBSERVATION_WINDOW_TICKS,
    RESOURCE_APPROACH_RADIUS,
};
use crate::gatherer::area::WorkArea;
use crate::native::{WalkDanger, WalkGoals, WalkGoalsError};
use api::gather_methods::SceneRegionInput;
use api::snapshot::{WorldStateView, WorldTile};
use nav_planner::contract::CollisionView;

/// Session-owned evidence and approach budgets, never evicted while selecting
/// other placements. Yield or a bounded runner survey renewal clears budgets.
#[derive(Default)]
pub struct FishingSurvey {
    placements: Vec<FishingPlacementSurvey>,
}

pub(super) struct FishingPlacementSurvey {
    method: u16,
    spot: u32,
    covered: u64,
    covered_more: Vec<u64>,
    started: Option<u64>,
    pub(super) approaches: u8,
}

impl FishingSurvey {
    pub(super) fn placement(&mut self, method: u16, spot: u32) -> &mut FishingPlacementSurvey {
        let placements = &mut self.placements;
        let index = placements
            .iter()
            .position(|row| row.method == method && row.spot == spot);
        let index = index.unwrap_or_else(|| {
            placements.push(FishingPlacementSurvey {
                method,
                spot,
                covered: 0,
                covered_more: Vec::new(),
                started: None,
                approaches: 0,
            });
            placements.len() - 1
        });
        &mut placements[index]
    }

    pub(super) fn reset_live(&mut self, method: u16, spot: u32) {
        if let Some(row) = self
            .placements
            .iter_mut()
            .find(|row| row.method == method && row.spot == spot)
        {
            row.covered = 0;
            row.covered_more.fill(0);
            row.started = None;
        }
    }

    pub fn progress(&mut self) {
        self.placements.clear();
    }
}

/// One view-sized cell, identified by its row and column in the partition.
fn observation_cell(bounds: SceneRegionInput, row: i32, column: i32) -> SceneRegionInput {
    let min_x = bounds.min_x + column * OBSERVATION_WIDTH;
    let min_z = bounds.min_z + row * OBSERVATION_WIDTH;
    SceneRegionInput {
        min_x,
        min_z,
        max_x: (min_x + OBSERVATION_WIDTH - 1).min(bounds.max_x),
        max_z: (min_z + OBSERVATION_WIDTH - 1).min(bounds.max_z),
        level: bounds.level,
    }
}

/// Partition the content rectangle into view-sized cells. Each cell's stand
/// is the nearest point in its radius-one-safe observation rectangle, rather
/// than an NPC origin (which may be water or outside the required view).
pub(super) fn observation_cells(
    bounds: SceneRegionInput,
) -> impl Iterator<Item = SceneRegionInput> + Clone {
    let columns = (bounds.max_x - bounds.min_x + OBSERVATION_WIDTH) / OBSERVATION_WIDTH;
    let rows = (bounds.max_z - bounds.min_z + OBSERVATION_WIDTH) / OBSERVATION_WIDTH;
    let count = if columns > 0 && rows > 0 {
        rows * columns
    } else {
        0
    };
    (0..count).map(move |index| observation_cell(bounds, index / columns, index % columns))
}

pub(super) fn observation_stand(cell: SceneRegionInput, here: WorldTile) -> WorldTile {
    WorldTile {
        x: here.x.clamp(
            cell.max_x - OBSERVATION_RADIUS,
            cell.min_x + OBSERVATION_RADIUS,
        ),
        z: here.z.clamp(
            cell.max_z - OBSERVATION_RADIUS,
            cell.min_z + OBSERVATION_RADIUS,
        ),
        level: cell.level,
    }
}

/// Prefer the old ranked stand's legal radius-one arrivals. Only an unreachable
/// preferred tier permits the wider observation set, so reachable old choices
/// retain their work-area and resource-origin preference.
pub(super) fn observation_goals(
    cells: impl Iterator<Item = SceneRegionInput> + Clone,
    collision: Option<CollisionView<'_>>,
    preferred_stand: Option<WorldTile>,
) -> Result<WalkGoals, WalkGoalsError> {
    let mut goals = Vec::with_capacity(observation_capacity(cells.clone()));
    for cell in cells {
        push_cell_goals(&mut goals, cell, collision)?;
    }
    match preferred_stand {
        Some(stand) => {
            let (preferred, count) = preferred_tiles(stand, collision);
            WalkGoals::with_preferred(goals, &preferred[..count])
        }
        None => WalkGoals::new(goals),
    }
}

pub(super) fn observation_capacity(cells: impl Iterator<Item = SceneRegionInput>) -> usize {
    cells
        .map(|cell| {
            let width = (2 * NPC_VIEW_RADIUS as i32 + cell.min_x - cell.max_x + 1) as usize;
            let height = (2 * NPC_VIEW_RADIUS as i32 + cell.min_z - cell.max_z + 1) as usize;
            width * height
        })
        .fold(0usize, usize::saturating_add)
        .min(WalkGoals::MAX + 1)
}

pub(super) fn push_cell_goals(
    goals: &mut Vec<WorldTile>,
    cell: SceneRegionInput,
    collision: Option<CollisionView<'_>>,
) -> Result<(), WalkGoalsError> {
    let radius = NPC_VIEW_RADIUS as i32;
    for x in cell.max_x - radius..=cell.min_x + radius {
        for z in cell.max_z - radius..=cell.min_z + radius {
            let tile = WorldTile {
                x,
                z,
                level: cell.level,
            };
            if collision.is_some_and(|view| !view.standable(tile)) {
                continue;
            }
            insert_goal(goals, tile)?;
        }
    }
    Ok(())
}

pub(super) fn insert_goal(
    goals: &mut Vec<WorldTile>,
    tile: WorldTile,
) -> Result<(), WalkGoalsError> {
    let key = (tile.level, tile.x, tile.z);
    if let Err(index) =
        goals.binary_search_by_key(&key, |goal: &WorldTile| (goal.level, goal.x, goal.z))
    {
        goals.insert(index, tile);
        if goals.len() > WalkGoals::MAX {
            return Err(WalkGoalsError::TooMany {
                count: goals.len(),
                limit: WalkGoals::MAX,
            });
        }
    }
    Ok(())
}

pub(super) fn preferred_tiles(
    stand: WorldTile,
    collision: Option<CollisionView<'_>>,
) -> ([WorldTile; 9], usize) {
    let mut preferred = [stand; 9];
    let mut count = 0;
    let radius = i32::from(RESOURCE_APPROACH_RADIUS);
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            let tile = WorldTile {
                x: stand.x + dx,
                z: stand.z + dz,
                level: stand.level,
            };
            if collision.is_none_or(|view| view.standable(tile)) {
                preferred[count] = tile;
                count += 1;
            }
        }
    }
    (preferred, count)
}

impl FishingPlacementSurvey {
    pub(super) fn observe(
        &mut self,
        bounds: SceneRegionInput,
        world: &WorldStateView,
        here: WorldTile,
        now: u64,
    ) {
        if self
            .started
            .is_some_and(|started| now.saturating_sub(started) > OBSERVATION_WINDOW_TICKS)
        {
            self.covered = 0;
            self.covered_more.fill(0);
            self.started = None;
        }
        for (index, cell) in observation_cells(bounds).enumerate() {
            if region_loaded(cell, world) && region_visible(cell, here) {
                self.started.get_or_insert(now);
                if index < u64::BITS as usize {
                    self.covered |= 1 << index;
                } else {
                    let word = index / u64::BITS as usize - 1;
                    if word >= self.covered_more.len() {
                        self.covered_more.resize(word + 1, 0);
                    }
                    self.covered_more[word] |= 1 << (index % u64::BITS as usize);
                }
            }
        }
    }

    pub(super) fn unobserved(&self, index: usize) -> bool {
        if index < u64::BITS as usize {
            self.covered & (1 << index) == 0
        } else {
            self.covered_more
                .get(index / u64::BITS as usize - 1)
                .is_none_or(|word| word & (1 << (index % u64::BITS as usize)) == 0)
        }
    }

    pub(super) fn unobserved_cells(
        &self,
        bounds: SceneRegionInput,
    ) -> impl Iterator<Item = SceneRegionInput> + Clone + '_ {
        observation_cells(bounds)
            .enumerate()
            .filter(|(index, _)| self.unobserved(*index))
            .map(|(_, cell)| cell)
    }

    pub(super) fn next_stand(
        &self,
        bounds: SceneRegionInput,
        here: WorldTile,
    ) -> Option<WorldTile> {
        self.unobserved_cells(bounds)
            .map(|cell| observation_stand(cell, here))
            .min_by_key(|stand| distance(here, *stand))
    }
}

/// The unobserved cell whose legal stand is nearest the player, ranked by its
/// observation clamp then by the stand itself.
pub(super) fn next_fishing_stand(
    survey: &FishingPlacementSurvey,
    bounds: SceneRegionInput,
    here: WorldTile,
    area: WorkArea,
    collision: Option<CollisionView<'_>>,
    danger: &mut DangerCheck<'_>,
) -> Option<WorldTile> {
    survey
        .unobserved_cells(bounds)
        .filter_map(|cell| cell_stand_and_clamp(cell, here, area, collision, danger))
        .min_by_key(|(stand, clamp)| (distance(*clamp, *stand), distance(here, *stand)))
        .map(|(stand, _)| stand)
}

/// A cell's legal stand with the observation clamp it was ranked from.
fn cell_stand_and_clamp(
    cell: SceneRegionInput,
    here: WorldTile,
    area: WorkArea,
    collision: Option<CollisionView<'_>>,
    danger: &mut DangerCheck<'_>,
) -> Option<(WorldTile, WorldTile)> {
    let clamp = observation_stand(cell, here);
    legal_fishing_return_stand(cell, here, clamp, area, collision, danger)
        .map(|stand| (stand, clamp))
}

/// Preferred observation stand for one cell, then a legal Area-arrival
/// stand in that cell's observation rectangle ranked by `rank_by` (ties by
/// `origin`). Shared by the initial unloaded approach (`rank_by` = the
/// player-clamped stand) and the bank-return path (`rank_by` = the spot
/// origin, matching prior return ranking).
pub(super) fn legal_fishing_return_stand(
    cell: SceneRegionInput,
    origin: WorldTile,
    rank_by: WorldTile,
    area: WorkArea,
    collision: Option<nav_planner::contract::CollisionView<'_>>,
    danger: &mut DangerCheck<'_>,
) -> Option<WorldTile> {
    if danger.query.is_none() {
        danger.rejected.get_or_insert(WalkDanger::Unavailable);
        return None;
    }
    let preferred = observation_stand(cell, origin);
    if has_area_arrival(collision, preferred)
        && danger.allows(preferred, None, nav_planner::contract::ArrivalKind::Area)
    {
        return Some(preferred);
    }
    let min_x = cell.max_x - OBSERVATION_RADIUS;
    let max_x = cell.min_x + OBSERVATION_RADIUS;
    let min_z = cell.max_z - OBSERVATION_RADIUS;
    let max_z = cell.min_z + OBSERVATION_RADIUS;
    if min_x > max_x || min_z > max_z {
        return None;
    }
    let mut best = None;
    for x in min_x..=max_x {
        for z in min_z..=max_z {
            let stand = WorldTile {
                x,
                z,
                level: cell.level,
            };
            if !has_area_arrival(collision, stand)
                || !danger.allows(stand, None, nav_planner::contract::ArrivalKind::Area)
            {
                continue;
            }
            let key = (
                i64::from(!area.contains(stand)),
                distance(rank_by, stand),
                distance(origin, stand),
            );
            if best.as_ref().is_none_or(|(_, current)| key < *current) {
                best = Some((stand, key));
            }
        }
    }
    best.map(|(stand, _)| stand)
}
