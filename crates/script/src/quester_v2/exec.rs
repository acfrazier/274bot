//! Step executor for Quester v2's 8 thin verbs (`talk`, `interact`, `use`,
//! `acquire`, `equip`, `combat`, `walk`, `custom`).

use super::combat::{CombatStepArgs, CombatStepPoll, CombatStepRunner};
use super::custom_upass::UpassGridExec;
use super::dialogue::DialogueDrive;
use super::emit::PendingEmit;
use super::exec_equip::{start_equip, EquipExec};
use super::exec_interact::{poll_approach, InteractExec, TalkExec, UseExec};
use super::schema::{resolve_item_id, tile_from_array, QuestStep, SkipCondition};
use crate::acquire::run::AcquireRun;
use crate::acquire::seat::{evaluate_seat_plan, AcquireSeatArgs};
use crate::acquire::{AcquireOutcome, AcquireVerdict, OpenGate};
use crate::native::walk::Walk;
use crate::native::{ActionError, ActionHandle, NativeTick, WalkBit, WalkOptions, WalkRequest};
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
        handle: Option<ActionHandle<Walk>>,
    },
    Acquire(Box<AcquireRun>),
    Talk(TalkExec),
    Interact(InteractExec),
    Use(UseExec),
    Equip(EquipExec),
    Combat(Box<CombatStepRunner>),
    UpassGrid(Box<UpassGridExec>),
}

/// Build an area-arrival [`WalkRequest`] for Quester v2 steps.
pub(super) fn walk_near(
    target: WorldTile,
    radius: i32,
    options: WalkOptions,
    required_after: EvidenceStamp,
) -> WalkRequest {
    WalkRequest {
        target,
        candidate_goals: None,
        loc_id: None,
        radius: u16::try_from(radius.max(0)).unwrap_or(u16::MAX),
        arrival: nav_planner::contract::ArrivalKind::Area,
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
pub fn should_skip(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
    quest_varp: Option<i32>,
) -> bool {
    if skip_has_item(skip, snapshot, data)
        || skip_lacks_item(skip, snapshot, data)
        || skip_worn_item(skip, snapshot, data)
        || skip_chat_or_bits(skip, snapshot, quest_varp)
    {
        return true;
    }
    skip_location(skip, snapshot.here().map(|o| o.value))
}

fn skip_location(skip: &SkipCondition, here: Option<WorldTile>) -> bool {
    if let Some(area) = skip.in_area {
        if here.is_some_and(|h| in_box(h, area)) {
            return true;
        }
    }
    if let Some(area) = skip.not_in_area {
        if here.is_some_and(|h| !in_box(h, area)) {
            return true;
        }
    }
    if let Some(lvl) = skip.on_level {
        return here.is_some_and(|h| h.level == lvl);
    }
    false
}

fn skip_chat_or_bits(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    quest_varp: Option<i32>,
) -> bool {
    if let Some(needle) = skip.chat_contains.as_deref() {
        let lower = needle.to_ascii_lowercase();
        if let Some(lines) = snapshot.chat_lines(0) {
            if lines
                .value
                .iter()
                .any(|row| row.text.to_ascii_lowercase().contains(&lower))
            {
                return true;
            }
        }
    }
    if let (Some(bit), Some(val)) = (skip.varp_bit_set, quest_varp) {
        if bit < 31 && (val & (1i32 << bit)) != 0 {
            return true;
        }
    }
    if let (Some(bit), Some(val)) = (skip.varp_bit_clear, quest_varp) {
        if bit < 31 && (val & (1i32 << bit)) == 0 {
            return true;
        }
    }
    false
}

fn skip_has_item(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
) -> bool {
    let Some(item) = skip.has_item.as_deref() else {
        return false;
    };
    let want = skip.has_qty.unwrap_or(1).max(1);
    resolve_item_id(data, item).is_some_and(|id| snapshot.stock().carried(id).unwrap_or(0) >= want)
}

fn skip_lacks_item(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
) -> bool {
    let Some(item) = skip.lacks_item.as_deref() else {
        return false;
    };
    resolve_item_id(data, item).is_some_and(|id| snapshot.stock().carried(id).unwrap_or(0) == 0)
}

fn skip_worn_item(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
) -> bool {
    let Some(item) = skip.worn_item.as_deref() else {
        return false;
    };
    resolve_item_id(data, item).is_some_and(|id| snapshot.stock().worn(id).unwrap_or(0) > 0)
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
        QuestStep::Walk { tile, radius, .. } => start_walk(*tile, *radius, tick, ctx.walk_opts),
        QuestStep::Acquire { .. } => {
            start_acquire(step, tick, ctx.selected, ctx.banks, ctx.walk_opts)
        }
        QuestStep::Talk { .. } => Ok(start_talk(step)),
        QuestStep::Interact { .. } => Ok(start_interact(step)),
        QuestStep::Use { .. } => Ok(start_use(step)),
        QuestStep::Equip { .. } => start_equip(step, tick, ctx),
        QuestStep::Combat { .. } => Ok(start_combat(step)),
        QuestStep::Custom { handler, .. } if handler == "upass_grid" => Ok(StepExec::UpassGrid(
            Box::new(UpassGridExec::new(ctx.selected, ctx.walk_opts)),
        )),
        QuestStep::Custom { handler, .. } => Err(ActionError::Blocked(Arc::from(format!(
            "custom handler `{handler}` is not yet bound in quester_v2"
        )))),
    }
}

fn start_walk(
    tile: [i32; 3],
    radius: i32,
    _tick: &mut NativeTick<'_>,
    _walk_opts: WalkOptions,
) -> Result<StepExec, ActionError> {
    Ok(StepExec::Walk {
        target: tile_from_array(tile),
        radius: radius.max(0),
        handle: None,
    })
}

fn start_talk(step: &QuestStep) -> StepExec {
    let QuestStep::Talk {
        npc,
        tile,
        radius,
        choices,
        continue_only,
        ..
    } = step
    else {
        return StepExec::Done;
    };
    StepExec::Talk(TalkExec {
        npc: npc.clone(),
        tile: tile.map(tile_from_array),
        radius: *radius,
        walk: None,
        dialogue: continue_only.then(|| DialogueDrive::new(choices.clone())),
        choices: choices.clone(),
        continue_only: *continue_only,
        clicked_tick: None,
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
        walk: None,
        dialogue: None,
        choices: choices.clone(),
        until_item: until_item.clone(),
        until_qty: (*until_qty).max(1),
        sent_tick: None,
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
        walk: None,
        dialogue: None,
        choices: choices.clone(),
        sent_tick: None,
        repeat: *repeat,
        uses_done: 0,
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
    selected: &Arc<SelectedGameData>,
    banks: &Arc<NamedBankFacts>,
    mut walk_opts: WalkOptions,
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
    if let Some(allow) = *allow_wilderness {
        walk_opts.allow_wilderness = if allow {
            WalkBit::Allow
        } else {
            WalkBit::Forbid
        };
    }
    let args = AcquireSeatArgs {
        item: item.clone(),
        qty: (*qty).max(1),
        method: *method,
        walk: walk_opts,
        dry_run: false,
    };
    match start_acquire_run(&args, selected, banks, &tick.cx)? {
        Some(run) => Ok(StepExec::Acquire(Box::new(run))),
        None => Ok(StepExec::Done),
    }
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
                handle,
            } => poll_walk(*target, *radius, handle, tick, ctx.walk_opts),
            Self::Acquire(run) => poll_acquire(run, tick),
            Self::Talk(exec) => exec.poll(tick.actions, &mut tick.cx, ctx.walk_opts),
            Self::Interact(exec) => {
                exec.poll(tick.actions, &mut tick.cx, ctx.selected, ctx.walk_opts)
            }
            Self::Use(exec) => exec.poll(tick.actions, &mut tick.cx, ctx.selected, ctx.walk_opts),
            Self::Equip(exec) => exec.poll(tick, ctx.selected, ctx.banks, ctx.walk_opts),
            Self::Combat(runner) => poll_combat(runner, tick, ctx.selected, ctx.walk_opts),
            Self::UpassGrid(exec) => exec.poll(tick),
        }
    }
}

fn poll_walk(
    target: WorldTile,
    radius: i32,
    handle: &mut Option<ActionHandle<Walk>>,
    tick: &mut NativeTick<'_>,
    walk_opts: WalkOptions,
) -> Result<StepPoll, ActionError> {
    if poll_approach(
        handle,
        Some(target),
        radius,
        tick.actions,
        &mut tick.cx,
        walk_opts,
    )? {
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
        CombatStepPoll::Failed(reason) => Err(ActionError::Blocked(Arc::from(reason))),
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

pub(super) const fn idle() -> StepPoll {
    StepPoll::Working {
        in_combat: false,
        neural: false,
    }
}
