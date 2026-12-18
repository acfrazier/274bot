//! Step executor for Quester v2's 8 thin verbs (`talk`, `interact`, `use`,
//! `acquire`, `equip`, `combat`, `walk`, `custom`).

use super::combat::{CombatStepArgs, CombatStepPoll, CombatStepRunner};
use super::custom::CustomExec;
use super::dialogue::DialogueDrive;
use super::emit::PendingEmit;
use super::exec_approach::{poll_direct_walk, DirectWalkState};
use super::exec_equip::{start_equip, EquipExec};
use super::exec_interact::{
    poll_approach, ApproachGoal, ApproachState, InteractExec, TalkExec, UseExec,
};
use super::exec_lookup::chat_is_open;
use super::exec_repeat::RepeatExec;
use super::exec_widget::{WaitExec, WidgetExec};
use super::schema::{resolve_item_id, tile_from_array, QuestItemReq, QuestStep, SkipCondition};
use crate::acquire::run::AcquireRun;
use crate::acquire::seat::{evaluate_seat_plan, AcquireSeatArgs};
use crate::acquire::{AcquireOutcome, AcquireVerdict, OpenGate};
use crate::native::{ActionError, NativeTick, WalkBit, WalkOptions, WalkRequest};
use api::game_data::SelectedGameData;
use api::named_banks::NamedBankFacts;
use api::quest_progress::EvidenceStamp;
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

/// Shared immutable step execution context passed from [`QuesterV2`].
#[derive(Clone, Copy)]
pub struct StepCtx<'a> {
    pub selected: &'a Arc<SelectedGameData>,
    pub banks: &'a Arc<NamedBankFacts>,
    pub walk_opts: WalkOptions,
    pub must_keep: &'a [String],
    pub quest_items: &'a [QuestItemReq],
    pub quest_varp: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepPoll {
    Working { in_combat: bool, neural: bool },
    Done,
}

/// Live state machine for whichever [`QuestStep`] is currently executing.
pub enum StepExec {
    Done,
    Walk {
        target: WorldTile,
        radius: i32,
        /// The step authored `rewind_to`: a relocation ends the walk as `Blocked` so the
        /// runner rewinds instead of treating the new position as progress.
        rewind_on_relocate: bool,
        approach: ApproachState,
    },
    DirectWalk {
        target: WorldTile,
        radius: i32,
        state: DirectWalkState,
    },
    Acquire(Box<AcquireRun>),
    Talk(TalkExec),
    Interact(InteractExec),
    Use(UseExec),
    Equip(EquipExec),
    Combat(Box<CombatStepRunner>),
    Widget(WidgetExec),
    Wait(WaitExec),
    Custom(Box<CustomExec>),
    Repeat(Box<RepeatExec>),
}

impl StepExec {
    pub(super) fn is_actively_fighting(&self) -> bool {
        match self {
            Self::Combat(c) => c.is_actively_fighting(),
            Self::Repeat(r) => r.is_actively_fighting(),
            _ => false,
        }
    }

    pub(super) fn is_in_dialogue(&self) -> bool {
        match self {
            Self::Talk(t) => t.clicked_tick.is_some() || t.dialogue.is_some(),
            Self::Repeat(r) => r.is_in_dialogue(),
            _ => false,
        }
    }

    pub(super) fn suppress_eat(&self) -> bool {
        match self {
            Self::Combat(c) => c.is_actively_fighting(),
            Self::Repeat(r) => r.suppress_eat(),
            _ => false,
        }
    }

    pub(super) fn can_skip_now(&self, snapshot: &SnapshotView<'_>) -> bool {
        if chat_is_open(snapshot) {
            return false;
        }
        match self {
            Self::Talk(exec) => !exec.emit.busy() && exec.dialogue.is_none(),
            Self::Interact(exec) => !exec.emit.busy() && exec.dialogue.is_none(),
            Self::Use(exec) => !exec.emit.busy() && exec.dialogue.is_none(),
            Self::Widget(exec) => !exec.emit.busy() && exec.dialogue.is_none(),
            Self::Repeat(exec) => exec.can_skip_now(snapshot),
            Self::Done
            | Self::Walk { .. }
            | Self::DirectWalk { .. }
            | Self::Acquire(_)
            | Self::Equip(_)
            | Self::Combat(_)
            | Self::Wait(_)
            | Self::Custom(_) => true,
        }
    }
}

/// Build an area-arrival [`WalkRequest`] for Quester v2 steps.
pub(super) fn walk_near(
    target: WorldTile,
    radius: i32,
    options: WalkOptions,
    required_after: EvidenceStamp,
) -> WalkRequest {
    walk_with_arrival(
        target,
        radius,
        None,
        nav_planner::contract::ArrivalKind::Area,
        options,
        required_after,
    )
}

pub(super) fn walk_reach(
    target: WorldTile,
    radius: i32,
    loc_id: Option<i32>,
    options: WalkOptions,
    required_after: EvidenceStamp,
) -> WalkRequest {
    walk_with_arrival(
        target,
        radius.min(1),
        loc_id,
        nav_planner::contract::ArrivalKind::Reach,
        options,
        required_after,
    )
}

fn walk_with_arrival(
    target: WorldTile,
    radius: i32,
    loc_id: Option<i32>,
    arrival: nav_planner::contract::ArrivalKind,
    mut options: WalkOptions,
    required_after: EvidenceStamp,
) -> WalkRequest {
    options.allow_danger_zones = WalkBit::Allow;
    WalkRequest {
        target,
        candidate_goals: None,
        loc_id,
        radius: u16::try_from(radius.max(0)).unwrap_or(u16::MAX),
        arrival,
        options,
        required_after,
        evidence: None,
        cross: Box::default(),
        avoid: Box::default(),
        protect: false,
        food_guard: false,
        cure_guard: false,
        allow: Default::default(),
        dialogue_prefer: None,
    }
}

/// Evaluate whether a step's `skip_if` condition is already satisfied.
///
/// Populated fields on one `SkipCondition` object are ANDed together; `any`
/// succeeds if any child condition holds. An empty `SkipCondition` never skips.
pub fn should_skip(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
    quest_varp: Option<i32>,
    since_seq: i32,
) -> bool {
    let checks = [
        check_has_item(skip, snapshot, data),
        check_lacks_item(skip, snapshot, data),
        check_worn_item(skip, snapshot, data),
        check_chat(skip, snapshot, since_seq),
        check_varp_bits(skip, quest_varp),
        check_location(skip, snapshot.here().map(|o| o.value)),
        check_any(skip, snapshot, data, quest_varp, since_seq),
    ];
    let mut saw_any = false;
    for outcome in checks.into_iter().flatten() {
        saw_any = true;
        if !outcome {
            return false;
        }
    }
    saw_any
}

fn check_any(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
    quest_varp: Option<i32>,
    since_seq: i32,
) -> Option<bool> {
    if skip.any.is_empty() {
        return None;
    }
    Some(
        skip.any
            .iter()
            .any(|sub| should_skip(sub, snapshot, data, quest_varp, since_seq)),
    )
}

fn check_location(skip: &SkipCondition, here: Option<WorldTile>) -> Option<bool> {
    let has_loc = skip.in_area.is_some() || skip.not_in_area.is_some() || skip.on_level.is_some();
    if !has_loc {
        return None;
    }
    let tile = match here {
        Some(h) => h,
        None => return Some(false),
    };
    let in_ok = skip.in_area.is_none_or(|a| in_box(tile, a));
    let not_in_ok = skip.not_in_area.is_none_or(|a| !in_box(tile, a));
    let lvl_ok = skip.on_level.is_none_or(|lvl| tile.level == lvl);
    Some(in_ok && not_in_ok && lvl_ok)
}

fn check_chat(skip: &SkipCondition, snapshot: &SnapshotView<'_>, since_seq: i32) -> Option<bool> {
    let needle = skip.chat_contains.as_deref()?;
    let Some(lines) = snapshot.chat_lines(since_seq) else {
        return Some(false);
    };
    let lower = needle.to_ascii_lowercase();
    let matched = lines
        .value
        .iter()
        .any(|row| row.text.to_ascii_lowercase().contains(&lower));
    Some(matched)
}

fn check_varp_bits(skip: &SkipCondition, quest_varp: Option<i32>) -> Option<bool> {
    if skip.varp_bit_set.is_none() && skip.varp_bit_clear.is_none() {
        return None;
    }
    let val = match quest_varp {
        Some(v) => v,
        None => return Some(false),
    };
    let set_ok = skip
        .varp_bit_set
        .is_none_or(|bit| bit < 31 && (val & (1i32 << bit)) != 0);
    let clear_ok = skip
        .varp_bit_clear
        .is_none_or(|bit| bit < 31 && (val & (1i32 << bit)) == 0);
    Some(set_ok && clear_ok)
}

fn check_has_item(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
) -> Option<bool> {
    let item = skip.has_item.as_deref()?;
    let want = skip.has_qty.unwrap_or(1).max(1);
    Some(
        resolve_item_id(data, item)
            .is_some_and(|id| snapshot.stock().carried(id).unwrap_or(0) >= want),
    )
}

fn check_lacks_item(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
) -> Option<bool> {
    let item = skip.lacks_item.as_deref()?;
    Some(resolve_item_id(data, item).is_some_and(|id| snapshot.stock().carried(id) == Some(0)))
}

fn check_worn_item(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
) -> Option<bool> {
    let item = skip.worn_item.as_deref()?;
    Some(resolve_item_id(data, item).is_some_and(|id| snapshot.stock().worn(id).unwrap_or(0) > 0))
}

const fn in_box(here: WorldTile, area: [i32; 5]) -> bool {
    here.level == area[4]
        && here.x >= area[0]
        && here.x <= area[2]
        && here.z >= area[1]
        && here.z <= area[3]
}

/// Start one [`QuestStep`] into a [`StepExec`].
pub fn start_step(
    step: &QuestStep,
    tick: &mut NativeTick<'_>,
    ctx: StepCtx<'_>,
) -> Result<StepExec, ActionError> {
    match step {
        QuestStep::Walk {
            tile,
            radius,
            direct,
            rewind_to,
            ..
        } => Ok(start_walk(*tile, *radius, *direct, rewind_to.is_some())),
        QuestStep::Acquire { .. } => start_acquire(step, tick, ctx),
        QuestStep::Talk { .. } => Ok(start_talk(step)),
        QuestStep::Interact { .. } => Ok(start_interact(step)),
        QuestStep::Use { .. } => Ok(start_use(step)),
        QuestStep::Equip { .. } => start_equip(step, tick, ctx),
        QuestStep::Combat { .. } => Ok(start_combat(step)),
        QuestStep::Widget { .. } => Ok(start_widget(step)),
        QuestStep::Wait { .. } => Ok(start_wait(step)),
        QuestStep::Custom { handler, args, .. } => start_custom(handler, args, ctx),
        QuestStep::Repeat {
            until,
            max_iters,
            steps,
            ..
        } => Ok(StepExec::Repeat(Box::new(RepeatExec::start(
            until.clone(),
            *max_iters,
            steps.clone(),
            tick,
        )))),
        QuestStep::Call { name, .. } => Err(ActionError::Blocked(
            format!("unexpanded macro call `{name}`").into(),
        )),
    }
}

fn start_custom(
    handler: &str,
    args: &serde_json::Value,
    ctx: StepCtx<'_>,
) -> Result<StepExec, ActionError> {
    Ok(StepExec::Custom(Box::new(CustomExec::start(
        handler, args, ctx,
    )?)))
}

fn start_walk(tile: [i32; 3], radius: i32, direct: bool, rewind_on_relocate: bool) -> StepExec {
    if direct {
        return StepExec::DirectWalk {
            target: tile_from_array(tile),
            radius: radius.max(0),
            state: DirectWalkState::default(),
        };
    }
    StepExec::Walk {
        target: tile_from_array(tile),
        radius: radius.max(0),
        rewind_on_relocate,
        approach: ApproachState::default(),
    }
}

fn start_talk(step: &QuestStep) -> StepExec {
    let QuestStep::Talk {
        npc,
        npc_id,
        action,
        tile,
        radius,
        choices,
        continue_only,
        until_dialog,
        until_item,
        ..
    } = step
    else {
        return StepExec::Done;
    };
    let authored = tile.map(tile_from_array);
    StepExec::Talk(TalkExec {
        npc: npc.clone(),
        npc_id: *npc_id,
        action: action.clone().unwrap_or_else(|| "Talk-to".to_owned()),
        authored_tile: authored,
        tile: authored,
        radius: *radius,
        approach: ApproachState::default(),
        dialogue: continue_only
            .then(|| DialogueDrive::new(choices.clone()).with_until_dialog(until_dialog.clone())),
        choices: choices.clone(),
        continue_only: *continue_only,
        until_dialog: until_dialog.clone(),
        until_item: until_item.clone(),
        item_attempts: 0,
        clicked_tick: None,
        arrived_tick: None,
        retries: 0,
        emit: PendingEmit::new(),
    })
}

fn start_interact(step: &QuestStep) -> StepExec {
    let QuestStep::Interact {
        target_kind,
        name,
        id,
        action,
        tile,
        radius,
        choices,
        until_item,
        until_qty,
        until_chat,
        until_in_area,
        until_not_in_area,
        drop_items,
        ..
    } = step
    else {
        return StepExec::Done;
    };
    StepExec::Interact(InteractExec {
        kind: *target_kind,
        name: name.clone(),
        id: *id,
        action: action.clone(),
        tile: tile.map(tile_from_array),
        radius: *radius,
        approach: ApproachState::default(),
        dialogue: None,
        choices: choices.clone(),
        until_item: until_item.clone(),
        until_qty: (*until_qty).max(1),
        until_chat: until_chat.clone(),
        until_in_area: *until_in_area,
        until_not_in_area: *until_not_in_area,
        drop_items: drop_items.clone(),
        start_chat_seq: None,
        chat_attempts: 0,
        area_attempts: 0,
        accepted_tick: None,
        accepted_chat_seq: 0,
        last_tile: None,
        arrived_tick: None,
        retries: 0,
        opening_container: false,
        emit: PendingEmit::new(),
    })
}

fn start_use(step: &QuestStep) -> StepExec {
    let QuestStep::Use {
        item,
        target_kind,
        target,
        target_id,
        tile,
        radius,
        choices,
        repeat,
        skip_if_missing,
        skip_if,
        ..
    } = step
    else {
        return StepExec::Done;
    };
    StepExec::Use(UseExec {
        item: item.clone(),
        target_kind: *target_kind,
        target: target.clone(),
        target_id: *target_id,
        tile: tile.map(tile_from_array),
        radius: *radius,
        approach: ApproachState::default(),
        dialogue: None,
        choices: choices.clone(),
        accepted_tick: None,
        accepted_chat_seq: 0,
        last_tile: None,
        arrived_tick: None,
        retries: 0,
        repeat: *repeat,
        skip_if_missing: *skip_if_missing,
        has_skip_if: skip_if.is_some(),
        pre_use_count: None,
        pre_target_count: None,
        uses_done: 0,
        emit: PendingEmit::new(),
    })
}

fn start_widget(step: &QuestStep) -> StepExec {
    let QuestStep::Widget {
        component_id,
        make_slot,
        make_item_id,
        target_kind,
        target,
        target_id,
        tile,
        radius,
        choices,
        repeat,
        until_chat,
        ..
    } = step
    else {
        return StepExec::Done;
    };
    StepExec::Widget(WidgetExec {
        component_id: *component_id,
        make_slot: *make_slot,
        make_item_id: *make_item_id,
        target_kind: *target_kind,
        target: target.clone(),
        target_id: *target_id,
        tile: tile.map(tile_from_array),
        radius: *radius,
        approach: ApproachState::default(),
        dialogue: None,
        choices: choices.clone(),
        repeat: *repeat,
        until_chat: until_chat.clone(),
        start_chat_seq: None,
        done_count: 0,
        accepted_tick: None,
        arrived_tick: None,
        retries: 0,
        emit: PendingEmit::new(),
    })
}

fn start_wait(step: &QuestStep) -> StepExec {
    let QuestStep::Wait {
        ticks,
        until_chat,
        close_modal,
        ..
    } = step
    else {
        return StepExec::Done;
    };
    StepExec::Wait(WaitExec {
        ticks: *ticks,
        until_chat: until_chat.clone(),
        close_modal: *close_modal,
        start_tick: None,
        start_chat_seq: None,
        dialogue: None,
        emit: PendingEmit::new(),
    })
}

fn start_combat(step: &QuestStep) -> StepExec {
    let QuestStep::Combat {
        npc,
        npc_id,
        tile,
        radius,
        neural,
        loot,
        kill_count,
        budget_ticks,
        ..
    } = step
    else {
        return StepExec::Done;
    };
    StepExec::Combat(Box::new(CombatStepRunner::new(CombatStepArgs {
        npc_name: npc.clone(),
        npc_id: *npc_id,
        tile: *tile,
        radius: *radius,
        use_neural: *neural,
        loot_item: loot.clone(),
        kill_count: *kill_count,
        budget_ticks: *budget_ticks,
    })))
}

fn start_acquire(
    step: &QuestStep,
    tick: &NativeTick<'_>,
    ctx: StepCtx<'_>,
) -> Result<StepExec, ActionError> {
    let QuestStep::Acquire {
        item,
        qty,
        method,
        allow_wilderness,
        ..
    } = step
    else {
        return Ok(StepExec::Done);
    };
    let mut walk_opts = ctx.walk_opts;
    if let Some(allow) = *allow_wilderness {
        walk_opts.allow_wilderness = if allow {
            WalkBit::Allow
        } else {
            WalkBit::Forbid
        };
    }
    let want_qty = (*qty).max(1);
    let effective_method = resolve_acquire_method(item, want_qty, *method, tick, ctx);
    let Some(effective_method) = effective_method else {
        return Ok(StepExec::Done);
    };
    let args = AcquireSeatArgs {
        item: item.clone(),
        qty: want_qty,
        method: effective_method,
        walk: walk_opts,
        dry_run: false,
    };
    match start_acquire_run(&args, ctx.selected, ctx.banks, &tick.cx)? {
        Some(run) => Ok(StepExec::Acquire(Box::new(run))),
        None => Ok(StepExec::Done),
    }
}

fn resolve_acquire_method(
    item: &str,
    want_qty: i32,
    method: crate::acquire::AcquireMethod,
    tick: &NativeTick<'_>,
    ctx: StepCtx<'_>,
) -> Option<crate::acquire::AcquireMethod> {
    let Some(id) = resolve_item_id(ctx.selected, item) else {
        return Some(method);
    };
    let snapshot = tick.cx.snapshot();
    let stock = snapshot.stock();
    let carried = stock.carried(id).unwrap_or(0);
    if carried >= want_qty {
        return None;
    }
    let bank = stock.banked(id);
    if method == crate::acquire::AcquireMethod::Bank {
        let in_manifest = ctx
            .quest_items
            .iter()
            .any(|req| resolve_item_id(ctx.selected, &req.item) == Some(id));
        if !in_manifest && bank == Some(0) {
            return None;
        }
        return Some(method);
    }
    if bank.is_some_and(|b| carried.saturating_add(b) >= want_qty) {
        return Some(crate::acquire::AcquireMethod::Bank);
    }
    Some(method)
}

pub(super) fn start_acquire_run(
    args: &AcquireSeatArgs,
    selected: &Arc<SelectedGameData>,
    banks: &Arc<NamedBankFacts>,
    cx: &crate::native::ActionContext<'_>,
) -> Result<Option<AcquireRun>, ActionError> {
    let (evaluated, _snapshot) = evaluate_seat_plan(args, selected, cx);
    let (_item_id, request, verdict) =
        evaluated.map_err(|msg| ActionError::Blocked(Arc::from(msg)))?;
    match verdict {
        AcquireVerdict::Satisfied => Ok(None),
        AcquireVerdict::Blocked(block) => Err(ActionError::Blocked(Arc::from(format!(
            "{}: {}",
            block.code(),
            block.message
        )))),
        AcquireVerdict::Plan(plan) => Ok(Some(AcquireRun::new(request, plan, banks, cx))),
    }
}

impl StepExec {
    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        ctx: StepCtx<'_>,
    ) -> Result<StepPoll, ActionError> {
        match self {
            Self::Done => Ok(StepPoll::Done),
            Self::Walk {
                target,
                radius,
                rewind_on_relocate,
                approach,
            } => poll_walk(
                *target,
                *radius,
                *rewind_on_relocate,
                approach,
                tick,
                ctx.walk_opts,
            ),
            Self::DirectWalk {
                target,
                radius,
                state,
            } => {
                if poll_direct_walk(state, *target, *radius, tick.actions, &mut tick.cx)? {
                    Ok(StepPoll::Done)
                } else {
                    Ok(idle())
                }
            }
            Self::Acquire(run) => poll_acquire(run, tick),
            Self::Talk(exec) => exec.poll(tick.actions, &mut tick.cx, ctx.selected, ctx.walk_opts),
            Self::Interact(exec) => {
                exec.poll(tick.actions, &mut tick.cx, ctx.selected, ctx.walk_opts)
            }
            Self::Use(exec) => exec.poll(tick.actions, &mut tick.cx, ctx.selected, ctx.walk_opts),
            Self::Equip(exec) => exec.poll(tick, ctx.selected, ctx.banks, ctx.walk_opts),
            Self::Combat(runner) => poll_combat(runner, tick, ctx.selected, ctx.walk_opts),
            other => other.poll_misc(tick, ctx),
        }
    }

    fn poll_misc(
        &mut self,
        tick: &mut NativeTick<'_>,
        ctx: StepCtx<'_>,
    ) -> Result<StepPoll, ActionError> {
        match self {
            Self::Widget(exec) => {
                exec.poll(tick.actions, &mut tick.cx, ctx.selected, ctx.walk_opts)
            }
            Self::Wait(exec) => exec.poll(tick.actions, &mut tick.cx),
            Self::Custom(exec) => exec.poll(tick, ctx),
            Self::Repeat(exec) => exec.poll(tick, ctx),
            _ => Ok(StepPoll::Done),
        }
    }
}

fn poll_walk(
    target: WorldTile,
    radius: i32,
    rewind_on_relocate: bool,
    approach: &mut ApproachState,
    tick: &mut NativeTick<'_>,
    walk_opts: WalkOptions,
) -> Result<StepPoll, ActionError> {
    let goal = ApproachGoal {
        tile: Some(target),
        radius,
        require_reach: false,
        loc_id: None,
    };
    let done = poll_approach(approach, goal, tick.actions, &mut tick.cx, walk_opts)?;
    if rewind_on_relocate && approach.relocated {
        return Err(ActionError::Blocked(Arc::from(format!(
            "walk to [{},{},{}] relocated by the server; rewinding",
            target.x, target.z, target.level
        ))));
    }
    if done {
        Ok(StepPoll::Done)
    } else {
        Ok(idle())
    }
}

fn poll_combat(
    runner: &mut CombatStepRunner,
    tick: &mut NativeTick<'_>,
    selected: &Arc<SelectedGameData>,
    walk_opts: WalkOptions,
) -> Result<StepPoll, ActionError> {
    match runner.poll(tick.actions, &mut tick.cx, selected, walk_opts)? {
        CombatStepPoll::Working { in_combat, neural } => {
            Ok(StepPoll::Working { in_combat, neural })
        }
        CombatStepPoll::Done => Ok(StepPoll::Done),
        CombatStepPoll::Failed(reason) => Err(ActionError::Blocked(reason)),
    }
}

pub(super) fn poll_acquire(
    run: &mut AcquireRun,
    tick: &mut NativeTick<'_>,
) -> Result<StepPoll, ActionError> {
    match run.poll(tick, OpenGate::Open) {
        Poll::Pending => Ok(idle()),
        Poll::Ready(Ok(AcquireOutcome::Done(_))) => Ok(StepPoll::Done),
        Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => Err(ActionError::Blocked(
            "nested child recipe unsupported".into(),
        )),
        Poll::Ready(Err(err)) => Err(err),
    }
}

pub(super) fn latest_chat_seq(snapshot: &SnapshotView<'_>) -> i32 {
    let Some(lines) = snapshot.chat_lines(0) else {
        return 0;
    };
    lines.value.iter().map(|r| r.sequence).max().unwrap_or(0)
}

pub(super) const fn idle() -> StepPoll {
    StepPoll::Working {
        in_combat: false,
        neural: false,
    }
}
