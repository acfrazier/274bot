//! Recipe production step (`Smelt`, `Smith`, `SpinWheel`, `CraftUseOn`, `Cook`, `Mill`).
//!
//! All station ops, modal interfaces, menu row ids, choice labels and windmill
//! geometry come from `Recipe` and `RecipeCatalog`; zero game ids or world
//! coordinates are hardcoded in this module.

use std::sync::Arc;
use std::task::Poll;

use api::game_data::SelectedGameData;
use api::recipes::{Recipe, RecipeCatalog, RecipeKind, RecipeUi, Windmill};
use api::snapshot::{LocView, SnapshotView, WorldTile};
use api::stock::Stock;

use super::demand::can_run_recipe;
use super::stations::{self, PlacementQuery};
use super::StepOutcome;
use crate::acquire::AcquireRequest;
use crate::interact::InteractReq;
use crate::native::{ActionError, ActionHandle, NativeActions, NativeTick, WalkEnd, WalkRequest};
use crate::native_production::{MakeMachine, MakeRequest};
use crate::prereq::reach::PrereqReach;
use crate::prereq::walk::PrereqWalk;
use crate::reach::UseOnAction;
use crate::reach::{ApproachMode, ReachArgs, ReachKind};

const MAX_STATION_LOC_WAIT_TICKS: u64 = 8;
const MAX_CHOICE_WAIT_TICKS: u64 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MillStage {
    FillHopper,
    OperateControls,
    EmptyBin,
}

pub(crate) struct DagCraftStep {
    product_id: i32,
    desired: i32,
    walk: Option<PrereqWalk>,
    reach: Option<PrereqReach>,
    use_on: Option<ActionHandle<UseOnAction>>,
    make: Option<ActionHandle<MakeMachine>>,
    excluded: Vec<WorldTile>,
    active_station: Option<WorldTile>,
    trigger_ready: bool,
    wait_until_tick: Option<u64>,
    station_wait_deadline: Option<u64>,
    choice_wait_deadline: Option<u64>,
    held_before: i32,
    inputs_before: Vec<(i32, i32)>,
    mill_stage: MillStage,
}

impl DagCraftStep {
    pub(crate) fn new(product_id: i32, desired: i32) -> Self {
        Self {
            product_id,
            desired,
            walk: None,
            reach: None,
            use_on: None,
            make: None,
            excluded: Vec::new(),
            active_station: None,
            trigger_ready: false,
            wait_until_tick: None,
            station_wait_deadline: None,
            choice_wait_deadline: None,
            held_before: 0,
            inputs_before: Vec::new(),
            mill_stage: MillStage::FillHopper,
        }
    }

    pub(crate) fn waiting(&self) -> bool {
        self.walk.is_some()
            || self.reach.is_some()
            || self.use_on.is_some()
            || self.make.is_some()
            || self.wait_until_tick.is_some()
    }

    pub(crate) fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(mut walk) = self.walk.take() {
            walk.cancel();
        }
        if let Some(mut reach) = self.reach.take() {
            reach.cancel();
        }
        if let Some(handle) = self.use_on.take() {
            actions.cancel(handle);
        }
        if let Some(handle) = self.make.take() {
            actions.cancel(handle);
        }
        self.trigger_ready = false;
        self.wait_until_tick = None;
        self.station_wait_deadline = None;
        self.choice_wait_deadline = None;
    }

    pub(crate) fn poll(
        &mut self,
        request: &AcquireRequest,
        data: &SelectedGameData,
        recipes: &RecipeCatalog,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        let stock = tick.cx.snapshot().stock();
        if stock.held(self.product_id).unwrap_or(0) >= self.desired {
            self.cancel(tick.actions);
            return Ok(StepOutcome::Done);
        }
        if self.poll_active(recipe, tick)? {
            return Ok(StepOutcome::Pending);
        }
        if self.trigger_ready {
            return self.after_trigger(recipe, tick);
        }
        if !can_run_recipe(&stock, recipe) && recipe.kind != RecipeKind::Mill {
            return Ok(StepOutcome::Shortfall);
        }
        if !tick.cx.may_continue_this_tick() {
            return Ok(StepOutcome::Pending);
        }
        if recipe.kind == RecipeKind::Mill {
            self.drive_mill(request, data, recipes, recipe, tick)
        } else {
            self.start_recipe(request, data, recipes, recipe, tick)
        }
    }

    fn poll_active(
        &mut self,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<bool, ActionError> {
        if let Some(mut walk) = self.walk.take() {
            match walk.poll(tick.actions, &mut tick.cx, tick.state) {
                Poll::Pending => {
                    self.walk = Some(walk);
                    return Ok(true);
                }
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Ready(Ok(receipt)) => {
                    if receipt.end != WalkEnd::Arrived {
                        if let Some(tile) = self.active_station.take() {
                            self.excluded.push(tile);
                        }
                    }
                }
            }
        }
        if self.poll_triggers(recipe, tick)? || self.poll_make_or_wait(recipe, tick)? {
            return Ok(true);
        }
        Ok(false)
    }

    fn poll_triggers(
        &mut self,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<bool, ActionError> {
        if let Some(mut reach) = self.reach.take() {
            match reach.poll(tick.actions, &mut tick.cx, tick.state) {
                Poll::Pending => {
                    self.reach = Some(reach);
                    return Ok(true);
                }
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Ready(Ok(false)) => {
                    return Err(ActionError::Failed(Arc::from("station trigger failed")))
                }
                Poll::Ready(Ok(true)) => self.note_triggered(recipe, tick),
            }
        }
        if let Some(handle) = self.use_on.take() {
            match tick.actions.poll(&handle, &mut tick.cx) {
                Poll::Pending => {
                    self.use_on = Some(handle);
                    return Ok(true);
                }
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Ready(Ok(_)) => self.note_triggered(recipe, tick),
            }
        }
        Ok(false)
    }

    fn note_triggered(&mut self, recipe: &Recipe, tick: &NativeTick<'_>) {
        if recipe.kind == RecipeKind::Mill || recipe.ui == RecipeUi::Direct {
            self.wait_until_tick = Some(tick.cx.evidence().tick.saturating_add(5));
        } else {
            self.trigger_ready = true;
            self.choice_wait_deadline = Some(
                tick.cx
                    .evidence()
                    .tick
                    .saturating_add(MAX_CHOICE_WAIT_TICKS),
            );
        }
    }

    fn poll_make_or_wait(
        &mut self,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<bool, ActionError> {
        if let Some(handle) = self.make.take() {
            match tick.actions.poll(&handle, &mut tick.cx) {
                Poll::Pending => {
                    self.make = Some(handle);
                    return Ok(true);
                }
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Ready(Ok(receipt)) => {
                    if receipt.shortfall
                        && receipt.held <= self.held_before
                        && !inputs_decreased(&tick.cx.snapshot().stock(), &self.inputs_before)
                    {
                        return Err(ActionError::Failed(Arc::from(
                            "production timed out without consuming inputs",
                        )));
                    }
                    return Ok(false);
                }
            }
        }
        if let Some(deadline) = self.wait_until_tick {
            let moved = recipe.kind != RecipeKind::Mill
                && inputs_decreased(&tick.cx.snapshot().stock(), &self.inputs_before);
            if moved || tick.cx.evidence().tick >= deadline {
                self.wait_until_tick = None;
            } else {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn after_trigger(
        &mut self,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        if recipe.ui == RecipeUi::Choice {
            return self.answer_modal_choice(recipe, tick);
        }
        if recipe.station.is_some() {
            let now = tick.cx.evidence().tick;
            let deadline = *self
                .choice_wait_deadline
                .get_or_insert_with(|| now.saturating_add(12));
            let snap = tick.cx.snapshot();
            let menu_open = snap
                .make_products()
                .is_some_and(|rows| !rows.value.is_empty())
                || snap.main_make().is_some_and(|rows| !rows.value.is_empty());
            if !menu_open && now < deadline {
                return Ok(StepOutcome::Pending);
            }
        }
        self.trigger_ready = false;
        self.choice_wait_deadline = None;
        let stock = tick.cx.snapshot().stock();
        self.held_before = stock.held(self.product_id).unwrap_or(0);
        self.inputs_before = capture_inputs(&stock, recipe);
        let items_per = i32::try_from(recipe.yield_of(self.product_id).max(1)).unwrap_or(1);
        let menu_id = recipe.menu_item.unwrap_or(self.product_id);
        let make_x = recipe.ui == RecipeUi::MakeX;
        self.make = Some(tick.actions.begin::<MakeMachine>(
            MakeRequest {
                product_id: self.product_id,
                menu_id,
                qty: self.desired,
                items_per_process: items_per,
                after_trigger: true,
                make_x,
                allow_shortfall: true,
            },
            &mut tick.cx,
        )?);
        if tick.cx.may_continue_this_tick() {
            self.poll_make_or_wait(recipe, tick)?;
        }
        Ok(StepOutcome::Pending)
    }

    fn answer_modal_choice(
        &mut self,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        let now = tick.cx.evidence().tick;
        let label = recipe
            .choice_label
            .as_deref()
            .ok_or_else(|| ActionError::Unavailable(Arc::from("choice recipe missing label")))?;
        let lower = label.to_ascii_lowercase();
        if let Some(component_id) = find_modal_component(tick.cx.snapshot(), &lower) {
            if !tick.cx.may_continue_this_tick() {
                return Ok(StepOutcome::Pending);
            }
            let _ = tick.cx.emit(InteractReq::IfButton { component_id })?;
            self.trigger_ready = false;
            self.choice_wait_deadline = None;
            self.wait_until_tick = Some(now.saturating_add(4));
            return Ok(StepOutcome::Pending);
        }
        if self.choice_wait_deadline.is_some_and(|d| now >= d) {
            self.trigger_ready = false;
            self.choice_wait_deadline = None;
            return Err(ActionError::Failed(Arc::from(
                "production choice modal did not appear within deadline",
            )));
        }
        Ok(StepOutcome::Pending)
    }

    fn start_recipe(
        &mut self,
        request: &AcquireRequest,
        data: &SelectedGameData,
        recipes: &RecipeCatalog,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        if tick.cx.snapshot().here().is_none() {
            return Ok(StepOutcome::Pending);
        }
        let stock = tick.cx.snapshot().stock();
        self.held_before = stock.held(self.product_id).unwrap_or(0);
        self.inputs_before = capture_inputs(&stock, recipe);
        if recipe.station.is_some() {
            return self.start_station_recipe(request, data, recipes, recipe, tick);
        }
        let (first_id, second_id) = held_pair(recipe)?;
        let req = held_on_held_req(tick.cx.snapshot(), first_id, second_id)?;
        self.use_on = Some(tick.actions.begin::<UseOnAction>(req, &mut tick.cx)?);
        Ok(StepOutcome::Pending)
    }

    fn start_station_recipe(
        &mut self,
        request: &AcquireRequest,
        data: &SelectedGameData,
        recipes: &RecipeCatalog,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        let Some(here) = tick.cx.snapshot().here().map(|h| h.value) else {
            return Ok(StepOutcome::Pending);
        };
        let station = recipe.station.expect("station recipe");
        let query = PlacementQuery {
            data,
            recipes,
            snapshot: tick.cx.snapshot(),
            here,
            excluded: &self.excluded,
            allow_wilderness: stations::effective_allow_wilderness(request.walk, &tick.cx),
            wilderness: tick.cx.wilderness(),
        };
        let Some((anchor, loc_ids)) = stations::nearest_station(&query, station) else {
            return Err(ActionError::Blocked(Arc::from(
                "no reachable production station for recipe",
            )));
        };
        self.active_station = Some(anchor);
        if stations::tile_dist_sq(here, anchor) > 4 {
            self.station_wait_deadline = None;
            self.walk = Some(PrereqWalk::begin(
                station_walk(request, anchor, tick),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(StepOutcome::Pending);
        }
        if let Some(op) = recipe.station_op.as_deref() {
            self.station_wait_deadline = None;
            self.begin_station_click(op, (anchor, here), &loc_ids, tick)?;
            return Ok(StepOutcome::Pending);
        }
        self.begin_station_use_on(recipe, (anchor, here), &loc_ids, tick)
    }

    fn begin_station_use_on(
        &mut self,
        recipe: &Recipe,
        tiles: (WorldTile, WorldTile),
        loc_ids: &[i32],
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        let (anchor, here) = tiles;
        let Some(loc) = find_station_loc(tick.cx.snapshot(), loc_ids, here) else {
            self.expire_missing_station(anchor, tick.cx.evidence().tick);
            return Ok(StepOutcome::Pending);
        };
        self.station_wait_deadline = None;
        let use_id = recipe.inputs.first().map_or(0, |i| i.item);
        let req = held_on_loc_req(tick.cx.snapshot(), use_id, loc)?;
        self.use_on = Some(tick.actions.begin::<UseOnAction>(req, &mut tick.cx)?);
        Ok(StepOutcome::Pending)
    }

    fn expire_missing_station(&mut self, anchor: WorldTile, now: u64) {
        let deadline = *self
            .station_wait_deadline
            .get_or_insert(now.saturating_add(MAX_STATION_LOC_WAIT_TICKS));
        if now >= deadline {
            self.station_wait_deadline = None;
            self.excluded.push(anchor);
        }
    }

    fn begin_station_click(
        &mut self,
        op: &str,
        tiles: (WorldTile, WorldTile),
        loc_ids: &[i32],
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        let (anchor, here) = tiles;
        let loc_id = find_station_loc(tick.cx.snapshot(), loc_ids, here)
            .map(|l| l.id)
            .or_else(|| loc_ids.first().copied());
        self.reach = Some(PrereqReach::begin(
            ReachArgs {
                kind: ReachKind::Loc {
                    id: loc_id,
                    name: None,
                },
                op: Arc::from(op),
                anchor: Some(anchor),
                radius: 8,
                wait_if_missing: true,
                target_tile: None,
                reachable_only: false,
                approach: ApproachMode::default(),
            },
            tick.actions,
            &mut tick.cx,
        )?);
        Ok(())
    }

    fn drive_mill(
        &mut self,
        request: &AcquireRequest,
        data: &SelectedGameData,
        recipes: &RecipeCatalog,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        let Some(here) = tick.cx.snapshot().here().map(|h| h.value) else {
            return Ok(StepOutcome::Pending);
        };
        let query = PlacementQuery {
            data,
            recipes,
            snapshot: tick.cx.snapshot(),
            here,
            excluded: &self.excluded,
            allow_wilderness: stations::effective_allow_wilderness(request.walk, &tick.cx),
            wilderness: tick.cx.wilderness(),
        };
        let Some(mill) = stations::nearest_windmill(&query).cloned() else {
            return Err(ActionError::Blocked(Arc::from(
                "no reachable windmill for milling recipe",
            )));
        };
        let grain_id = recipe.inputs.first().map_or(0, |i| i.item);
        let has_grain = tick.cx.snapshot().stock().held(grain_id).unwrap_or(0) > 0;
        self.inputs_before = capture_inputs(&tick.cx.snapshot().stock(), recipe);
        match self.mill_stage {
            MillStage::FillHopper if has_grain => {
                self.drive_mill_fill(request, &mill, (here, grain_id), tick)?
            }
            MillStage::FillHopper => self.mill_stage = MillStage::EmptyBin,
            MillStage::OperateControls => {
                self.drive_mill_controls(request, &mill, (here, has_grain), tick)?
            }
            MillStage::EmptyBin => self.drive_mill_empty(request, &mill, here, tick)?,
        }
        Ok(StepOutcome::Pending)
    }

    fn drive_mill_fill(
        &mut self,
        request: &AcquireRequest,
        mill: &Windmill,
        state: (WorldTile, i32),
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        let (here, grain_id) = state;
        let hopper_tile = mill.hopper.to_world_tile();
        self.active_station = Some(hopper_tile);
        if here.level != hopper_tile.level || stations::tile_dist_sq(here, hopper_tile) > 36 {
            self.station_wait_deadline = None;
            self.walk = Some(PrereqWalk::begin(
                stations::walk_request(request, hopper_tile, tick),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(());
        }
        let Some(loc) = find_station_loc(tick.cx.snapshot(), &mill.hopper_locs, here) else {
            self.expire_missing_station(hopper_tile, tick.cx.evidence().tick);
            return Ok(());
        };
        self.station_wait_deadline = None;
        let req = held_on_loc_req(tick.cx.snapshot(), grain_id, loc)?;
        self.use_on = Some(tick.actions.begin::<UseOnAction>(req, &mut tick.cx)?);
        self.mill_stage = MillStage::OperateControls;
        Ok(())
    }

    fn drive_mill_controls(
        &mut self,
        request: &AcquireRequest,
        mill: &Windmill,
        state: (WorldTile, bool),
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        let (here, has_grain) = state;
        let controls_tile = mill.controls.to_world_tile();
        if here.level != controls_tile.level || stations::tile_dist_sq(here, controls_tile) > 36 {
            self.walk = Some(PrereqWalk::begin(
                stations::walk_request(request, controls_tile, tick),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(());
        }
        let loc_id = find_station_loc(tick.cx.snapshot(), &mill.control_locs, controls_tile)
            .map(|l| l.id)
            .or_else(|| mill.control_locs.first().copied());
        self.reach = Some(PrereqReach::begin(
            ReachArgs {
                kind: ReachKind::Loc {
                    id: loc_id,
                    name: None,
                },
                op: Arc::clone(&mill.control_op),
                anchor: Some(controls_tile),
                radius: 8,
                wait_if_missing: true,
                target_tile: None,
                reachable_only: false,
                approach: ApproachMode::default(),
            },
            tick.actions,
            &mut tick.cx,
        )?);
        self.mill_stage = if has_grain {
            MillStage::FillHopper
        } else {
            MillStage::EmptyBin
        };
        Ok(())
    }

    fn drive_mill_empty(
        &mut self,
        request: &AcquireRequest,
        mill: &Windmill,
        here: WorldTile,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        let bin_tile = mill.bin.to_world_tile();
        self.active_station = Some(bin_tile);
        if here.level != bin_tile.level || stations::tile_dist_sq(here, bin_tile) > 36 {
            self.walk = Some(PrereqWalk::begin(
                stations::walk_request(request, bin_tile, tick),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(());
        }
        let loc_id = find_station_loc(tick.cx.snapshot(), &mill.bin_locs, here)
            .map(|l| l.id)
            .or_else(|| mill.bin_locs.first().copied());
        self.reach = Some(PrereqReach::begin(
            ReachArgs {
                kind: ReachKind::Loc {
                    id: loc_id,
                    name: None,
                },
                op: Arc::clone(&mill.bin_op),
                anchor: Some(bin_tile),
                radius: 6,
                wait_if_missing: true,
                target_tile: None,
                reachable_only: false,
                approach: ApproachMode::default(),
            },
            tick.actions,
            &mut tick.cx,
        )?);
        Ok(())
    }
}

fn find_modal_component(snapshot: SnapshotView<'_>, lower: &str) -> Option<i32> {
    if let Some(opts) = snapshot.chat_options() {
        if let Some(opt) = opts
            .value
            .iter()
            .find(|o| o.text.to_ascii_lowercase().contains(lower))
        {
            return Some(opt.component_id);
        }
    }
    let widgets = snapshot.widgets()?;
    widgets
        .value
        .iter()
        .find(|w| widget_matches_label(w, lower))
        .map(|w| w.component_id)
}

fn widget_matches_label(widget: &api::snapshot::WidgetView, lower: &str) -> bool {
    let matches_button = widget
        .button_text
        .as_deref()
        .is_some_and(|t| t.to_ascii_lowercase().contains(lower));
    let matches_text = widget.button_type != 0
        && widget
            .text
            .as_deref()
            .is_some_and(|t| t.to_ascii_lowercase().contains(lower));
    matches_button || matches_text
}

fn capture_inputs(stock: &Stock<'_>, recipe: &Recipe) -> Vec<(i32, i32)> {
    recipe
        .inputs
        .iter()
        .map(|inp| (inp.item, stock.held(inp.item).unwrap_or(0)))
        .collect()
}

fn inputs_decreased(stock: &Stock<'_>, before: &[(i32, i32)]) -> bool {
    before
        .iter()
        .any(|(id, prev)| stock.held(*id).unwrap_or(0) < *prev)
}

fn find_station_loc<'a>(
    snapshot: SnapshotView<'a>,
    loc_ids: &[i32],
    here: WorldTile,
) -> Option<&'a LocView> {
    snapshot
        .locs()?
        .value
        .iter()
        .filter(|l| loc_ids.contains(&l.id))
        .min_by_key(|l| stations::tile_dist_sq(here, l.tile))
}

fn held_pair(recipe: &Recipe) -> Result<(i32, i32), ActionError> {
    if let Some(&tool) = recipe.tools.first() {
        let inp = recipe
            .inputs
            .first()
            .ok_or_else(|| ActionError::Unavailable(Arc::from("recipe missing input")))?;
        return Ok((tool, inp.item));
    }
    if recipe.inputs.len() >= 2 {
        return Ok((recipe.inputs[0].item, recipe.inputs[1].item));
    }
    Err(ActionError::Unavailable(Arc::from(
        "stationless recipe requires two held items",
    )))
}

fn held_on_held_req(
    snapshot: SnapshotView<'_>,
    first_id: i32,
    second_id: i32,
) -> Result<InteractReq, ActionError> {
    let inv = snapshot
        .inventory()
        .ok_or_else(|| ActionError::Unavailable(Arc::from("inventory unavailable")))?;
    let a = inv
        .value
        .iter()
        .find(|i| i.def.id == first_id && i.count > 0)
        .ok_or_else(|| ActionError::Unavailable(Arc::from("first crafting item not held")))?;
    let b = inv
        .value
        .iter()
        .find(|i| {
            i.def.id == second_id && i.count > 0 && (first_id != second_id || i.slot != a.slot)
        })
        .ok_or_else(|| ActionError::Unavailable(Arc::from("second crafting item not held")))?;
    Ok(InteractReq::UseOn {
        name: a
            .def
            .name
            .clone()
            .unwrap_or_else(|| format!("item_{first_id}")),
        kind: "held".into(),
        target_name: b.def.name.clone(),
        x: 0,
        z: 0,
        level: 0,
        index: None,
        source_item_id: Some(first_id),
        source_item_slot: Some(a.slot),
        target_item_id: Some(second_id),
        target_item_slot: Some(b.slot),
    })
}

fn held_on_loc_req(
    snapshot: SnapshotView<'_>,
    item_id: i32,
    loc: &LocView,
) -> Result<InteractReq, ActionError> {
    let inv = snapshot
        .inventory()
        .ok_or_else(|| ActionError::Unavailable(Arc::from("inventory unavailable")))?;
    let source = inv
        .value
        .iter()
        .find(|i| i.def.id == item_id && i.count > 0)
        .ok_or_else(|| ActionError::Unavailable(Arc::from("station input item not held")))?;
    Ok(InteractReq::UseOn {
        name: source
            .def
            .name
            .clone()
            .unwrap_or_else(|| format!("item_{item_id}")),
        kind: "loc".into(),
        target_name: loc.name.clone(),
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        index: None,
        source_item_id: Some(item_id),
        source_item_slot: Some(source.slot),
        target_item_id: Some(loc.id),
        target_item_slot: None,
    })
}
fn station_walk(request: &AcquireRequest, target: WorldTile, tick: &NativeTick<'_>) -> WalkRequest {
    let mut walk = stations::walk_request(request, target, tick);
    walk.radius = 2;
    walk.arrival = nav_planner::contract::ArrivalKind::Area;
    walk
}
