//! Recipe production step (`Smelt`, `Smith`, `SpinWheel`, `CraftUseOn`, `Cook`, `Mill`).

use std::sync::Arc;
use std::task::Poll;

use api::game_data::SelectedGameData;
use api::recipes::{Recipe, RecipeCatalog, RecipeKind, Station};
use api::snapshot::{LocView, SnapshotView, WorldTile};
use api::stock::Stock;

use super::demand::can_run_recipe;
use super::stations::{self, PlacementQuery};
use super::StepOutcome;
use crate::acquire::AcquireRequest;
use crate::interact::InteractReq;
use crate::native::{ActionError, ActionHandle, NativeActions, NativeTick, WalkEnd, WalkRequest};
use crate::native_production::{MakeMachine, MakeRequest};
use crate::quester::families::reach::{ApproachMode, ReachArgs, ReachKind};
use crate::quester::families::UseOnAction;
use crate::quester::prereq::reach::PrereqReach;
use crate::quester::prereq::walk::PrereqWalk;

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
            return self.after_trigger(data, recipe, tick);
        }
        if !can_run_recipe(&stock, recipe) && recipe.kind != RecipeKind::Mill {
            return Ok(StepOutcome::Shortfall);
        }
        if !tick.cx.may_continue_this_tick() {
            return Ok(StepOutcome::Pending);
        }
        if recipe.kind == RecipeKind::Mill {
            self.drive_mill(request, tick)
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
        if self.poll_triggers(recipe, tick)? || self.poll_make_or_wait(tick)? {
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
        if uses_make_menu(recipe) || uses_choice_or_leather_modal(recipe) {
            self.trigger_ready = true;
        } else {
            self.wait_until_tick = Some(tick.cx.evidence().tick.saturating_add(5));
        }
    }

    fn poll_make_or_wait(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        if let Some(handle) = self.make.take() {
            match tick.actions.poll(&handle, &mut tick.cx) {
                Poll::Pending => {
                    self.make = Some(handle);
                    return Ok(true);
                }
                Poll::Ready(Ok(_)) => return Ok(false),
                Poll::Ready(Err(ActionError::Failed(msg)))
                    if msg.contains("did not reach the held target")
                        && inputs_decreased(&tick.cx.snapshot().stock(), &self.inputs_before) =>
                {
                    return Ok(false);
                }
                Poll::Ready(Err(err)) => return Err(err),
            }
        }
        if let Some(deadline) = self.wait_until_tick {
            let moved = inputs_decreased(&tick.cx.snapshot().stock(), &self.inputs_before);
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
        data: &SelectedGameData,
        recipe: &Recipe,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        if uses_choice_or_leather_modal(recipe) {
            return self.answer_modal_choice(data, tick);
        }
        self.trigger_ready = false;
        let stock = tick.cx.snapshot().stock();
        self.inputs_before = capture_inputs(&stock, recipe);
        let items_per = recipe
            .outputs
            .iter()
            .find(|o| o.item == self.product_id)
            .map_or(1, |o| i32::try_from(o.count).unwrap_or(1))
            .max(1);
        let (menu_id, make_x) = resolve_menu_target(data, recipe, self.product_id);
        self.make = Some(tick.actions.begin::<MakeMachine>(
            MakeRequest {
                product_id: self.product_id,
                menu_id,
                qty: self.desired,
                items_per_process: items_per,
                after_trigger: true,
                make_x,
            },
            &mut tick.cx,
        )?);
        Ok(StepOutcome::Pending)
    }

    fn answer_modal_choice(
        &mut self,
        data: &SelectedGameData,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        if !tick.cx.may_continue_this_tick() {
            return Ok(StepOutcome::Pending);
        }
        let label = data
            .item_by_id(self.product_id)
            .and_then(|i| i.name.as_deref())
            .unwrap_or("");
        let lower = label.to_ascii_lowercase();
        if let Some(component_id) = find_modal_component(tick.cx.snapshot(), &lower) {
            let _ = tick.cx.emit(InteractReq::IfButton { component_id })?;
            self.trigger_ready = false;
            self.wait_until_tick = Some(tick.cx.evidence().tick.saturating_add(4));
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
        self.inputs_before = capture_inputs(&tick.cx.snapshot().stock(), recipe);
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
        };
        let Some((anchor, loc_ids)) = stations::nearest_station(&query, station) else {
            return Err(ActionError::Blocked(Arc::from(
                "no reachable production station for recipe",
            )));
        };
        self.active_station = Some(anchor);
        if stations::tile_dist_sq(here, anchor) > 36 {
            self.walk = Some(PrereqWalk::begin(
                station_walk(request, anchor, tick),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(StepOutcome::Pending);
        }
        if let Some(op) = station_click_op(recipe, station) {
            self.begin_station_click(op, (anchor, here), &loc_ids, tick)?;
            return Ok(StepOutcome::Pending);
        }
        let Some(loc) = find_station_loc(tick.cx.snapshot(), &loc_ids, here) else {
            return Ok(StepOutcome::Pending);
        };
        let use_id = recipe.inputs.first().map_or(0, |i| i.item);
        let req = held_on_loc_req(tick.cx.snapshot(), use_id, loc)?;
        self.use_on = Some(tick.actions.begin::<UseOnAction>(req, &mut tick.cx)?);
        Ok(StepOutcome::Pending)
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
        tick: &mut NativeTick<'_>,
    ) -> Result<StepOutcome, ActionError> {
        let Some(here) = tick.cx.snapshot().here().map(|h| h.value) else {
            return Ok(StepOutcome::Pending);
        };
        let has_grain = tick.cx.snapshot().stock().held(1947).unwrap_or(0) > 0;
        match self.mill_stage {
            MillStage::FillHopper if has_grain => self.drive_mill_fill(request, here, tick)?,
            MillStage::FillHopper => self.mill_stage = MillStage::EmptyBin,
            MillStage::OperateControls => self.drive_mill_controls(has_grain, tick)?,
            MillStage::EmptyBin => self.drive_mill_empty(request, here, tick)?,
        }
        Ok(StepOutcome::Pending)
    }

    fn drive_mill_fill(
        &mut self,
        request: &AcquireRequest,
        here: WorldTile,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        let top_tile = WorldTile::new(3166, 3306, 2);
        if here.level != 2 || stations::tile_dist_sq(here, top_tile) > 36 {
            self.walk = Some(PrereqWalk::begin(
                station_walk(request, top_tile, tick),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(());
        }
        if let Some(loc) = find_station_loc(tick.cx.snapshot(), &[2714, 2715], here) {
            let req = held_on_loc_req(tick.cx.snapshot(), 1947, loc)?;
            self.use_on = Some(tick.actions.begin::<UseOnAction>(req, &mut tick.cx)?);
            self.mill_stage = MillStage::OperateControls;
        }
        Ok(())
    }

    fn drive_mill_controls(
        &mut self,
        has_grain: bool,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        self.reach = Some(PrereqReach::begin(
            ReachArgs {
                kind: ReachKind::Loc {
                    id: Some(2718),
                    name: Some(Arc::from("Hopper controls")),
                },
                op: Arc::from("Operate"),
                anchor: Some(WorldTile::new(3166, 3306, 2)),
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
        here: WorldTile,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        let ground_tile = WorldTile::new(3166, 3306, 0);
        if here.level != 0 || stations::tile_dist_sq(here, ground_tile) > 36 {
            self.walk = Some(PrereqWalk::begin(
                station_walk(request, ground_tile, tick),
                tick.actions,
                &mut tick.cx,
            )?);
            return Ok(());
        }
        self.reach = Some(PrereqReach::begin(
            ReachArgs {
                kind: ReachKind::Name {
                    name: Arc::from("Flour bin"),
                },
                op: Arc::from("Empty"),
                anchor: Some(ground_tile),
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
    widget
        .button_text
        .as_deref()
        .is_some_and(|t| t.to_ascii_lowercase().contains(lower))
}

fn uses_make_menu(recipe: &Recipe) -> bool {
    match recipe.kind {
        RecipeKind::Smelt => !matches!(&*recipe.id, "smelt:molten_glass" | "smelt:mcannonball"),
        RecipeKind::Smith | RecipeKind::Spin => true,
        RecipeKind::Fletch => recipe.tools.contains(&946),
        RecipeKind::Craft => {
            matches!(
                recipe.station,
                Some(Station::Furnace | Station::PottersWheel | Station::PotteryOven)
            ) || recipe.tools.contains(&1785)
                || (recipe.tools.contains(&1733)
                    && !recipe
                        .inputs
                        .iter()
                        .any(|i| i.item == 1741 || i.item == 1743))
        }
        RecipeKind::Cook | RecipeKind::Combine | RecipeKind::Mill => false,
    }
}

fn uses_choice_or_leather_modal(recipe: &Recipe) -> bool {
    let is_regular_leather =
        recipe.tools.contains(&1733) && recipe.inputs.iter().any(|i| i.item == 1741);
    let is_dough = recipe.inputs.iter().any(|i| i.item == 1933)
        && recipe
            .outputs
            .iter()
            .any(|o| matches!(o.item, 2307 | 1953 | 2283 | 1863));
    is_regular_leather || is_dough
}

fn station_click_op(recipe: &Recipe, station: Station) -> Option<&'static str> {
    match (recipe.kind, station) {
        (RecipeKind::Smelt, Station::Furnace) if uses_make_menu(recipe) => Some("Smelt"),
        (RecipeKind::Spin, Station::SpinningWheel) => Some("Spin"),
        (RecipeKind::Craft, Station::PotteryOven) => Some("Fire"),
        _ => None,
    }
}

/// Maps 289 unstrung bow outputs and gemmed gold jewellery to their exact menu row ids
/// (`content/scripts/skill_fletching/scripts/cut_logs.rs2:33-47` and
/// `content/scripts/skill_crafting/configs/jewellery/jewellery.inv`).
fn resolve_menu_target(data: &SelectedGameData, recipe: &Recipe, product_id: i32) -> (i32, bool) {
    const JEWELLERY_MENU_MAP: &[(i32, i32)] = &[
        (1637, 1649),
        (1639, 1650),
        (1641, 1651),
        (1643, 1652),
        (1645, 1653),
        (1656, 1668),
        (1658, 1669),
        (1660, 1670),
        (1662, 1671),
        (1664, 1672),
        (1675, 1687),
        (1677, 1688),
        (1679, 1689),
        (1681, 1690),
        (1683, 1691),
    ];
    if matches!(recipe.kind, RecipeKind::Spin) || recipe.station == Some(Station::PotteryOven) {
        return (recipe.inputs.first().map_or(product_id, |i| i.item), true);
    }
    if recipe.kind == RecipeKind::Smith {
        return (product_id, false);
    }
    if recipe.kind == RecipeKind::Craft && recipe.station == Some(Station::Furnace) {
        let menu_id = JEWELLERY_MENU_MAP
            .iter()
            .find(|&&(prod, _)| prod == product_id)
            .map_or(product_id, |&(_, menu)| menu);
        let is_silver = recipe.inputs.iter().any(|i| i.item == 2355);
        return (menu_id, is_silver);
    }
    if recipe.kind == RecipeKind::Fletch {
        if let Some(strung) = fletch_strung_id(data, product_id) {
            return (strung, true);
        }
    }
    (product_id, true)
}

fn fletch_strung_id(data: &SelectedGameData, product_id: i32) -> Option<i32> {
    let alias = data
        .item_by_id(product_id)?
        .alias
        .as_deref()?
        .strip_prefix("unstrung_")?;
    Some(data.item_by_alias(alias)?.id)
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
    WalkRequest {
        dialogue_prefer: None,
        target,
        candidate_goals: None,
        loc_id: None,
        radius: 4,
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
