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
