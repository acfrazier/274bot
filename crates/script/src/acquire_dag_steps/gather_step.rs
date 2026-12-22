//! Ground spawn, `GatherCatalog` skill resource, and world-harvest execution.

use std::borrow::Cow;
use std::sync::Arc;
use std::task::Poll;

use crate::ground_take::TakeOutcome;
use api::game_data::SelectedGameData;
use api::gather_methods::{known_rows, GatherCatalog};
use api::recipes::Harvest;
use api::snapshot::{SnapshotView, WorldTile};

use super::demand::lookup_harvest;
use super::gather_helpers::{
    harvest_use_on_req, item_label, skill_stat_index, spot_terminally_unavailable, walk_request,
};
use super::stations::{self, PlacementQuery};
use super::StepOutcome;
use crate::acquire::dag::HarvestOp;
use crate::acquire::{AcquireRequest, PlannedDag};
use crate::gatherer::{self, gather, select, settings};
use crate::native::{ActionError, ActionHandle, NativeActions, NativeTick, WalkEnd};
use crate::prereq::reach::{PrereqGroundTake, PrereqReach};
use crate::prereq::walk::PrereqWalk;
use crate::reach::UseOnAction;
use crate::reach::{ApproachMode, ReachArgs, ReachKind};

const MAX_SPOT_WAIT_TICKS: u64 = 40;
const LOST_RACE_COOLDOWN_TICKS: u64 = 20;
const MAX_LOST_RACES: u8 = 3;
const HARVEST_SITE_RADIUS_SQ: i64 = 100;

enum GatherFlavor {
    Ground,
    Harvest(HarvestOp),
}

#[derive(Clone, Copy)]
struct LostSpawn {
    tile: WorldTile,
    until: u64,
    losses: u8,
}

pub(crate) struct DagGatherStep {
    item_id: i32,
    desired: i32,
    flavor: GatherFlavor,
    walk: Option<PrereqWalk>,
    ground: Option<PrereqGroundTake>,
    reach: Option<PrereqReach>,
    gather: Option<ActionHandle<gather::GatherRun>>,
    use_on: Option<ActionHandle<UseOnAction>>,
    fishing: select::FishingSurvey,
    excluded: Vec<WorldTile>,
    lost: Vec<LostSpawn>,
    active_tile: Option<WorldTile>,
    reached_tile: Option<WorldTile>,
    wait_until_tick: Option<u64>,
    spot_wait_deadline: Option<u64>,
    baseline_held: i32,
}

impl DagGatherStep {
    pub(crate) fn ground(item_id: i32, desired: i32) -> Self {
        Self::with_flavor(item_id, desired, GatherFlavor::Ground)
    }

    pub(crate) fn harvest(item_id: i32, desired: i32, op: HarvestOp) -> Self {
        Self::with_flavor(item_id, desired, GatherFlavor::Harvest(op))
    }

    fn with_flavor(item_id: i32, desired: i32, flavor: GatherFlavor) -> Self {
        Self {
            item_id,
            desired,
            flavor,
            walk: None,
            ground: None,
            reach: None,
            gather: None,
            use_on: None,
            fishing: select::FishingSurvey::default(),
            excluded: Vec::new(),
            lost: Vec::new(),
            active_tile: None,
            reached_tile: None,
            wait_until_tick: None,
            spot_wait_deadline: None,
            baseline_held: 0,
        }
    }

    pub(crate) fn waiting(&self) -> bool {
        self.walk.is_some()
            || self.ground.is_some()
            || self.reach.is_some()
            || self.gather.is_some()
            || self.use_on.is_some()
            || self.wait_until_tick.is_some()
    }

    pub(crate) fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(mut walk) = self.walk.take() {
            walk.cancel();
        }
        if let Some(mut ground) = self.ground.take() {
            ground.cancel();
        }
        if let Some(mut reach) = self.reach.take() {
            reach.cancel();
        }
        if let Some(handle) = self.gather.take() {
            actions.cancel(handle);
        }
        if let Some(handle) = self.use_on.take() {
            actions.cancel(handle);
        }
        self.wait_until_tick = None;
        self.spot_wait_deadline = None;
        self.reached_tile = None;
    }

    pub(crate) fn poll(
        &mut self,
        request: &AcquireRequest,
        data: &SelectedGameData,
        planned: &PlannedDag,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        let held = tick.cx.snapshot().stock().held(self.item_id).unwrap_or(0);
        if held >= self.desired {
            self.cancel(tick.actions);
            return Ok(StepOutcome::Done);
        }
        if self.poll_active(tick, held)? && !self.reach_site_expired(planned, tick) {
            return Ok(StepOutcome::Pending);
        }
        if !tick.cx.may_continue_this_tick() {
            return Ok(StepOutcome::Pending);
        }
        let Some(here) = tick.cx.snapshot().here().map(|h| h.value) else {
            return Ok(StepOutcome::Pending);
        };
        match &self.flavor {
            GatherFlavor::Ground => self.start_ground(request, data, planned, tick, here),
            GatherFlavor::Harvest(HarvestOp::Catalog { method }) => {
                let method = Arc::clone(method);
                self.start_catalog(request, planned, tick, here, &method)
            }
            GatherFlavor::Harvest(HarvestOp::World { harvest, .. }) => {
                let harvest = Arc::clone(harvest);
                self.start_world_harvest(request, data, planned, tick, &harvest)
            }
        }
    }

    fn exclude_active(&mut self) -> bool {
        self.reached_tile = None;
        let Some(tile) = self.active_tile.take() else {
            return false;
        };
        self.excluded.push(tile);
        true
    }

    fn cool_active(&mut self, now: u64) {
        self.reached_tile = None;
        let Some(tile) = self.active_tile.take() else {
            return;
        };
        if note_lost_race(&mut self.lost, tile, now) {
            self.excluded.push(tile);
        }
    }

    fn clear_active_lost_race(&mut self) {
        if let Some(tile) = self.active_tile {
            clear_lost_race(&mut self.lost, tile);
        }
    }

    fn reach_site_expired(&mut self, planned: &PlannedDag, tick: &NativeTick<'_>) -> bool {
        let (Some(anchor), Some(_), GatherFlavor::Harvest(HarvestOp::World { harvest, .. })) =
            (self.active_tile, &self.reach, &self.flavor)
        else {
            return false;
        };
        let missing = lookup_harvest(&planned.recipes, harvest)
            .is_some_and(|row| site_target_missing(row, anchor, tick.cx.snapshot()));
        if !missing {
            self.spot_wait_deadline = None;
            return false;
        }
        if !self.spot_clock_expired(tick.cx.evidence().tick) {
            return false;
        }
        if let Some(mut reach) = self.reach.take() {
            reach.cancel();
        }
        self.exclude_active();
        true
    }

    fn exclude_blocked_ground(&mut self, err: &ActionError) -> bool {
        matches!(self.flavor, GatherFlavor::Ground)
            && matches!(err, ActionError::Blocked(_))
            && self.exclude_active()
    }

    fn poll_active(&mut self, tick: &mut NativeTick<'_>, held: i32) -> Result<bool, ActionError> {
        if let Some(mut walk) = self.walk.take() {
            match walk.poll(tick.actions, &mut tick.cx, tick.state) {
                Poll::Pending => {
                    self.walk = Some(walk);
                    return Ok(true);
                }
                Poll::Ready(Err(err)) => {
                    self.reached_tile = None;
                    if self.exclude_blocked_ground(&err) {
                        return Ok(false);
                    }
                    return Err(err);
                }
                Poll::Ready(Ok(receipt)) => {
                    if receipt.end == WalkEnd::Arrived {
                        self.reached_tile = self.active_tile;
                    } else {
                        self.exclude_active();
                    }
                }
            }
        }
        if self.poll_ground_or_reach(tick)? || self.poll_gather_or_use(tick, held)? {
            return Ok(true);
        }
        Ok(false)
    }

    fn poll_ground_or_reach(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        if self.poll_ground_handle(tick)? {
            return Ok(true);
        }
        if let Some(mut reach) = self.reach.take() {
            match reach.poll(tick.actions, &mut tick.cx, tick.state) {
                Poll::Pending => {
                    self.reach = Some(reach);
                    return Ok(true);
                }
                Poll::Ready(Err(err)) => {
                    if self.exclude_blocked_ground(&err) {
                        return Ok(false);
                    }
                    return Err(err);
                }
                Poll::Ready(Ok(_)) => {}
            }
        }
        Ok(false)
    }

    fn poll_ground_handle(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        let Some(mut ground) = self.ground.take() else {
            return Ok(false);
        };
        match ground.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => {
                if self
                    .spot_wait_deadline
                    .is_some_and(|d| tick.cx.evidence().tick >= d)
                {
                    ground.cancel();
                    self.spot_wait_deadline = None;
                    self.exclude_active();
                    return Ok(false);
                }
                self.ground = Some(ground);
                Ok(true)
            }
            Poll::Ready(Err(err)) => {
                self.spot_wait_deadline = None;
                self.reached_tile = None;
                if matches!(err, ActionError::Blocked(_)) && self.exclude_active() {
                    return Ok(false);
                }
                Err(err)
            }
            Poll::Ready(Ok(TakeOutcome::Picked { .. })) => {
                self.spot_wait_deadline = None;
                self.clear_active_lost_race();
                Ok(false)
            }
            Poll::Ready(Ok(TakeOutcome::LostRace)) => {
                self.spot_wait_deadline = None;
                self.cool_active(tick.cx.evidence().tick);
                Ok(false)
            }
            Poll::Ready(Ok(_)) => {
                self.spot_wait_deadline = None;
                self.exclude_active();
                Ok(false)
            }
        }
    }

    fn poll_gather_or_use(
        &mut self,
        tick: &mut NativeTick<'_>,
        held: i32,
    ) -> Result<bool, ActionError> {
        if self.poll_gather_handle(tick)? || self.poll_use_handle(tick)? {
            return Ok(true);
        }
        if let Some(deadline) = self.wait_until_tick {
            if held > self.baseline_held || tick.cx.evidence().tick >= deadline {
                self.wait_until_tick = None;
            } else {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn poll_gather_handle(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        let Some(handle) = self.gather.take() else {
            return Ok(false);
        };
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.gather = Some(handle);
                Ok(true)
            }
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(res)) => {
                if res.end == gather::GatherEnd::Full {
                    return Err(ActionError::Failed(Arc::from(
                        "gather pack filled before target quantity",
                    )));
                }
                Ok(false)
            }
        }
    }

    fn poll_use_handle(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        let Some(handle) = self.use_on.take() else {
            return Ok(false);
        };
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.use_on = Some(handle);
                Ok(true)
            }
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(_)) => {
                self.wait_until_tick = Some(tick.cx.evidence().tick.saturating_add(6));
                Ok(true)
            }
        }
    }

    fn start_ground(
        &mut self,
        request: &AcquireRequest,
        data: &SelectedGameData,
        planned: &PlannedDag,
        tick: &mut NativeTick<'_>,
        here: WorldTile,
    ) -> Result<StepOutcome, ActionError> {
        let now = tick.cx.evidence().tick;
        let excluded = selection_exclusions(&self.excluded, &self.lost, now);
        let query = PlacementQuery {
            data,
            recipes: &planned.recipes,
            snapshot: tick.cx.snapshot(),
            here,
            excluded: &excluded,
            allow_wilderness: stations::effective_allow_wilderness(request.walk, &tick.cx),
            wilderness: tick.cx.wilderness(),
        };
        let Some(tile) = stations::nearest_ground_spawn(&query, self.item_id) else {
            if spawns_cooling(&self.lost, now) {
                return Ok(StepOutcome::Pending);
            }
            return Err(ActionError::Blocked(Arc::from(
                "supply-missing: no reachable ground spawn remains",
            )));
        };
        self.active_tile = Some(tile);
        if here != tile
            && (self.reached_tile != Some(tile) || stations::tile_dist_sq(here, tile) > 2)
        {
            self.walk = Some(PrereqWalk::begin(
                walk_request(
                    request,
                    tile,
                    1,
                    nav_planner::contract::ArrivalKind::Reach,
                    tick,
                ),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(StepOutcome::Pending);
        }
        let name = item_label(data, self.item_id);
        self.ground = Some(PrereqGroundTake::begin(
            ReachArgs {
                kind: ReachKind::Ground {
                    id: self.item_id,
                    obj: name,
                },
                op: Arc::from("Take"),
                anchor: Some(tile),
                radius: 4,
                wait_if_missing: true,
                target_tile: Some(tile),
                reachable_only: false,
                approach: ApproachMode::default(),
            },
            tick.actions,
            &mut tick.cx,
        )?);
        self.spot_wait_deadline = Some(tick.cx.evidence().tick.saturating_add(MAX_SPOT_WAIT_TICKS));
        Ok(StepOutcome::Pending)
    }

    fn start_catalog(
        &mut self,
        request: &AcquireRequest,
        planned: &PlannedDag,
        tick: &mut NativeTick<'_>,
        here: WorldTile,
        method_id: &str,
    ) -> Result<StepOutcome, ActionError> {
        let catalog = planned.gather.as_ref().ok_or_else(|| {
            ActionError::Unavailable(Arc::from("gather catalog unavailable for DAG gather step"))
        })?;
        let method_idx = catalog
            .methods()
            .iter()
            .position(|m| *m.id.0 == *method_id)
            .ok_or_else(|| {
                ActionError::Unavailable(Arc::from(format!("unknown gather method {method_id}")))
            })?;
        let spot = pick_catalog_spot(
            catalog,
            &planned.recipes,
            method_idx,
            here,
            &self.excluded,
            (request, tick),
        )?;
        self.active_tile = Some(spot);
        if stations::tile_dist_sq(here, spot) > 144 {
            self.walk = Some(PrereqWalk::begin(
                walk_request(
                    request,
                    spot,
                    6,
                    nav_planner::contract::ArrivalKind::Area,
                    tick,
                ),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(StepOutcome::Pending);
        }
        self.launch_gather_run(catalog, method_idx, spot, tick)
    }

    fn launch_gather_run(
        &mut self,
        catalog: &Arc<GatherCatalog>,
        method_idx: usize,
        spot: WorldTile,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        let Some(selected) = self.select_gather_spot(catalog, method_idx, spot, tick)? else {
            return Ok(StepOutcome::Pending);
        };
        let now = tick.cx.evidence().tick;
        if spot_terminally_unavailable(&selected.outcome) {
            self.spot_wait_deadline = None;
            self.excluded.push(spot);
            return Ok(StepOutcome::Pending);
        }
        let Some(target) = selected.target else {
            self.expire_spot_wait(spot, now);
            return Ok(StepOutcome::Pending);
        };
        let snapshot = tick.cx.snapshot();
        if let Some(walk_req) = target
            .approach(snapshot, tick.cx.evidence(), tick.walk_danger)
            .map_err(|e| ActionError::Unavailable(Arc::from(e.to_string())))?
        {
            self.spot_wait_deadline = None;
            self.walk = Some(PrereqWalk::begin(walk_req, tick.actions, &mut tick.cx)?);
            return Ok(StepOutcome::Pending);
        }
        if target.class != select::PlacementClass::Live {
            self.expire_spot_wait(spot, now);
            return Ok(StepOutcome::Pending);
        }
        self.spot_wait_deadline = None;
        self.begin_gather_handle(target.plan, catalog, tick)?;
        Ok(StepOutcome::Pending)
    }

    fn select_gather_spot(
        &mut self,
        catalog: &Arc<GatherCatalog>,
        method_idx: usize,
        spot: WorldTile,
        tick: &NativeTick<'_>,
    ) -> Result<Option<select::SelectionResult>, ActionError> {
        let snapshot = tick.cx.snapshot();
        let (Some(world), Some(stats), Some(locs), Some(npcs), Some(here)) = (
            snapshot.world(),
            snapshot.stats(),
            snapshot.locs(),
            snapshot.npcs(),
            snapshot.here(),
        ) else {
            return Ok(None);
        };
        let skill = catalog.methods()[method_idx].skill;
        let stat_idx = skill_stat_index(skill, stats.value)?;
        let gather_settings = settings::GathererSettings {
            target_preference: "Nearest".into(),
            ..settings::GathererSettings::default()
        };
        let area = gatherer::WorkArea {
            mode: gatherer::AreaMode::Start,
            anchor: spot,
            radius: 14,
        };
        Ok(Some(select::select_for_quest(
            catalog,
            &[method_idx],
            &gather_settings,
            area,
            select::SelectionObservation {
                snapshot: Some(snapshot),
                walk_danger: tick.walk_danger,
                world: world.value,
                locs: locs.value,
                npcs: npcs.value,
                here: here.value,
                now: tick.cx.evidence().tick,
                skill_stat: stat_idx,
                fishing: &mut self.fishing,
                collision: tick.frame.compiled.collision,
            },
            snapshot,
        )))
    }

    fn expire_spot_wait(&mut self, spot: WorldTile, now: u64) {
        if self.spot_clock_expired(now) {
            self.excluded.push(spot);
        }
    }

    fn spot_clock_expired(&mut self, now: u64) -> bool {
        let deadline = *self
            .spot_wait_deadline
            .get_or_insert(now.saturating_add(MAX_SPOT_WAIT_TICKS));
        if now < deadline {
            return false;
        }
        self.spot_wait_deadline = None;
        true
    }

    fn begin_gather_handle(
        &mut self,
        plan: select::TargetPlan,
        catalog: &Arc<GatherCatalog>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        self.gather = Some(tick.actions.begin::<gather::GatherRun>(
            gather::GatherRunArgs {
                target: plan,
                catalog: Arc::clone(catalog),
                stall_ticks: 16,
                quest_owned: true,
                timing: None,
            },
            &mut tick.cx,
        )?);
        Ok(())
    }

    fn start_world_harvest(
        &mut self,
        request: &AcquireRequest,
        data: &SelectedGameData,
        planned: &PlannedDag,
        tick: &mut NativeTick<'_>,
        harvest_id: &str,
    ) -> Result<StepOutcome, ActionError> {
        let Some(here) = tick.cx.snapshot().here().map(|h| h.value) else {
            return Ok(StepOutcome::Pending);
        };
        let held_now = tick.cx.snapshot().stock().held(self.item_id).unwrap_or(0);
        let row = lookup_harvest(&planned.recipes, harvest_id).ok_or_else(|| {
            ActionError::Unavailable(Arc::from(format!("missing harvest {harvest_id}")))
        })?;
        let query = PlacementQuery {
            data,
            recipes: &planned.recipes,
            snapshot: tick.cx.snapshot(),
            here,
            excluded: &self.excluded,
            allow_wilderness: stations::effective_allow_wilderness(request.walk, &tick.cx),
            wilderness: tick.cx.wilderness(),
        };
        let Some(tile) = stations::nearest_harvest_tile(&query, row) else {
            return Err(ActionError::Blocked(Arc::from(format!(
                "supply-missing: no reachable harvest site for {harvest_id}"
            ))));
        };
        self.active_tile = Some(tile);
        if stations::tile_dist_sq(here, tile) > 4 {
            self.walk = Some(PrereqWalk::begin(
                walk_request(
                    request,
                    tile,
                    1,
                    nav_planner::contract::ArrivalKind::Area,
                    tick,
                ),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(StepOutcome::Pending);
        }
        self.dispatch_harvest_action(row, tile, here, held_now, tick)
    }

    fn dispatch_harvest_action(
        &mut self,
        row: &Harvest,
        anchor: WorldTile,
        here: WorldTile,
        held_now: i32,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        if let Some(held_tool) = row.held {
            let req = harvest_use_on_req(row, held_tool, here, tick)?;
            let Some(req) = req else {
                self.expire_spot_wait(anchor, tick.cx.evidence().tick);
                return Ok(StepOutcome::Pending);
            };
            self.spot_wait_deadline = None;
            self.baseline_held = held_now;
            self.use_on = Some(tick.actions.begin::<UseOnAction>(req, &mut tick.cx)?);
            return Ok(StepOutcome::Pending);
        }
        let loc_id = row.locs.first().copied();
        let op = row.op.clone().ok_or_else(|| {
            ActionError::Unavailable(Arc::from(format!("harvest {} missing loc op", row.id)))
        })?;
        self.spot_wait_deadline = None;
        self.reach = Some(PrereqReach::begin(
            ReachArgs {
                kind: ReachKind::Loc {
                    id: loc_id,
                    name: None,
                },
                op,
                anchor: Some(anchor),
                radius: 10,
                wait_if_missing: true,
                target_tile: None,
                reachable_only: false,
                approach: ApproachMode::default(),
            },
            tick.actions,
            &mut tick.cx,
        )?);
        Ok(StepOutcome::Pending)
    }
}

fn site_target_missing(row: &Harvest, anchor: WorldTile, snapshot: SnapshotView<'_>) -> bool {
    let Some(locs) = snapshot.locs() else {
        return false;
    };
    !locs.value.iter().any(|loc| {
        row.locs.contains(&loc.id)
            && stations::tile_dist_sq(anchor, loc.tile) <= HARVEST_SITE_RADIUS_SQ
    })
}

fn note_lost_race(lost: &mut Vec<LostSpawn>, tile: WorldTile, now: u64) -> bool {
    let until = now.saturating_add(LOST_RACE_COOLDOWN_TICKS);
    let Some(index) = lost.iter().position(|entry| entry.tile == tile) else {
        lost.push(LostSpawn {
            tile,
            until,
            losses: 1,
        });
        return false;
    };
    lost[index].losses = lost[index].losses.saturating_add(1);
    lost[index].until = until;
    if lost[index].losses < MAX_LOST_RACES {
        return false;
    }
    lost.swap_remove(index);
    true
}

fn clear_lost_race(lost: &mut Vec<LostSpawn>, tile: WorldTile) {
    if let Some(index) = lost.iter().position(|entry| entry.tile == tile) {
        lost.swap_remove(index);
    }
}

fn spawns_cooling(lost: &[LostSpawn], now: u64) -> bool {
    lost.iter().any(|entry| entry.until > now)
}

fn selection_exclusions<'a>(
    excluded: &'a [WorldTile],
    lost: &[LostSpawn],
    now: u64,
) -> Cow<'a, [WorldTile]> {
    if !spawns_cooling(lost, now) {
        return Cow::Borrowed(excluded);
    }
    let mut all = excluded.to_vec();
    all.extend(lost.iter().filter(|e| e.until > now).map(|e| e.tile));
    Cow::Owned(all)
}

fn live_catalog_loc(
    method: &api::gather_methods::GatherMethod,
    here: WorldTile,
    excluded: &[WorldTile],
    allow_wilderness: bool,
    tick: &NativeTick<'_>,
) -> Option<WorldTile> {
    let locs = tick.cx.snapshot().locs()?;
    let wilderness = tick.cx.wilderness();
    let target_ids: Vec<i32> = known_rows(&method.targets)
        .iter()
        .filter_map(|t| match t.entity {
            api::selected::EntityId::Loc(id) => Some(id),
            api::selected::EntityId::Npc(_) | api::selected::EntityId::Obj(_) => None,
        })
        .collect();
    let live = locs
        .value
        .iter()
        .filter(|l| {
            target_ids.contains(&l.id)
                && stations::wilderness_allowed(allow_wilderness, wilderness, l.tile)
                && !excluded.contains(&l.tile)
        })
        .min_by_key(|l| stations::tile_dist_sq(here, l.tile))?;
    (stations::tile_dist_sq(here, live.tile) <= 196).then_some(live.tile)
}

fn pick_catalog_spot(
    catalog: &GatherCatalog,
    recipes: &api::recipes::RecipeCatalog,
    method_idx: usize,
    here: WorldTile,
    excluded: &[WorldTile],
    ctx: (&AcquireRequest, &NativeTick<'_>),
) -> Result<WorldTile, ActionError> {
    let (request, tick) = ctx;
    let method = &catalog.methods()[method_idx];
    let allow_wilderness = stations::effective_allow_wilderness(request.walk, &tick.cx);
    if let Some(tile) = live_catalog_loc(method, here, excluded, allow_wilderness, tick) {
        return Ok(tile);
    }
    let members = tick.cx.snapshot().world().is_some_and(|w| w.value.members);
    let wilderness = tick.cx.wilderness();
    known_rows(&method.spots)
        .iter()
        .map(|s| s.origin)
        .filter(|t| {
            (members || recipes.free_tile(t.x, t.z))
                && stations::wilderness_allowed(allow_wilderness, wilderness, *t)
                && !excluded.contains(t)
        })
        .min_by_key(|t| stations::tile_dist_sq(here, *t))
        .ok_or_else(|| ActionError::Blocked(Arc::from("no reachable gather spot remains")))
}

#[cfg(test)]
#[path = "gather_step_tests.rs"]
mod tests;
