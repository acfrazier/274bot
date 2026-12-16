//! Ground spawn, `GatherCatalog` skill resource, and world-harvest execution.

use std::sync::Arc;
use std::task::Poll;

use api::game_data::SelectedGameData;
use api::gather_methods::{known_rows, GatherCatalog, GatherSkill};
use api::ground_take::TakeOutcome;
use api::recipes::Harvest;
use api::snapshot::{ItemView, LocView, NpcView, SnapshotView, WorldTile};

use super::demand::lookup_harvest;
use super::stations::{self, PlacementQuery};
use super::StepOutcome;
use crate::acquire::dag::HarvestOp;
use crate::acquire::{AcquireRequest, PlannedDag};
use crate::gatherer::{self, gather, select, settings};
use crate::interact::InteractReq;
use crate::native::{ActionError, ActionHandle, NativeActions, NativeTick, WalkEnd, WalkRequest};
use crate::quester::families::reach::{ApproachMode, ReachArgs, ReachKind};
use crate::quester::families::UseOnAction;
use crate::quester::prereq::reach::{PrereqGroundTake, PrereqReach};
use crate::quester::prereq::walk::PrereqWalk;

const MAX_SPOT_WAIT_TICKS: u64 = 40;

enum GatherFlavor {
    Ground,
    Harvest(HarvestOp),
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
    active_tile: Option<WorldTile>,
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
            active_tile: None,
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
        if self.poll_active(tick, held)? {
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

    fn poll_active(&mut self, tick: &mut NativeTick<'_>, held: i32) -> Result<bool, ActionError> {
        if let Some(mut walk) = self.walk.take() {
            match walk.poll(tick.actions, &mut tick.cx, tick.state) {
                Poll::Pending => {
                    self.walk = Some(walk);
                    return Ok(true);
                }
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Ready(Ok(receipt)) => {
                    if receipt.end != WalkEnd::Arrived {
                        if let Some(tile) = self.active_tile.take() {
                            self.excluded.push(tile);
                        }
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
                Poll::Ready(Err(err)) => return Err(err),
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
                    if let Some(tile) = self.active_tile.take() {
                        self.excluded.push(tile);
                    }
                    return Ok(false);
                }
                self.ground = Some(ground);
                Ok(true)
            }
            Poll::Ready(Err(err)) => {
                self.spot_wait_deadline = None;
                Err(err)
            }
            Poll::Ready(Ok(TakeOutcome::Picked { .. })) => {
                self.spot_wait_deadline = None;
                Ok(false)
            }
            Poll::Ready(Ok(_)) => {
                self.spot_wait_deadline = None;
                if let Some(tile) = self.active_tile.take() {
                    self.excluded.push(tile);
                }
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
        let query = PlacementQuery {
            data,
            recipes: &planned.recipes,
            snapshot: tick.cx.snapshot(),
            here,
            excluded: &self.excluded,
            allow_wilderness: stations::effective_allow_wilderness(request.walk, &tick.cx),
            wilderness: tick.cx.wilderness(),
        };
        let Some(tile) = stations::nearest_ground_spawn(&query, self.item_id) else {
            return Err(ActionError::Blocked(Arc::from(
                "supply-missing: no reachable ground spawn remains",
            )));
        };
        self.active_tile = Some(tile);
        if stations::tile_dist_sq(here, tile) > 2 {
            self.walk = Some(PrereqWalk::begin(
                area_walk(request, tile, 1, tick),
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
                area_walk(request, spot, 6, tick),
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
        let deadline = *self
            .spot_wait_deadline
            .get_or_insert(now.saturating_add(MAX_SPOT_WAIT_TICKS));
        if now >= deadline {
            self.spot_wait_deadline = None;
            self.excluded.push(spot);
        }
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
                area_walk(request, tile, 1, tick),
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
                return Ok(StepOutcome::Pending);
            };
            self.baseline_held = held_now;
            self.use_on = Some(tick.actions.begin::<UseOnAction>(req, &mut tick.cx)?);
            return Ok(StepOutcome::Pending);
        }
        let loc_id = row.locs.first().copied();
        let op = row.op.clone().ok_or_else(|| {
            ActionError::Unavailable(Arc::from(format!("harvest {} missing loc op", row.id)))
        })?;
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

fn harvest_use_on_req(
    row: &Harvest,
    held_id: i32,
    here: WorldTile,
    tick: &NativeTick<'_>,
) -> Result<Option<InteractReq>, ActionError> {
    let snapshot = tick.cx.snapshot();
    let inv = snapshot
        .inventory()
        .ok_or_else(|| ActionError::Unavailable(Arc::from("inventory unavailable")))?;
    let source = inv
        .value
        .iter()
        .find(|i| i.def.id == held_id && i.count > 0)
        .ok_or_else(|| ActionError::Unavailable(Arc::from("harvest container/tool missing")))?;
    if !row.locs.is_empty() {
        return Ok(loc_harvest_use_on(&row.locs, source, here, snapshot));
    }
    Ok(npc_harvest_use_on(&row.npcs, source, here, snapshot))
}

fn loc_harvest_use_on(
    loc_ids: &[i32],
    source: &ItemView,
    here: WorldTile,
    snapshot: SnapshotView<'_>,
) -> Option<InteractReq> {
    let loc: &LocView = snapshot
        .locs()?
        .value
        .iter()
        .filter(|l| loc_ids.contains(&l.id))
        .min_by_key(|l| stations::tile_dist_sq(here, l.tile))?;
    let item_name = source
        .def
        .name
        .clone()
        .unwrap_or_else(|| format!("item_{}", source.def.id));
    Some(InteractReq::UseOn {
        name: item_name,
        kind: "loc".into(),
        target_name: loc.name.clone(),
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        index: None,
        source_item_id: Some(source.def.id),
        source_item_slot: Some(source.slot),
        target_item_id: Some(loc.id),
        target_item_slot: None,
    })
}

fn npc_harvest_use_on(
    npc_ids: &[i32],
    source: &ItemView,
    here: WorldTile,
    snapshot: SnapshotView<'_>,
) -> Option<InteractReq> {
    let npc: &NpcView = snapshot
        .npcs()?
        .value
        .iter()
        .filter(|n| npc_matches_ids(n, npc_ids))
        .min_by_key(|n| stations::tile_dist_sq(here, n.network))?;
    let item_name = source
        .def
        .name
        .clone()
        .unwrap_or_else(|| format!("item_{}", source.def.id));
    Some(InteractReq::UseOn {
        name: item_name,
        kind: "npc".into(),
        target_name: npc.name.clone(),
        x: npc.network.x,
        z: npc.network.z,
        level: npc.network.level,
        index: Some(npc.index as i32),
        source_item_id: Some(source.def.id),
        source_item_slot: Some(source.slot),
        target_item_id: npc.r#type.map(|t| t as i32),
        target_item_slot: None,
    })
}

fn npc_matches_ids(npc: &NpcView, npc_ids: &[i32]) -> bool {
    npc.r#type.is_some_and(|t| npc_ids.contains(&(t as i32)))
}

fn spot_terminally_unavailable(outcome: &select::Selection) -> bool {
    matches!(
        outcome,
        select::Selection::Danger(select::DangerFailure::Denied { .. })
            | select::Selection::InvalidGoals(_)
            | select::Selection::NoStand
    )
}

fn skill_stat_index(
    skill: GatherSkill,
    stats: &[api::snapshot::StatView],
) -> Result<i32, ActionError> {
    let want = match skill {
        GatherSkill::Woodcutting => "woodcutting",
        GatherSkill::Mining => "mining",
        GatherSkill::Fishing => "fishing",
    };
    stats
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(want))
        .map(|s| s.index)
        .ok_or_else(|| {
            ActionError::Unavailable(Arc::from(format!("missing {want} stat in snapshot")))
        })
}

fn item_label(data: &SelectedGameData, id: i32) -> Arc<str> {
    data.item_by_id(id)
        .and_then(|i| i.name.as_deref())
        .map_or_else(|| Arc::from(format!("item_{id}")), Arc::from)
}

fn area_walk(
    request: &AcquireRequest,
    target: WorldTile,
    radius: u16,
    tick: &NativeTick<'_>,
) -> WalkRequest {
    WalkRequest {
        dialogue_prefer: None,
        target,
        candidate_goals: None,
        loc_id: None,
        radius,
        arrival: nav_planner::contract::ArrivalKind::Area,
        options: request.walk,
        required_after: tick.cx.evidence(),
        evidence: None,
        cross: Box::default(),
        avoid: Box::new([]),
        protect: false,
        food_guard: false,
        cure_guard: false,
        allow: Default::default(),
    }
}
