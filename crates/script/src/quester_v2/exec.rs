//! Step executor for Quester v2's 8 thin verbs (`talk`, `interact`, `use`,
//! `acquire`, `equip`, `combat`, `walk`, `custom`).

use super::combat::{CombatStepArgs, CombatStepPoll, CombatStepRunner};
use super::custom_upass::UpassGridExec;
use super::dialogue::DialogueDrive;
use super::exec_interact::{InteractExec, TalkExec, UseExec};
use super::schema::{
    build_gear_request, resolve_item_id, tile_from_array, QuestStep, SkipCondition,
};
use crate::acquire::run::AcquireRun;
use crate::acquire::seat::{evaluate_seat_plan, AcquireSeatArgs};
use crate::acquire::{AcquireOutcome, AcquireVerdict, OpenGate};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{ActionError, ActionHandle, NativeTick, WalkBit, WalkOptions, WalkRequest};
use crate::prep::food::{plan_food_supply, FoodRequest};
use crate::prep::gear::{plan_best_gear, GearWorld};
use api::game_data::SelectedGameData;
use api::named_banks::NamedBankFacts;
use api::quest_progress::EvidenceStamp;
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepPoll {
    Working { in_combat: bool, neural: bool },
    Done,
}

/// Live state machine for whichever [`QuestStep`] is currently executing.
pub enum StepExec {
    Done,
    Walk(ActionHandle<Walk>),
    Acquire(Box<AcquireRun>),
    Talk(TalkExec),
    Interact(InteractExec),
    Use(UseExec),
    Equip(EquipExec),
    Combat(Box<CombatStepRunner>),
    UpassGrid(Box<UpassGridExec>),
}

pub struct EquipExec {
    pending_wear: Vec<i32>,
    pending_unequip: Vec<api::loadout::WornSlot>,
    withdraw_queue: Vec<(i32, i32)>,
    active_acquire: Option<Box<AcquireRun>>,
    last_send_tick: Option<u64>,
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
    let here = snapshot.here().map(|o| o.value);
    if let Some(area) = skip.in_area {
        if here.is_some_and(|h| in_box(h, area)) {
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
    selected: &Arc<SelectedGameData>,
    banks: &Arc<NamedBankFacts>,
    walk_opts: WalkOptions,
) -> Result<StepExec, ActionError> {
    match step {
        QuestStep::Walk { tile, radius, .. } => start_walk(*tile, *radius, tick, walk_opts),
        QuestStep::Acquire { .. } => start_acquire(step, tick, selected, banks, walk_opts),
        QuestStep::Talk { .. } => Ok(start_talk(step)),
        QuestStep::Interact { .. } => Ok(start_interact(step)),
        QuestStep::Use { .. } => Ok(start_use(step)),
        QuestStep::Equip { .. } => start_equip(step, tick, selected),
        QuestStep::Combat { .. } => Ok(start_combat(step)),
        QuestStep::Custom { handler, .. } if handler == "upass_grid" => Ok(StepExec::UpassGrid(
            Box::new(UpassGridExec::new(selected, walk_opts)),
        )),
        QuestStep::Custom { handler, .. } => Err(ActionError::Blocked(Arc::from(format!(
            "custom handler `{handler}` is not yet bound in quester_v2"
        )))),
    }
}

fn start_walk(
    tile: [i32; 3],
    radius: i32,
    tick: &mut NativeTick<'_>,
    walk_opts: WalkOptions,
) -> Result<StepExec, ActionError> {
    let req = walk_near(tile_from_array(tile), radius, walk_opts, tick.cx.evidence());
    Ok(StepExec::Walk(
        tick.actions.begin::<Walk>(req, &mut tick.cx)?,
    ))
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
        sent_tick: None,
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

fn start_acquire_run(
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

fn start_equip(
    step: &QuestStep,
    tick: &NativeTick<'_>,
    selected: &Arc<SelectedGameData>,
) -> Result<StepExec, ActionError> {
    let QuestStep::Equip {
        style,
        locked_slots,
        forbid_slots,
        food_hp,
        reserved_slots,
        ..
    } = step
    else {
        return Ok(StepExec::Done);
    };
    let snapshot = tick.cx.snapshot();
    let stock = snapshot.stock();
    let members = snapshot.world().is_some_and(|w| w.value.members);
    let stats = snapshot.stats().map_or(&[][..], |s| s.value);
    let quests = crate::acquire::dag::SnapshotQuests {
        data: Some(selected.as_ref()),
        statuses: snapshot.quest_statuses().map(|r| r.value),
    };
    let req = build_gear_request(*style, locked_slots, forbid_slots, selected);
    let gear = plan_best_gear(
        &req,
        &stock,
        GearWorld {
            data: selected.as_ref(),
            stats,
            quests: Some(&quests),
            members,
        },
    );
    let mut withdraw_queue = gear.withdraw;
    if let Some(hp) = food_hp.filter(|v| *v > 0) {
        let food = plan_food_supply(
            FoodRequest::for_hp(hp, reserved_slots.unwrap_or(10)),
            &stock,
            selected.as_ref(),
            members,
        );
        withdraw_queue.extend(food.withdraw);
    }
    Ok(StepExec::Equip(EquipExec {
        pending_wear: gear.wear,
        pending_unequip: gear.unequip,
        withdraw_queue,
        active_acquire: None,
        last_send_tick: None,
    }))
}

impl StepExec {
    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: &Arc<SelectedGameData>,
        banks: &Arc<NamedBankFacts>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        match self {
            Self::Done => Ok(StepPoll::Done),
            Self::Walk(handle) => poll_walk(handle, tick),
            Self::Acquire(run) => poll_acquire(run, tick),
            Self::Talk(exec) => exec.poll(tick.actions, &mut tick.cx, walk_opts),
            Self::Interact(exec) => exec.poll(tick.actions, &mut tick.cx, walk_opts),
            Self::Use(exec) => exec.poll(tick.actions, &mut tick.cx, selected, walk_opts),
            Self::Equip(exec) => exec.poll(tick, selected, banks, walk_opts),
            Self::Combat(runner) => poll_combat(runner, tick, selected, walk_opts),
            Self::UpassGrid(exec) => exec.poll(tick),
        }
    }
}

fn poll_walk(
    handle: &ActionHandle<Walk>,
    tick: &mut NativeTick<'_>,
) -> Result<StepPoll, ActionError> {
    match tick.actions.poll(handle, &mut tick.cx) {
        Poll::Pending => Ok(idle()),
        Poll::Ready(Ok(_)) => Ok(StepPoll::Done),
        Poll::Ready(Err(err)) => Err(err),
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

fn poll_acquire(run: &mut AcquireRun, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
    match run.poll(tick, OpenGate::Open) {
        Poll::Pending => Ok(idle()),
        Poll::Ready(Ok(AcquireOutcome::Done(_))) => Ok(StepPoll::Done),
        Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => Err(ActionError::Blocked(
            "nested child recipe unsupported".into(),
        )),
        Poll::Ready(Err(err)) => Err(err),
    }
}

impl EquipExec {
    fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: &Arc<SelectedGameData>,
        banks: &Arc<NamedBankFacts>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if let Some(run) = self.active_acquire.as_mut() {
            if matches!(poll_acquire(run, tick)?, StepPoll::Done) {
                self.active_acquire = None;
            }
            return Ok(idle());
        }
        if let Some((id, qty)) = self.withdraw_queue.pop() {
            self.begin_withdraw(id, qty, tick, selected, banks, walk_opts)?;
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        if self.last_send_tick == Some(now) {
            return Ok(idle());
        }
        self.poll_wear_or_unequip(tick, now)
    }

    fn begin_withdraw(
        &mut self,
        id: i32,
        qty: i32,
        tick: &NativeTick<'_>,
        selected: &Arc<SelectedGameData>,
        banks: &Arc<NamedBankFacts>,
        walk_opts: WalkOptions,
    ) -> Result<(), ActionError> {
        let name = selected
            .item_by_id(id)
            .and_then(|r| r.name.clone())
            .unwrap_or_else(|| format!("item_{id}"));
        let args = AcquireSeatArgs {
            item: name,
            qty: qty.max(1),
            method: crate::acquire::AcquireMethod::Bank,
            walk: walk_opts,
            dry_run: false,
        };
        if let Some(run) = start_acquire_run(&args, selected, banks, &tick.cx)? {
            self.active_acquire = Some(Box::new(run));
        }
        Ok(())
    }

    fn poll_wear_or_unequip(
        &mut self,
        tick: &mut NativeTick<'_>,
        now: u64,
    ) -> Result<StepPoll, ActionError> {
        let snapshot = tick.cx.snapshot();
        if let Some(slot) = self.pending_unequip.pop() {
            if let Some(rows) = snapshot.equipment() {
                if let Some(worn) = rows.value.iter().find(|r| r.slot == (slot as i32)) {
                    let name = worn.def.name.clone().unwrap_or_default();
                    let _ = tick.cx.emit(InteractReq::Unequip { name });
                    self.last_send_tick = Some(now);
                }
            }
            return Ok(idle());
        }
        if let Some(id) = self.pending_wear.pop() {
            if let Some(rows) = snapshot.inventory() {
                if let Some(row) = rows.value.iter().find(|r| r.def.id == id && r.count > 0) {
                    let name = row.def.name.clone().unwrap_or_default();
                    let _ = tick.cx.emit(InteractReq::Wear {
                        name,
                        id: Some(id),
                        slot: Some(row.slot),
                    });
                    self.last_send_tick = Some(now);
                }
            }
            return Ok(idle());
        }
        Ok(StepPoll::Done)
    }
}

const fn idle() -> StepPoll {
    StepPoll::Working {
        in_combat: false,
        neural: false,
    }
}
