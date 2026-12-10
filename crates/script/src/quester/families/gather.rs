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
use super::common::completed_step;
use super::item_arg::ItemArg;
use crate::acquire::run::AcquireRun;
use crate::acquire::{AcquireOutcome, AcquirePlan, AcquireRequest, BankSequence, OpenGate};
use crate::gatherer::gather::{GatherEnd, GatherRun, GatherRunArgs, DEFAULT_STALL_TICKS};
use crate::gatherer::select::{
    select_for_quest, FishingSurvey, PlacementClass, SelectedTarget, SelectionObservation,
};
use crate::gatherer::settings::stat_name_of;
use crate::gatherer::settings::{admit_quest_method, GathererSettings};
use crate::gatherer::supply::{method_ready, method_tool_candidates};
use crate::gatherer::{AreaMode, WorkArea};
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions, WalkDangerQuery};
use crate::native_bank::{BankAction, BankItem};
use crate::quester::prereq::walk::PrereqWalk;
use api::bank_memory::Origin;
use api::gather_methods::{GatherCatalog, GatherMethod, GatherSkill};
use api::named_banks::NamedBank;
use api::selected::Truth;
use api::snapshot::{SnapshotView, StatView, WorldTile};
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
    let mut methods = Vec::new();
    for (index, method) in catalog.methods().iter().enumerate() {
        if method.skill != args.skill.catalog() || !selects_method(args, method) {
            continue;
        }
        if !api::gather_methods::known_rows(&method.products)
            .iter()
            .any(|product| product.item == item_id)
        {
            continue;
        }
        admit_quest_method("gather", method)
            .map_err(|_| CompileError::code("gather-method-incomplete"))?;
        methods.push(index);
    }
    if methods.is_empty() {
        return Err(CompileError::code("unresolved-gather-method"));
    }
    Ok((item_id, methods))
}

/// Whether the method is the one the step names: its selected resource, or its method id.
fn selects_method(args: &Args, method: &GatherMethod) -> bool {
    match (&args.resource, &args.method) {
        (Some(resource), None) => method
            .resources
            .iter()
            .any(|key| key.0.eq_ignore_ascii_case(resource.trim())),
        (None, Some(id)) => method.id.0.as_ref() == id,
        _ => false,
    }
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
        tools: Arc::clone(&tool_need.tools),
        bank: cx.bank,
        bank_required: cx.bank_required,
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
    tools: Arc<[BankItem]>,
    bank: Option<NamedBank>,
    bank_required: bool,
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
            tools: Arc::clone(&self.tools),
            bank: self.bank,
            bank_required: self.bank_required,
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
            tool_withdraw: None,
            tool_bank_state: ToolBankState::Unchecked,
            recovery: super::ApproachRecovery::default(),
            last_attempt: None,
        }))
    }
    fn settle_timeout(&self) -> Duration {
        self.duration
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolBankState {
    Unchecked,
    Scanned,
    Withdrawn,
}

struct Run {
    catalog: Arc<GatherCatalog>,
    methods: Arc<[usize]>,
    tools: Arc<[BankItem]>,
    bank: Option<NamedBank>,
    bank_required: bool,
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
    tool_withdraw: Option<AcquireRun>,
    tool_bank_state: ToolBankState,
    recovery: super::ApproachRecovery,
    last_attempt: Option<u64>,
    cross: Arc<[Arc<str>]>,
}

impl Run {
    /// Advances the approach walk. `Ok(true)` while one is pending; `Err` ends the pass with
    /// that poll.
    fn poll_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<bool, Poll<Result<StepOutcome, ActionError>>> {
        let Some(walk) = self.walk.as_mut() else {
            return Ok(false);
        };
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
            Poll::Pending => Ok(true),
            Poll::Ready(Err(error)) => Err(Poll::Ready(Err(error))),
            Poll::Ready(Ok(receipt)) => {
                let settled =
                    match super::settle_approach_walk(&mut self.recovery, receipt, &cx.tick.cx) {
                        Poll::Pending => return Err(Poll::Pending),
                        Poll::Ready(settled) => settled,
                    };
                settled.map_err(|error| Poll::Ready(Err(error)))?;
                self.approach = None;
                Ok(false)
            }
        }
    }

    fn resume_pre_harvest_deadline(&mut self, now: Duration) {
        if let Some(paused_at) = self.approach_paused_at.take() {
            if let Some(deadline) = self.pre_harvest_deadline.as_mut() {
                *deadline = (*deadline).saturating_add(now.saturating_sub(paused_at));
            }
        }
    }

    fn poll_tool_withdraw(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<bool, Poll<Result<StepOutcome, ActionError>>> {
        let Some(run) = self.tool_withdraw.as_mut() else {
            return Ok(false);
        };
        let result = run.poll(cx.tick, OpenGate::Open);
        if result.is_ready() {
            self.tool_withdraw = None;
            self.resume_pre_harvest_deadline(cx.tick.cx.active_now());
        }
        match result {
            Poll::Pending => Ok(true),
            Poll::Ready(Err(error)) => Err(Poll::Ready(Err(error))),
            Poll::Ready(Ok(AcquireOutcome::Done(_))) => Ok(false),
            Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => Err(Poll::Ready(Err(
                ActionError::Unavailable("gather tool bank step requested a child".into()),
            ))),
        }
    }

    /// Ensures a compatible gather tool is available, withdrawing one from the bank (or
    /// scanning an unknown bank once) before walking to the gather anchor.
    fn ensure_tool(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        stats: &[StatView],
    ) -> Poll<Result<(), ActionError>> {
        match self.methods_ready(&cx.tick.cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(())) => return Poll::Ready(Ok(())),
            Poll::Ready(Err(ActionError::Unavailable(reason)))
                if reason.as_ref() == "gather usable tool missing" => {}
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
        }
        let stock = cx.tick.cx.snapshot().stock();
        let mut first_legal = None;
        let mut banked_tool = None;
        for &index in self.methods.iter() {
            let Some(method) = self.catalog.methods().get(index) else {
                continue;
            };
            for candidate in method_tool_candidates(method, stats) {
                let Some(item) = self.tools.iter().find(|tool| tool.id == candidate.item) else {
                    continue;
                };
                first_legal.get_or_insert(item);
                if stock.bank_has(candidate.item, 1) == Truth::True {
                    banked_tool = Some(item.clone());
                    break;
                }
            }
            if banked_tool.is_some() {
                break;
            }
        }
        let action = if let Some(item) =
            banked_tool.filter(|_| self.tool_bank_state != ToolBankState::Withdrawn)
        {
            self.tool_bank_state = ToolBankState::Withdrawn;
            Some(BankAction::Withdraw { item, qty: 1 })
        } else if stock.banked_origin() == Origin::Unknown
            && self.tool_bank_state == ToolBankState::Unchecked
            && first_legal.is_some()
        {
            self.tool_bank_state = ToolBankState::Scanned;
            Some(BankAction::Scan)
        } else {
            None
        };
        let Some(action) = action else {
            return Poll::Ready(Err(ActionError::Unavailable(
                "gather usable tool missing".into(),
            )));
        };
        let request = AcquireRequest::bank_actions(
            self.bank,
            BankSequence {
                required: self.bank_required,
                partial_ok: false,
            },
            Arc::from([action]),
            cx.required_after,
        );
        if self.pre_harvest_deadline.is_some() {
            self.approach_paused_at
                .get_or_insert(cx.tick.cx.active_now());
        }
        self.tool_withdraw = Some(AcquireRun::new(
            request,
            AcquirePlan::authored(),
            cx.banks,
            &cx.tick.cx,
        ));
        match self.poll_tool_withdraw(cx) {
            Ok(true) => Poll::Pending,
            Ok(false) if self.tool_bank_state == ToolBankState::Scanned => Poll::Pending,
            Ok(false) => self.methods_ready(&cx.tick.cx),
            Err(Poll::Pending) => Poll::Pending,
            Err(Poll::Ready(Err(error))) => Poll::Ready(Err(error)),
            Err(Poll::Ready(Ok(_))) => Poll::Ready(Ok(())),
        }
    }

    /// Polls the running gather action. `Ready(Ok)` continues the pass; any other poll ends it.
    fn poll_gather(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<(), ActionError>> {
        let Some(handle) = &self.gather else {
            return Poll::Ready(Ok(()));
        };
        match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(result)) => {
                self.gather = None;
                match result.end {
                    GatherEnd::Full => Poll::Ready(Err(ActionError::Failed(
                        "gather inventory full before goal".into(),
                    ))),
                    GatherEnd::Refused => Poll::Ready(Ok(())),
                    GatherEnd::Hazard => Poll::Ready(Err(ActionError::Failed(
                        "gather resource became hazardous".into(),
                    ))),
                    GatherEnd::Depleted | GatherEnd::TargetGone | GatherEnd::Idle => {
                        Poll::Ready(Ok(()))
                    }
                }
            }
        }
    }

    fn deadline_expired(&self, now: Duration) -> bool {
        if let Some(deadline) = self.deadline {
            now >= deadline
        } else {
            self.approach_paused_at.is_none()
                && self
                    .pre_harvest_deadline
                    .is_some_and(|deadline| now >= deadline)
        }
    }

    /// A new carried-count high water extends the deadline once the gather has begun.
    fn track_inventory(&mut self, inventory_count: Option<i32>, now: Duration) {
        if self.deadline.is_some() {
            if let Some(count) = inventory_count.filter(|count| *count > self.inventory_high_water)
            {
                self.inventory_high_water = count;
                self.deadline = Some(now + self.duration);
            }
        }
    }

    /// Walks back to the authored anchor before any resource is chosen.
    fn begin_anchor_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        anchor: WorldTile,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let mut request = super::reach::walk_request(anchor, self.radius, None, cx.required_after);
        request.cross = self.cross.iter().cloned().collect();
        request.arrival = nav_planner::contract::ArrivalKind::Area;
        let walk = std::task::ready!(super::begin_approach_walk(&mut self.recovery, request, cx,))?;
        if self.pre_harvest_deadline.is_some() {
            self.approach_paused_at
                .get_or_insert(cx.tick.cx.active_now());
        }
        self.walk = Some(walk);
        Poll::Pending
    }

    /// The method gate: `Ready(Ok)` when a compiled method is ready, `Pending` while its
    /// observation is missing, and the refusal when every method was refused.
    fn methods_ready(&self, cx: &ActionContext<'_>) -> Poll<Result<(), ActionError>> {
        let snapshot = cx.snapshot();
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
        if ready {
            Poll::Ready(Ok(()))
        } else if unobserved {
            Poll::Pending
        } else {
            Poll::Ready(Err(ActionError::Unavailable(
                refusal
                    .expect("compiled gather methods are nonempty")
                    .into(),
            )))
        }
    }

    fn poll_acquire(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        inventory_count: Option<i32>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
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
        let Some(stat) = stats.value.iter().find(|stat| {
            stat.name
                .eq_ignore_ascii_case(stat_name_of(self.skill.catalog()))
        }) else {
            return Poll::Pending;
        };
        std::task::ready!(self.ensure_tool(cx, stats.value))?;
        let crossing = cx.tick.cx.crossing_declared(&self.cross);
        let walk_danger = cx
            .tick
            .walk_danger
            .map(|query| if crossing { query.crossing() } else { query });
        if let Some(anchor) = self.approach {
            if !super::reach::within(here.value, anchor, i32::from(self.radius)) {
                return self.begin_anchor_walk(cx, anchor);
            }
            self.approach = None;
            self.recovery.reset();
        }
        let area = *self.area.get_or_insert(WorkArea {
            mode: AreaMode::Start,
            anchor: here.value,
            radius: self.radius,
        });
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
        let Some(target) = selected
            .target
            .filter(|target| target.class == PlacementClass::Live)
        else {
            return Poll::Pending;
        };
        self.begin_harvest(cx, snapshot, walk_danger, target, inventory_count)
    }

    /// Walks to the selected live resource, or starts its gather when already in reach.
    fn begin_harvest(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        snapshot: SnapshotView<'_>,
        walk_danger: Option<&dyn WalkDangerQuery>,
        target: SelectedTarget,
        inventory_count: Option<i32>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if let Some(mut request) = target
            .approach(snapshot, cx.required_after, walk_danger)
            .map_err(|error| {
                ActionError::Unavailable(format!("safe resource access goals: {error}").into())
            })?
        {
            request.cross = self.cross.iter().cloned().collect();
            let walk =
                std::task::ready!(super::begin_approach_walk(&mut self.recovery, request, cx,))?;
            self.walk = Some(walk);
            return Poll::Pending;
        }
        self.recovery.reset();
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
}

/// The carried count of the step's item, when the inventory is observed.
fn carried_count(cx: &ActionContext<'_>, item_id: i32) -> Option<i32> {
    let inventory = cx.snapshot().inventory()?;
    Some(
        inventory
            .value
            .iter()
            .filter(|item| item.def.id == item_id)
            .fold(0i32, |count, item| count.saturating_add(item.count.max(0))),
    )
}

impl StepRun for Run {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let tool_pending = match self.poll_tool_withdraw(cx) {
            Ok(pending) => pending,
            Err(early) => return early,
        };
        let walk_pending = match self.poll_walk(cx) {
            Ok(pending) => pending,
            Err(early) => return early,
        };
        let inventory_count = carried_count(&cx.tick.cx, self.item_id);
        if inventory_count.is_some_and(|count| count >= self.qty) {
            self.gather = None;
            self.walk = None;
            self.tool_withdraw = None;
            return Poll::Ready(Ok(completed_step(&cx.tick.cx)));
        }
        let now = cx.tick.cx.active_now();
        if self.deadline_expired(now) {
            return Poll::Ready(Err(ActionError::Failed("gather deadline exhausted".into())));
        }
        self.track_inventory(inventory_count, now);
        if tool_pending || walk_pending {
            return Poll::Pending;
        }
        std::task::ready!(self.poll_gather(cx))?;
        self.poll_acquire(cx, inventory_count)
    }

    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(run) = self.tool_withdraw.as_mut() {
            run.cancel(actions);
        }
        if let Some(walk) = self.walk.as_mut() {
            walk.cancel();
        }
        self.tool_withdraw = None;
        self.gather = None;
        self.walk = None;
    }

    fn transfer_in_flight(&self) -> bool {
        self.tool_withdraw
            .as_ref()
            .is_some_and(AcquireRun::transfer_in_flight)
    }

    fn interrupt_transfer(&mut self, actions: &mut NativeActions) {
        if let Some(run) = self.tool_withdraw.as_mut() {
            run.interrupt_transfer(actions);
        }
    }
}
