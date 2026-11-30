//! A bounded quest inventory goal on the Gatherer's one native resource action.
//!
//! Authoring example: `{"skill":"woodcutting","resource":"normal",
//! "until":{"obj":{"id":1511},"qty":3}}`. Supported skills are Woodcutting,
//! Mining and Fishing. Set exactly one of `resource` (selected Gatherer resource
//! key) or `method` (selected method id).
//! `until.obj` also accepts `{"id":1511}` for exact identity. `anchor` locates
//! the initial search area; its radius is fixed for the whole step (default 12,
//! maximum 32). `settle_ms` bounds eligible execution time (default 120000);
//! only the initial authored anchor walk is excluded, not resource approaches.
//! `cross` names danger zones the step may cross, as a walk step's does: with
//! the stage's zones it makes the walk's danger request for the resource
//! access check and for both approach walks.
//! The Quester Provisioner can supply one compatible tool from the bank when
//! none is carried or equipped. There is no inventory bank loop or map survey.

use super::super::compile::{
    CompileContext, CompileError, StepContext, StepOutcome, StepPlan, StepRun,
};
use super::item_arg::ItemArg;
use crate::gatherer::gather::{GatherEnd, GatherRun, GatherRunArgs, DEFAULT_STALL_TICKS};
use crate::gatherer::select::{
    select_for_quest, FishingSurvey, PlacementClass, SelectionObservation,
};
use crate::gatherer::settings::{admit_quest_method, GathererSettings};
use crate::gatherer::supply::method_ready;
use crate::gatherer::{AreaMode, WorkArea};
use crate::native::{ActionError, ActionHandle, NativeActions};
use crate::quester::prereq::walk::PrereqWalk;
use api::gather_methods::{GatherCatalog, GatherSkill};
use api::snapshot::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

#[derive(Debug, Clone, Copy, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(super) enum Skill {
    Woodcutting,
    Mining,
    Fishing,
}

impl Skill {
    fn catalog(self) -> GatherSkill {
        match self {
            Self::Woodcutting => GatherSkill::Woodcutting,
            Self::Mining => GatherSkill::Mining,
            Self::Fishing => GatherSkill::Fishing,
        }
    }
    fn stat_name(self) -> &'static str {
        match self {
            Self::Woodcutting => "woodcutting",
            Self::Mining => "mining",
            Self::Fishing => "fishing",
        }
    }
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Until {
    pub obj: ItemArg,
    pub qty: super::s2::QuantityDocument,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    pub skill: Skill,
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    pub until: Until,
    #[serde(default)]
    pub anchor: Option<super::AnchorArg>,
    #[serde(default = "default_radius")]
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1, max = 32)))]
    pub radius: u16,
    #[serde(default = "default_settle_ms")]
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    pub settle_ms: u64,
    /// Named danger zones this step may cross: the resource access check and
    /// the walks to the gather area and the resource, with the stage's zones.
    #[serde(default)]
    pub cross: Vec<String>,
}

fn default_radius() -> u16 {
    12
}
fn default_settle_ms() -> u64 {
    120_000
}

fn valid_args(args: &Args) -> bool {
    !(args.resource.is_some() == args.method.is_some()
        || args.radius == 0
        || args.radius > 32
        || args.settle_ms == 0
        || matches!(&args.until.qty, super::s2::QuantityDocument::Fixed(qty) if *qty < 1))
}

fn matched_methods(
    args: &Args,
    catalog: &GatherCatalog,
    selected: &api::game_data::SelectedGameData,
) -> Result<(i32, Vec<usize>), CompileError> {
    let item_id = args.until.obj.id(selected)?;
    let methods = catalog
        .methods()
        .iter()
        .enumerate()
        .filter(|(_, method)| {
            method.skill == args.skill.catalog()
                && match (&args.resource, &args.method) {
                    (Some(resource), None) => method
                        .resources
                        .iter()
                        .any(|key| key.0.eq_ignore_ascii_case(resource.trim())),
                    (None, Some(id)) => method.id.0.as_ref() == id,
                    _ => false,
                }
        })
        .filter(|(_, method)| {
            api::gather_methods::known_rows(&method.products)
                .iter()
                .any(|product| product.item == item_id)
        })
        .map(|(index, method)| {
            admit_quest_method("gather", method)
                .map_err(|_| CompileError::code("gather-method-incomplete"))?;
            Ok(index)
        })
        .collect::<Result<Vec<_>, CompileError>>()?;
    if methods.is_empty() {
        return Err(CompileError::code("unresolved-gather-method"));
    }
    Ok((item_id, methods))
}

fn build_tool_need(
    args: &Args,
    catalog: Arc<GatherCatalog>,
    selected: &api::game_data::SelectedGameData,
) -> Result<super::super::compile::CompiledGatherToolNeed, CompileError> {
    if !valid_args(args) {
        return Err(CompileError::code("invalid-args"));
    }
    let (item_id, methods) = matched_methods(args, &catalog, selected)?;
    let mut tools = Vec::new();
    for &index in &methods {
        for tool in api::gather_methods::known_rows(&catalog.methods()[index].tools) {
            if tools
                .iter()
                .any(|existing: &crate::native_bank::BankItem| existing.id == tool.item)
            {
                continue;
            }
            let name = selected
                .item_by_id(tool.item)
                .and_then(|item| item.name.as_deref())
                .ok_or_else(|| CompileError::code("gather-method-incomplete"))?;
            tools.push(crate::native_bank::BankItem {
                id: tool.item,
                name: Arc::from(name),
            });
        }
    }
    Ok(super::super::compile::CompiledGatherToolNeed {
        item_id,
        catalog,
        methods: methods.into(),
        tools: tools.into(),
    })
}

pub(in crate::quester) fn provisioning_tool_need(
    value: &serde_json::Value,
    catalog: Arc<GatherCatalog>,
    selected: &api::game_data::SelectedGameData,
) -> Result<super::super::compile::CompiledGatherToolNeed, CompileError> {
    let args =
        serde_json::from_value(value.clone()).map_err(|_| CompileError::code("invalid-args"))?;
    build_tool_need(&args, catalog, selected)
}

pub(super) fn compile(
    args: Args,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if !valid_args(&args) {
        return Err(CompileError::code("invalid-args"));
    }
    let catalog = Arc::clone(
        cx.gathering
            .ok_or_else(|| CompileError::code("gathering-unavailable"))?,
    );
    let tool_need = build_tool_need(&args, Arc::clone(&catalog), cx.selected)?;
    let anchor = super::anchor_tile(args.anchor.as_ref())?;
    Ok(Arc::new(Plan {
        catalog,
        methods: Arc::clone(&tool_need.methods),
        settings: Arc::new(GathererSettings {
            target_preference: "Nearest".into(),
            ..GathererSettings::default()
        }),
        skill: args.skill,
        item_id: tool_need.item_id,
        qty: super::s2::compile_quantity(args.until.qty, cx)?,
        anchor,
        radius: args.radius,
        cross: args.cross.into_iter().map(Arc::<str>::from).collect(),
        duration: Duration::from_millis(args.settle_ms),
    }))
}

struct Plan {
    catalog: Arc<GatherCatalog>,
    methods: Arc<[usize]>,
    settings: Arc<GathererSettings>,
    skill: Skill,
    item_id: i32,
    qty: super::s2::QuantityPlan,
    anchor: Option<WorldTile>,
    radius: u16,
    cross: Arc<[Arc<str>]>,
    duration: Duration,
}

impl StepPlan for Plan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let qty = self
            .qty
            .evaluate_step(cx)
            .ok_or_else(|| ActionError::Unavailable("gather quantity unavailable".into()))?;
        Ok(Box::new(Run {
            catalog: Arc::clone(&self.catalog),
            methods: Arc::clone(&self.methods),
            settings: Arc::clone(&self.settings),
            skill: self.skill,
            item_id: self.item_id,
            qty,
            area: self.anchor.map(|anchor| WorkArea {
                mode: AreaMode::Custom,
                anchor,
                radius: self.radius,
            }),
            radius: self.radius,
            approach: self.anchor,
            cross: Arc::clone(&self.cross),
            deadline: None,
            pre_harvest_deadline: Some(cx.tick.cx.active_now() + self.duration),
            approach_paused_at: None,
            inventory_high_water: 0,
            duration: self.duration,
            fishing: FishingSurvey::default(),
            gather: None,
            walk: None,
            walk_retry: crate::native::WalkRetryState::default(),
            last_attempt: None,
        }))
    }
    fn settle_timeout(&self) -> Duration {
        self.duration
    }
}

struct Run {
    catalog: Arc<GatherCatalog>,
    methods: Arc<[usize]>,
    settings: Arc<GathererSettings>,
    skill: Skill,
    item_id: i32,
    qty: i32,
    area: Option<WorkArea>,
    radius: u16,
    approach: Option<WorldTile>,
    deadline: Option<Duration>,
    pre_harvest_deadline: Option<Duration>,
    approach_paused_at: Option<Duration>,
    inventory_high_water: i32,
    duration: Duration,
    fishing: FishingSurvey,
    gather: Option<ActionHandle<GatherRun>>,
    walk: Option<PrereqWalk>,
    walk_retry: crate::native::WalkRetryState,
    last_attempt: Option<u64>,
    cross: Arc<[Arc<str>]>,
}

impl StepRun for Run {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let walk_pending = if let Some(walk) = self.walk.as_mut() {
            let result = walk.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state);
            if result.is_ready() {
                self.walk = None;
                if let Some(paused_at) = self.approach_paused_at.take() {
                    if let Some(deadline) = self.pre_harvest_deadline.as_mut() {
                        *deadline = (*deadline)
                            .saturating_add(cx.tick.cx.active_now().saturating_sub(paused_at));
                    }
                }
            }
            match result {
                Poll::Pending => true,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(receipt)) => {
                    if self
                        .walk_retry
                        .observe_approach_failure(&receipt, cx.tick.cx.evidence().tick)
                    {
                        return Poll::Pending;
                    }
                    super::walk_step_evidence(receipt)?;
                    self.walk_retry.reset();
                    self.approach = None;
                    false
                }
            }
        } else {
            false
        };
        if self
            .walk_retry
            .waiting_for_next_tick(cx.tick.cx.evidence().tick)
        {
            return Poll::Pending;
        }
        let inventory_count = cx.tick.cx.snapshot().inventory().map(|inventory| {
            inventory
                .value
                .iter()
                .filter(|item| item.def.id == self.item_id)
                .fold(0i32, |count, item| count.saturating_add(item.count.max(0)))
        });
        if inventory_count.is_some_and(|count| count >= self.qty) {
            self.gather = None;
            self.walk = None;
            return Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            }));
        }
        let now = cx.tick.cx.active_now();
        let expired = if let Some(deadline) = self.deadline {
            now >= deadline
        } else {
            self.approach_paused_at.is_none()
                && self
                    .pre_harvest_deadline
                    .is_some_and(|deadline| now >= deadline)
        };
        if expired {
            return Poll::Ready(Err(ActionError::Failed("gather deadline exhausted".into())));
        }
        if self.deadline.is_some() {
            if let Some(count) = inventory_count.filter(|count| *count > self.inventory_high_water)
            {
                self.inventory_high_water = count;
                self.deadline = Some(now + self.duration);
            }
        }
        if walk_pending {
            return Poll::Pending;
        }
        if let Some(handle) = &self.gather {
            match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(result)) => {
                    self.gather = None;
                    match result.end {
                        GatherEnd::Full => {
                            return Poll::Ready(Err(ActionError::Failed(
                                "gather inventory full before goal".into(),
                            )))
                        }
                        // The shared run tends stray modals. Both callers then
                        // revalidate and select again after a server refusal.
                        GatherEnd::Refused => {}
                        GatherEnd::Hazard => {
                            return Poll::Ready(Err(ActionError::Failed(
                                "gather resource became hazardous".into(),
                            )))
                        }
                        GatherEnd::Depleted | GatherEnd::TargetGone | GatherEnd::Idle => {}
                    }
                }
            }
        }
        let snapshot = cx.tick.cx.snapshot();
        let (Some(here), Some(world), Some(stats), Some(locs), Some(npcs)) = (
            snapshot.here(),
            snapshot.world(),
            snapshot.stats(),
            snapshot.locs(),
            snapshot.npcs(),
        ) else {
            return Poll::Pending;
        };
        let Some(stat) = stats
            .value
            .iter()
            .find(|stat| stat.name.eq_ignore_ascii_case(self.skill.stat_name()))
        else {
            return Poll::Pending;
        };
        // The step's crossing request, with the stage's, is the same request a
        // walk makes: the host then answers resource access as it answers a
        // walk (`WalkDangerQuery::crossing`), and the approach walks carry it.
        let crossing = cx.tick.cx.crossing_declared(&self.cross);
        let walk_danger = cx
            .tick
            .walk_danger
            .map(|query| if crossing { query.crossing() } else { query });
        if let Some(anchor) = self.approach {
            if !super::reach::within(here.value, anchor, i32::from(self.radius)) {
                let mut request =
                    super::reach::walk_request(anchor, self.radius, None, cx.required_after);
                request.cross = self.cross.iter().cloned().collect();
                // The approach gate is the authored anchor radius; any
                // standable tile inside the gather area is enough.
                request.arrival = nav_planner::contract::ArrivalKind::Area;
                let walk = std::task::ready!(super::begin_approach_walk(
                    &mut self.walk_retry,
                    request,
                    cx,
                ))?;
                if self.pre_harvest_deadline.is_some() {
                    self.approach_paused_at
                        .get_or_insert(cx.tick.cx.active_now());
                }
                self.walk = Some(walk);
                return Poll::Pending;
            }
            self.approach = None;
        }
        let area = *self.area.get_or_insert(WorkArea {
            mode: AreaMode::Start,
            anchor: here.value,
            radius: self.radius,
        });
        let mut ready = false;
        let mut unobserved = false;
        let mut refusal = None;
        for &index in self.methods.iter() {
            match method_ready(snapshot, &self.catalog.methods()[index], true) {
                Ok(true) => {
                    ready = true;
                    break;
                }
                Ok(false) => unobserved = true,
                Err(error) => {
                    refusal.get_or_insert(error);
                }
            }
        }
        if !ready {
            return if unobserved {
                Poll::Pending
            } else {
                Poll::Ready(Err(ActionError::Unavailable(
                    refusal
                        .expect("compiled gather methods are nonempty")
                        .into(),
                )))
            };
        }
        let selected = select_for_quest(
            &self.catalog,
            &self.methods,
            &self.settings,
            area,
            SelectionObservation {
                snapshot: Some(snapshot),
                walk_danger,
                world: world.value,
                locs: locs.value,
                npcs: npcs.value,
                here: here.value,
                now: cx.tick.cx.evidence().tick,
                skill_stat: stat.index,
                fishing: &mut self.fishing,
                collision: cx.tick.frame.compiled.collision,
            },
            snapshot,
        );
        if let crate::gatherer::select::Selection::Danger(failure) = selected.outcome {
            return Poll::Ready(Err(ActionError::Unavailable(failure.to_string().into())));
        }
        // This is an authored local resource step, not Gatherer's site/Auto
        // survey. Never widen the area or circle unloaded placements.
        let Some(target) = selected
            .target
            .filter(|target| target.class == PlacementClass::Live)
        else {
            return Poll::Pending;
        };
        if let Some(mut request) = target
            .approach(snapshot, cx.required_after, walk_danger)
            .map_err(|error| {
                ActionError::Unavailable(format!("safe resource access goals: {error}").into())
            })?
        {
            request.cross = self.cross.iter().cloned().collect();
            let walk = std::task::ready!(super::begin_approach_walk(
                &mut self.walk_retry,
                request,
                cx,
            ))?;
            self.walk = Some(walk);
            return Poll::Pending;
        }
        if self.last_attempt == Some(cx.tick.cx.evidence().tick) {
            return Poll::Pending;
        }
        let gather = std::task::ready!(crate::native::defer_budget(
            cx.tick.actions.begin::<GatherRun>(
                GatherRunArgs {
                    target: target.plan,
                    catalog: Arc::clone(&self.catalog),
                    stall_ticks: DEFAULT_STALL_TICKS,
                    quest_owned: true,
                    timing: None,
                },
                &mut cx.tick.cx,
            ),
        ))?;
        if self.deadline.is_none() {
            self.inventory_high_water = inventory_count.unwrap_or(0);
            self.deadline = Some(cx.tick.cx.active_now() + self.duration);
            self.pre_harvest_deadline = None;
            self.approach_paused_at = None;
        }
        self.gather = Some(gather);
        self.last_attempt = Some(cx.tick.cx.evidence().tick);
        Poll::Pending
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        if let Some(walk) = self.walk.as_mut() {
            walk.cancel();
        }
        self.gather = None;
        self.walk = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quester::families::tests::{def, local_player, post_walk_receipt, with_tick};
    use api::snapshot::{
        GameSnapshot, ItemActionFamily, ItemContainer, ItemView, LocLayer, LocView, StatView,
        WorldStateView,
    };

    fn plan(method: &str, qty: i32) -> Plan {
        let catalog = api::selected::FamilyPreparation::run(|worker| {
            let selected =
                api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
            api::gather_methods::prepare(&selected, worker)
        })
        .unwrap()
        .join()
        .unwrap()
        .unwrap();
        let index = catalog
            .methods()
            .iter()
            .position(|row| row.id.0.as_ref() == method)
            .unwrap();
        Plan {
            catalog,
            methods: Arc::from([index]),
            settings: Arc::new(GathererSettings {
                target_preference: "Nearest".into(),
                ..Default::default()
            }),
            skill: Skill::Mining,
            item_id: 436,
            qty: super::super::s2::QuantityPlan::Fixed(qty),
            anchor: None,
            radius: 12,
            cross: Arc::from([]),
            duration: Duration::from_secs(30),
        }
    }

    fn held(id: i32, count: i32, slot: i32) -> ItemView {
        ItemView {
            def: def(id, "fixture"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot,
            count,
            actions: vec![],
            component_id: 3214,
        }
    }

    fn snapshot(plan: &Plan, level: i32) -> GameSnapshot {
        let method = &plan.catalog.methods()[plan.methods[0]];
        let spot = api::gather_methods::known_rows(&method.spots)
            .iter()
            .find(|spot| {
                api::gather_methods::known_rows(&method.targets)
                    .iter()
                    .any(|target| {
                        target.entity == spot.entity
                            && matches!(target.respawn, api::selected::Knowledge::Known(_))
                            && target.class == api::gather_methods::TargetClass::Resource
                    })
            })
            .unwrap();
        let api::selected::EntityId::Loc(id) = spot.entity else {
            panic!("mining loc");
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_inventory(vec![held(1265, 1, 0)], 28);
        snapshot.seed_equipment(vec![]);
        snapshot.seed_stats(vec![StatView {
            index: 14,
            name: "mining".into(),
            effective: level,
            base: level,
            xp: 0,
            used: true,
        }]);
        snapshot.seed_local_player(local_player(WorldTile {
            x: spot.origin.x + 1,
            ..spot.origin
        }));
        snapshot.seed_world(WorldStateView {
            map_base_x: spot.origin.x - 50,
            map_base_z: spot.origin.z - 50,
            level: spot.origin.level,
            members: true,
            ..Default::default()
        });
        snapshot.seed_scene(api::snapshot::SceneView {
            available: true,
            base_x: spot.origin.x - 50,
            base_z: spot.origin.z - 50,
            level: spot.origin.level,
            width: 104,
            height: 104,
            collision_flags: vec![0; 104 * 104],
        });
        snapshot.seed_npcs(vec![]);
        snapshot.seed_locs(vec![LocView {
            id,
            name: Some("Rocks".into()),
            actions: vec![Some("Mine".into())],
            tile: spot.origin,
            distance: 1,
            typecode: 0,
            info: 0,
            description: None,
            layer: LocLayer::Ground,
            shape: 10,
            angle: 0,
            width: 1,
            length: 1,
            footprint_width: 1,
            footprint_length: 1,
            block_walk: true,
            block_range: true,
            active: true,
            animation: -1,
            map_function: -1,
            map_scene: -1,
            force_approach: 0,
        }]);
        snapshot
    }

    fn compiled_woodcutting_step() -> (Arc<dyn StepPlan>, Arc<GatherCatalog>, usize, i32, Arc<str>)
    {
        let selected = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
        let catalog = api::selected::FamilyPreparation::run(|worker| {
            let selected =
                api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
            api::gather_methods::prepare(&selected, worker)
        })
        .unwrap()
        .join()
        .unwrap()
        .unwrap();
        let method = catalog.method("woodcutting.normal").unwrap();
        let method_index = catalog
            .methods()
            .iter()
            .position(|candidate| candidate.id == method.id)
            .unwrap();
        let op: Arc<str> = Arc::from(catalog.op(method).unwrap().unwrap().1);
        let axe_id = selected.item_by_alias("bronze_axe").unwrap().id;
        let quests = api::quest_facts::QuestCatalog::empty();
        let path = api::selected::FactKey::new("woodcutting-normal");
        let progress = crate::quester::progress::CompiledProgress {
            binding: api::selected::FactKey::new("woodcutting-normal"),
            role: None,
            colour_not_started: api::selected::FactKey::new("not-started"),
            colour_in_progress: api::selected::FactKey::new("in-progress"),
            colour_complete: api::selected::FactKey::new("complete"),
            stage_keys: Arc::from([]),
            rules: Arc::from([]),
            flags: Arc::from([]),
            monotonic: false,
        };
        let areas = std::collections::HashMap::new();
        let recipes = std::collections::HashMap::new();
        let loadouts = crate::quester::loadouts::LoadoutOverlay::new(Arc::from([]), Arc::from([]));
        let cx = CompileContext {
            path: &path,
            kind: crate::quester::path::PathKind::Quest,
            progress: &progress,
            pair: None,
            selected: &selected,
            quests: &quests,
            gathering: Some(&catalog),
            areas: &areas,
            recipes: &recipes,
            bank: None,
            bank_required: false,
            keep_ids: &[],
            loadouts: &loadouts,
            loadout_carry: crate::quester::compile::empty_loadout_carry(),
        };
        let args = serde_json::from_value(serde_json::json!({
            "skill": "woodcutting",
            "resource": "normal",
            "until": { "obj": { "id": 1511 }, "qty": 3 }
        }))
        .unwrap();
        let plan = compile(args, &cx).unwrap();
        (plan, catalog, method_index, axe_id, op)
    }

    fn woodcutting_snapshot(
        catalog: &GatherCatalog,
        method_index: usize,
        axe_id: i32,
        op: &str,
    ) -> GameSnapshot {
        let method = &catalog.methods()[method_index];
        let spot = api::gather_methods::known_rows(&method.spots)
            .iter()
            .find(|spot| {
                api::gather_methods::known_rows(&method.targets)
                    .iter()
                    .any(|target| {
                        target.entity == spot.entity
                            && target.class == api::gather_methods::TargetClass::Resource
                            && matches!(target.respawn, api::selected::Knowledge::Known(_))
                    })
            })
            .unwrap();
        let api::selected::EntityId::Loc(id) = spot.entity else {
            panic!("normal tree placement uses a loc");
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_inventory(vec![held(axe_id, 1, 0)], 28);
        snapshot.seed_equipment(vec![]);
        snapshot.seed_stats(vec![StatView {
            index: 8,
            name: "woodcutting".into(),
            effective: 1,
            base: 1,
            xp: 0,
            used: true,
        }]);
        snapshot.seed_local_player(local_player(WorldTile {
            x: spot.origin.x + 1,
            ..spot.origin
        }));
        snapshot.seed_world(WorldStateView {
            map_base_x: spot.origin.x - 50,
            map_base_z: spot.origin.z - 50,
            level: spot.origin.level,
            members: true,
            ..Default::default()
        });
        snapshot.seed_scene(api::snapshot::SceneView {
            available: true,
            base_x: spot.origin.x - 50,
            base_z: spot.origin.z - 50,
            level: spot.origin.level,
            width: 104,
            height: 104,
            collision_flags: vec![0; 104 * 104],
        });
        snapshot.seed_npcs(vec![]);
        snapshot.seed_locs(vec![LocView {
            id,
            name: Some("Tree".into()),
            actions: vec![Some(op.into())],
            tile: spot.origin,
            distance: 1,
            typecode: 0,
            info: 0,
            description: None,
            layer: LocLayer::Ground,
            shape: 10,
            angle: 0,
            width: 1,
            length: 1,
            footprint_width: 1,
            footprint_length: 1,
            block_walk: true,
            block_range: true,
            active: true,
            animation: -1,
            map_function: -1,
            map_scene: -1,
            force_approach: 0,
        }]);
        snapshot
    }

    fn with_step<R>(
        tick: &mut crate::native::NativeTick<'_>,
        f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
    ) -> R {
        let quests = api::quest_facts::QuestCatalog::empty();
        let banks = Arc::new(api::named_banks::NamedBankFacts::empty());
        let choices = crate::quester::choices::QuestChoices::default();
        let required_after = tick.cx.evidence();
        f(&mut StepContext {
            tick,
            quests: &quests,
            progress: &[],
            required_after,
            banks: &banks,
            choices: &choices,
        })
    }

    struct MixedResourceAccess {
        restricted: bool,
    }

    impl crate::native::WalkDangerQuery for MixedResourceAccess {
        fn check(
            &self,
            _target: WorldTile,
            _loc_id: Option<i32>,
            _radius: u16,
            _arrival: nav_planner::contract::ArrivalKind,
        ) -> crate::native::WalkDanger<'_> {
            crate::native::WalkDanger::Allowed
        }

        fn safe_access_goals(
            &self,
            target: WorldTile,
            _loc_id: Option<i32>,
            _radius: u16,
            _arrival: nav_planner::contract::ArrivalKind,
            _existing: Option<&crate::native::WalkGoals>,
        ) -> Result<Option<crate::native::WalkGoals>, crate::native::WalkGoalsError> {
            self.restricted
                .then(|| {
                    crate::native::WalkGoals::new(vec![WorldTile {
                        x: target.x + 1,
                        ..target
                    }])
                })
                .transpose()
        }

        fn crossing(&self) -> &dyn crate::native::WalkDangerQuery {
            self
        }
    }

    fn assert_quest_mixed_resource_walk(restricted: bool) {
        let plan = plan("mining.copper", 1);
        let mut snapshot = snapshot(&plan, 1);
        let loc = snapshot.locs()[0].clone();
        let safe = WorldTile {
            x: loc.tile.x + 1,
            ..loc.tile
        };
        snapshot.seed_local_player(local_player(WorldTile {
            x: loc.tile.x - 4,
            ..loc.tile
        }));
        static RESTRICTED: MixedResourceAccess = MixedResourceAccess { restricted: true };
        static ALLOWED: MixedResourceAccess = MixedResourceAccess { restricted: false };
        let query = if restricted { &RESTRICTED } else { &ALLOWED };
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.walk_danger = Some(query);
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            tick.walk_danger = Some(query);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let effect = &ledger.as_ref().unwrap().outbox.last().unwrap().effect;
        let crate::native::HostEffect::Walk(request) = effect else {
            panic!("finite gathering must approach the chosen resource");
        };
        assert_eq!(request.target, loc.tile);
        if restricted {
            assert_eq!(
                request.candidate_goals.as_ref().unwrap().as_slice(),
                &[safe]
            );
            assert_eq!(request.loc_id, None);
            assert_eq!(request.radius, 0);
            assert_eq!(request.arrival, nav_planner::contract::ArrivalKind::Area);
        } else {
            assert!(request.candidate_goals.is_none());
            assert_eq!(request.loc_id, Some(loc.id));
            assert_eq!(
                request.radius,
                crate::gatherer::select::RESOURCE_APPROACH_RADIUS
            );
            assert_eq!(request.arrival, nav_planner::contract::ArrivalKind::Reach);
        }
    }

    #[test]
    fn quest_gather_denied_permissions_restrict_mixed_resource_stands() {
        if !api::test_support::game_data_available() {
            return;
        }
        assert_quest_mixed_resource_walk(true);
    }

    #[test]
    fn quest_gather_allowed_permissions_keep_resource_approach_unchanged() {
        if !api::test_support::game_data_available() {
            return;
        }
        assert_quest_mixed_resource_walk(false);
    }

    /// The host's answer for a tree inside a shade zone: denied as a walk with
    /// no named crossing, allowed as a walk whose request names zones to cross.
    struct ShadeZoneAccess;

    impl crate::native::WalkDangerQuery for ShadeZoneAccess {
        fn check(
            &self,
            _target: WorldTile,
            _loc_id: Option<i32>,
            _radius: u16,
            _arrival: nav_planner::contract::ArrivalKind,
        ) -> crate::native::WalkDanger<'_> {
            crate::native::WalkDanger::Denied {
                zone: "Loar Shadow (L40)",
            }
        }

        fn safe_access_goals(
            &self,
            _target: WorldTile,
            _loc_id: Option<i32>,
            _radius: u16,
            _arrival: nav_planner::contract::ArrivalKind,
            _existing: Option<&crate::native::WalkGoals>,
        ) -> Result<Option<crate::native::WalkGoals>, crate::native::WalkGoalsError> {
            Err(crate::native::WalkGoalsError::Empty)
        }

        fn crossing(&self) -> &dyn crate::native::WalkDangerQuery {
            &crate::native::AllowWalkDanger
        }
    }

    /// One step poll's result, and the zones of the walk the step started.
    type ShadePoll = (
        Poll<Result<StepOutcome, ActionError>>,
        Option<Vec<Arc<str>>>,
    );

    /// Poll the step once at a tree in a shade zone.
    fn poll_at_a_shade_zone_tree(step_cross: &[&str], stage_cross: &[&str]) -> ShadePoll {
        let mut plan = plan("mining.copper", 1);
        plan.cross = step_cross
            .iter()
            .map(|zone| Arc::<str>::from(*zone))
            .collect();
        let mut snapshot = snapshot(&plan, 1);
        let loc = snapshot.locs()[0].clone();
        snapshot.seed_local_player(local_player(WorldTile {
            x: loc.tile.x - 4,
            ..loc.tile
        }));
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.walk_danger = Some(&ShadeZoneAccess);
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        let polled = with_tick(&snapshot, &mut ledger, 2, |tick| {
            tick.walk_danger = Some(&ShadeZoneAccess);
            tick.cx.stage_cross = Some(stage_cross.iter().map(|zone| Arc::from(*zone)).collect());
            with_step(tick, |cx| run.poll(cx))
        });
        let walk = ledger
            .as_ref()
            .and_then(|ledger| ledger.outbox.last())
            .and_then(|action| match &action.effect {
                crate::native::HostEffect::Walk(request) => Some(request.cross.to_vec()),
                _ => None,
            });
        (polled, walk)
    }

    #[test]
    fn gather_in_a_danger_zone_is_refused_naming_the_zone_without_a_crossing() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (polled, walk) = poll_at_a_shade_zone_tree(&[], &[]);
        let Poll::Ready(Err(ActionError::Unavailable(detail))) = polled else {
            panic!("a tree inside a danger zone is refused");
        };
        assert_eq!(
            &*detail,
            "no safe resource access: danger zone Loar Shadow (L40) is not allowed"
        );
        assert!(walk.is_none(), "a refused target starts no walk");
    }

    #[test]
    fn gather_with_a_declared_step_zone_is_admitted_and_walks_with_it() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (polled, walk) = poll_at_a_shade_zone_tree(&["shadeshadow_level1@3481,3285,0"], &[]);
        assert!(polled.is_pending(), "the declared tree is admitted");
        let walk = walk.expect("the step walks to the admitted tree");
        assert_eq!(walk.len(), 1);
        assert_eq!(&*walk[0], "shadeshadow_level1@3481,3285,0");
    }

    #[test]
    fn gather_with_a_declared_stage_zone_is_admitted_like_a_walk() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (polled, walk) = poll_at_a_shade_zone_tree(&[], &["stage-zone"]);
        assert!(polled.is_pending(), "the stage's crossing covers the step");
        assert_eq!(
            walk.expect("the step walks to the admitted tree")
                .iter()
                .map(|zone| &**zone)
                .collect::<Vec<_>>(),
            ["stage-zone"]
        );
    }
    #[test]
    fn network_coords_gather_arrival_clears_authored_approach_before_stale_tile_can_rewalk() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("mining.copper", 1);
        let mut snapshot = snapshot(&plan, 1);
        let here = snapshot.local_player().unwrap().player.network;
        let anchor = WorldTile {
            x: here.x + 20,
            ..here
        };
        snapshot.seed_local_player(crate::quester::families::tests::local_player_with_network(
            anchor, here,
        ));
        plan.anchor = Some(anchor);
        plan.radius = 2;

        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let walk_count = |ledger: &Option<Box<crate::native::ledger::Ledger>>| {
            ledger
                .as_ref()
                .unwrap()
                .outbox
                .iter()
                .filter(|action| matches!(&action.effect, crate::native::HostEffect::Walk(_)))
                .count()
        };
        assert_eq!(walk_count(&ledger), 1);

        post_walk_receipt(&mut ledger, 3, crate::native::WalkEnd::Arrived, None);
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert_eq!(
            walk_count(&ledger),
            1,
            "arrival clears the authored approach even if the snapshot tile lags"
        );
    }

    #[test]
    fn gather_uses_native_resource_action_and_finishes_only_at_exact_goal() {
        if !api::test_support::game_data_available() {
            return;
        }
        let plan = plan("mining.copper", 2);
        let mut snapshot = snapshot(&plan, 1);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(
            with_tick(&snapshot, &mut ledger, 2, |tick| with_step(tick, |cx| run
                .poll(cx)))
            .is_pending()
        );
        assert!(ledger.as_ref().is_some_and(|ledger| ledger.outbox.iter().any(|interaction| {
            matches!(&interaction.effect, crate::native::HostEffect::Interaction(crate::interact::InteractReq::Loc { action, .. }) if action == "Mine")
        })));
        snapshot.seed_inventory(
            vec![held(1265, 1, 0), held(438, 99, 1), held(436, 1, 2)],
            28,
        );
        assert!(
            with_tick(&snapshot, &mut ledger, 3, |tick| with_step(tick, |cx| run
                .poll(cx)))
            .is_pending()
        );
        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 2, 1)], 28);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 4, |tick| with_step(tick, |cx| run
                .poll(cx))),
            Poll::Ready(Ok(_))
        ));
    }

    #[test]
    fn same_tick_gather_and_authored_approach_admissions_keep_their_plan() {
        if !api::test_support::game_data_available() {
            return;
        }
        for approach in [false, true] {
            let mut plan = plan("mining.copper", 2);
            let snapshot = snapshot(&plan, 1);
            let anchor = snapshot.local_player().unwrap().player.actor.tile;
            if approach {
                plan.anchor = Some(WorldTile {
                    x: anchor.x + 20,
                    ..anchor
                });
            }
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                let mut run = with_step(tick, |cx| plan.begin(cx).unwrap());
                assert!(tick.cx.budget.event(false));
                for _ in 0..3 {
                    assert!(with_step(tick, |cx| run.poll(cx)).is_pending());
                }
                assert!(tick
                    .cx
                    .ledger
                    .as_ref()
                    .is_none_or(|ledger| ledger.outbox.is_empty()));
                run
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            let effect = &ledger.as_ref().unwrap().outbox.last().unwrap().effect;
            if approach {
                assert!(matches!(effect, crate::native::HostEffect::Walk(request)
                    if request.target.x == anchor.x + 20));
            } else {
                assert!(matches!(effect, crate::native::HostEffect::Interaction(
                    crate::interact::InteractReq::Loc { action, .. }) if action == "Mine"));
            }
        }
    }

    /// The approach gate is `reach::within` against the authored anchor and
    /// radius, so the approach walk must accept any standable tile inside
    /// that area rather than demand a path onto the anchor tile.
    #[test]
    fn authored_gather_approach_walks_the_anchor_area() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("mining.copper", 2);
        let snapshot = snapshot(&plan, 1);
        let origin = snapshot.local_player().unwrap().player.actor.tile;
        let anchor = WorldTile {
            x: origin.x + 20,
            ..origin
        };
        plan.anchor = Some(anchor);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let crate::native::HostEffect::Walk(request) =
            &ledger.as_ref().unwrap().outbox.last().unwrap().effect
        else {
            panic!("an authored anchor must approach before gathering");
        };
        assert_eq!(request.target, anchor);
        assert_eq!(request.radius, 12);
        assert_eq!(request.loc_id, None);
        assert_eq!(
            request.arrival,
            nav_planner::contract::ArrivalKind::Area,
            "the authored anchor radius accepts any standable tile inside it"
        );
    }

    #[test]
    fn ordinary_gatherer_defers_supply_refusal_to_server_for_revalidation() {
        if !api::test_support::game_data_available() {
            return;
        }
        let plan = plan("mining.copper", 1);
        let mut snapshot = snapshot(&plan, 1);
        let loc = snapshot.locs()[0].clone();
        snapshot.seed_inventory(vec![], 28);
        let target = crate::gatherer::select::TargetPlan {
            entity: api::selected::EntityId::Loc(loc.id),
            tile: loc.tile,
            op: "Mine".into(),
            alias: "mining.copper".into(),
            products: [436, 0, 0, 0, 0, 0, 0, 0],
            products_len: 1,
            skill_stat: 14,
            method_index: plan.methods[0] as u16,
            npc_index: -1,
        };
        let mut ledger = None;
        let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.actions
                .begin::<GatherRun>(
                    GatherRunArgs {
                        target,
                        catalog: Arc::clone(&plan.catalog),
                        stall_ticks: DEFAULT_STALL_TICKS,
                        quest_owned: false,
                        timing: None,
                    },
                    &mut tick.cx,
                )
                .expect("ordinary Gatherer waits for server refusal")
        });
        assert!(ledger.as_ref().unwrap().outbox.iter().any(|op| matches!(
            &op.effect, crate::native::HostEffect::Interaction(crate::interact::InteractReq::Loc { action, .. })
                if action == "Mine"
        )));
        snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
            sequence: 1,
            type_: 0,
            text: "You can't use this tool.".into(),
            username: None,
        }]);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 2, |tick| {
                tick.actions.poll(&handle, &mut tick.cx)
            }),
            Poll::Ready(Ok(crate::gatherer::gather::GatherResult {
                end: GatherEnd::Refused,
                ..
            }))
        ));
    }

    #[test]
    fn gather_observed_fishing_npc_owns_approach_without_a_walk() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("fishing.saltfish.op1", 1);
        plan.skill = Skill::Fishing;
        plan.item_id = 317;
        let method = &plan.catalog.methods()[plan.methods[0]];
        let spot = api::gather_methods::known_rows(&method.spots)
            .iter()
            .find(|spot| matches!(spot.entity, api::selected::EntityId::Npc(_)))
            .unwrap();
        let api::selected::EntityId::Npc(id) = spot.entity else {
            unreachable!()
        };
        let tile = spot.origin;
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_inventory(vec![held(303, 1, 0)], 28);
        snapshot.seed_equipment(vec![]);
        snapshot.seed_stats(vec![StatView {
            index: 10,
            name: "fishing".into(),
            effective: 1,
            base: 1,
            xp: 0,
            used: true,
        }]);
        snapshot.seed_local_player(local_player(WorldTile {
            x: tile.x + 5,
            ..tile
        }));
        snapshot.seed_world(WorldStateView {
            map_base_x: tile.x - 50,
            map_base_z: tile.z - 50,
            level: tile.level,
            members: true,
            ..Default::default()
        });
        snapshot.seed_locs(vec![]);
        snapshot.seed_npcs(vec![api::snapshot::NpcView {
            index: 7,
            r#type: Some(id as usize),
            name: Some("Fishing spot".into()),
            actions: vec![Some("Net".into())],
            tile,
            distance: 5,
            animation: -1,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: -1,
            health: 0,
            total_health: 0,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: 0,
            size: 1,
            network: tile,
            x: 0,
            z: 0,
            yaw: 0,
        }]);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let outbox = &ledger.as_ref().unwrap().outbox;
        assert!(!outbox
            .iter()
            .any(|op| matches!(op.effect, crate::native::HostEffect::Walk(_))));
        assert!(outbox.iter().any(|op| matches!(
            &op.effect, crate::native::HostEffect::Interaction(crate::interact::InteractReq::Npc { action, index, .. })
                if action == "Net" && *index == Some(7)
        )));
    }

    // content/scripts/levelup/scripts/levelup.rs2 opens the skill chat interface.
    // Retain the reviewer's copper qty=2 probe through continue and resumed yield.
    #[test]
    fn review_probe_level_up_modal_mid_goal() {
        if !api::test_support::game_data_available() {
            return;
        }
        let plan = plan("mining.copper", 2);
        let mut snapshot = snapshot(&plan, 1);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 1, 1)], 28);
        snapshot.seed_chat_modal(
            233,
            vec!["Congratulations, you just advanced a Mining level.".into()],
        );
        snapshot.seed_chat_options(vec![], 233);
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(ledger.as_ref().unwrap().outbox.iter().any(|op| matches!(
            op.effect,
            crate::native::HostEffect::Interaction(
                crate::interact::InteractReq::ContinueDialog { .. }
            )
        )));
        snapshot.seed_chat_modal(-1, vec![]);
        snapshot.seed_chat_options(vec![], -1);
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(ledger.as_ref().unwrap().outbox.iter().any(|op| matches!(
            &op.effect,
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::Loc { action, .. })
                if action == "Mine"
        )));
        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 2, 1)], 28);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 5, |tick| {
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Ok(_))
        ));
    }

    #[test]
    fn gather_takes_a_usable_method_even_when_another_method_is_level_gated() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("mining.copper", 1);
        let snapshot = snapshot(&plan, 1);
        let iron = plan
            .catalog
            .methods()
            .iter()
            .position(|method| method.id.0.as_ref() == "mining.iron")
            .unwrap();
        plan.methods = Arc::from([iron, plan.methods[0]]);
        // The fixture observes copper only, not the first (unusable) method.
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(ledger.as_ref().unwrap().outbox.iter().any(|op| matches!(
            &op.effect,
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::Loc { action, .. })
                if action == "Mine"
        )));
    }

    /// Quest paths gather by resource key (`"resource": "iron"`). The key names every method of that resource: regular
    /// iron and the Haunted Mine veins. A path that names the method id (`"mining.iron"`) still gets exactly one.
    #[test]
    fn a_resource_key_compiles_to_every_method_of_its_resource_and_a_method_id_to_one() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
        let catalog = api::selected::FamilyPreparation::run({
            let selected = Arc::clone(&selected);
            move |worker| api::gather_methods::prepare(&selected, worker)
        })
        .unwrap()
        .join()
        .unwrap()
        .unwrap();
        let ids = |args: serde_json::Value| -> Vec<String> {
            let need = provisioning_tool_need(&args, Arc::clone(&catalog), &selected)
                .unwrap_or_else(|error| panic!("{args} does not compile: {error:?}"));
            need.methods
                .iter()
                .map(|&index| catalog.methods()[index].id.0.to_string())
                .collect()
        };
        let until = serde_json::json!({ "obj": "iron_ore", "qty": 2 });
        assert_eq!(
            ids(serde_json::json!({ "skill": "mining", "resource": "iron", "until": until })),
            ["mining.iron", "mining.iron.get_ore_normal"]
        );
        assert_eq!(
            ids(serde_json::json!({ "skill": "mining", "method": "mining.iron", "until": until })),
            ["mining.iron"]
        );
    }

    #[test]
    fn gather_arrives_at_a_loc_footprint_not_its_origin() {
        if !api::test_support::game_data_available() {
            return;
        }
        let plan = plan("mining.copper", 1);
        let mut snapshot = snapshot(&plan, 1);
        let mut loc = snapshot.locs()[0].clone();
        loc.width = 3;
        loc.footprint_width = 3;
        snapshot.seed_local_player(local_player(WorldTile {
            x: loc.tile.x + 3,
            ..loc.tile
        }));
        snapshot.seed_locs(vec![loc]);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let outbox = &ledger.as_ref().unwrap().outbox;
        assert!(!outbox
            .iter()
            .any(|op| matches!(op.effect, crate::native::HostEffect::Walk(_))));
        assert!(outbox.iter().any(|op| matches!(
            &op.effect, crate::native::HostEffect::Interaction(crate::interact::InteractReq::Loc { action, .. })
                if action == "Mine"
        )));
    }

    #[test]
    fn gather_level_gate_emits_nothing_and_missing_evidence_has_a_fixed_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let iron = plan("mining.iron", 1);
        let snapshot = snapshot(&iron, 1);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| iron.begin(cx).unwrap())
        });
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 2, |tick| with_step(tick, |cx| run
                .poll(cx))),
            Poll::Ready(Err(ActionError::Unavailable(_)))
        ));
        assert!(ledger.is_none());
        let copper = plan("mining.copper", 1);
        let missing = GameSnapshot::new();
        let mut run = with_tick(&missing, &mut ledger, 1, |tick| {
            with_step(tick, |cx| copper.begin(cx).unwrap())
        });
        assert!(
            with_tick(&missing, &mut ledger, 10, |tick| with_step(tick, |cx| run
                .poll(cx)))
            .is_pending()
        );
        assert!(matches!(
            with_tick(&missing, &mut ledger, 52, |tick| with_step(tick, |cx| run
                .poll(cx))),
            Poll::Ready(Err(ActionError::Failed(_)))
        ));
    }

    #[test]
    fn inventory_goal_wins_at_an_expired_gather_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let plan = plan("mining.copper", 1);
        let mut snapshot = snapshot(&plan, 1);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 1, 1)], 28);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 3, |tick| {
                tick.cx.active_now = Duration::from_secs(40);
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Ok(_))
        ));
    }

    #[test]
    fn long_authored_approach_does_not_consume_the_gather_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("mining.copper", 1);
        plan.duration = Duration::from_secs(5);
        let mut snapshot = snapshot(&plan, 1);
        let resource = snapshot.locs()[0].tile;
        let here = WorldTile {
            x: resource.x + 20,
            ..resource
        };
        snapshot.seed_local_player(local_player(here));
        let anchor = WorldTile {
            x: resource.x + 1,
            ..resource
        };
        plan.anchor = Some(anchor);
        plan.radius = 4;
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            tick.cx.active_now = Duration::from_secs(40);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());

        post_walk_receipt(&mut ledger, 4, crate::native::WalkEnd::Arrived, None);
        snapshot.seed_local_player(local_player(anchor));
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            tick.cx.active_now = Duration::from_secs(40);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(ledger.as_ref().is_some_and(|ledger| {
            ledger.outbox.iter().any(|operation| {
                matches!(
                    &operation.effect,
                    crate::native::HostEffect::Interaction(
                        crate::interact::InteractReq::Loc { action, .. }
                    ) if action == "Mine"
                )
            })
        }));
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 5, |tick| {
                tick.cx.active_now = Duration::from_millis(46_000);
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Err(ActionError::Failed(_)))
        ));
    }

    #[test]
    fn retryable_anchor_walk_failure_resumes_the_empty_area_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("mining.copper", 1);
        plan.duration = Duration::from_secs(5);
        let mut snapshot = snapshot(&plan, 1);
        let anchor = snapshot.local_player().unwrap().player.network;
        plan.anchor = Some(anchor);
        plan.radius = 4;
        snapshot.seed_local_player(local_player(WorldTile {
            x: anchor.x + 20,
            ..anchor
        }));
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.cx.active_now = Duration::ZERO;
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            tick.cx.active_now = Duration::from_secs(1);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(
            &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
            crate::native::HostEffect::Walk(_)
        ));
        snapshot.seed_local_player(local_player(anchor));
        snapshot.seed_locs(vec![]);
        post_walk_receipt(&mut ledger, 3, crate::native::WalkEnd::RouteEnded, None);
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            tick.cx.active_now = Duration::from_secs(40);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            tick.cx.active_now = Duration::from_secs(43);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 5, |tick| {
                tick.cx.active_now = Duration::from_secs(44);
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Err(ActionError::Failed(reason)))
                if reason.as_ref() == "gather deadline exhausted"
        ));
    }

    #[test]
    fn resource_reapproaches_consume_the_pre_harvest_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("mining.copper", 1);
        plan.duration = Duration::from_secs(5);
        let mut snapshot = snapshot(&plan, 1);
        let resource = snapshot.locs()[0].tile;
        snapshot.seed_local_player(local_player(WorldTile {
            x: resource.x - 4,
            ..resource
        }));
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.cx.active_now = Duration::ZERO;
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        for (tick_number, seconds) in [(2, 1), (3, 2), (4, 3), (5, 4)] {
            if tick_number > 2 {
                post_walk_receipt(
                    &mut ledger,
                    tick_number,
                    crate::native::WalkEnd::Arrived,
                    None,
                );
            }
            assert!(with_tick(&snapshot, &mut ledger, tick_number, |tick| {
                tick.cx.active_now = Duration::from_secs(seconds);
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert!(matches!(
                &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
                crate::native::HostEffect::Walk(_)
            ));
        }
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 6, |tick| {
                tick.cx.active_now = Duration::from_secs(5);
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Err(ActionError::Failed(reason)))
                if reason.as_ref() == "gather deadline exhausted"
        ));
    }

    #[test]
    fn gather_deadline_refreshes_on_strict_inventory_high_water_progress() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("mining.copper", 4);
        plan.duration = Duration::from_secs(10);
        let mut snapshot = snapshot(&plan, 1);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());

        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 1, 1)], 28);
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            tick.cx.active_now = Duration::from_secs(10);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 2, 1)], 28);
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            tick.cx.active_now = Duration::from_secs(19);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());

        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 1, 1)], 28);
        assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
            tick.cx.active_now = Duration::from_secs(25);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 2, 1)], 28);
        assert!(with_tick(&snapshot, &mut ledger, 6, |tick| {
            tick.cx.active_now = Duration::from_millis(28_500);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 7, |tick| {
                tick.cx.active_now = Duration::from_millis(29_100);
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Err(ActionError::Failed(_)))
        ));
    }

    #[test]
    fn expired_gather_window_cannot_be_resurrected_by_new_inventory_progress() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("mining.copper", 3);
        plan.duration = Duration::from_secs(10);
        let mut snapshot = snapshot(&plan, 1);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());

        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 1, 1)], 28);
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            tick.cx.active_now = Duration::from_secs(10);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 2, 1)], 28);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 4, |tick| {
                tick.cx.active_now = Duration::from_millis(20_100);
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Err(ActionError::Failed(_)))
        ));
    }

    #[test]
    fn manual_approach_cancellation_wins_over_an_inventory_goal() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut plan = plan("mining.copper", 1);
        let mut snapshot = snapshot(&plan, 1);
        let tile = snapshot.local_player().unwrap().player.actor.tile;
        plan.anchor = Some(WorldTile {
            x: tile.x + 40,
            ..tile
        });
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        super::super::tests::post_user_input_walk_receipt(&mut ledger, 3);
        snapshot.seed_inventory(vec![held(1265, 1, 0), held(436, 1, 1)], 28);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 3, |tick| {
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Err(ActionError::UserInput))
        ));
    }
    #[test]
    fn compiled_woodcutting_gather_runs_until_three_bundled_normal_logs() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (plan, catalog, method_index, axe_id, op) = compiled_woodcutting_step();
        let mut snapshot = woodcutting_snapshot(&catalog, method_index, axe_id, &op);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(ledger.as_ref().is_some_and(|ledger| {
            ledger.outbox.iter().any(|operation| {
            matches!(
                &operation.effect,
                crate::native::HostEffect::Interaction(crate::interact::InteractReq::Loc { action, .. })
                    if action.as_str() == &*op
            )
        })
        }));

        snapshot.seed_inventory(vec![held(axe_id, 1, 0), held(1511, 3, 1)], 28);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 3, |tick| {
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Ok(_))
        ));
    }
}
