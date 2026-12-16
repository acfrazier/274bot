//! Equipment, food supply, and `must_keep` inventory-juggle executor for Quester v2.

use super::emit::PendingEmit;
use super::exec::{idle, poll_acquire, start_acquire_run, StepCtx, StepExec, StepPoll};
use super::schema::{build_gear_request, resolve_item_id, QuestStep};
use crate::acquire::run::AcquireRun;
use crate::acquire::seat::AcquireSeatArgs;
use crate::acquire::{
    AcquireMethod, AcquireRequest, AcquireVerdict, BankChoice, BankStage, CloseBank, CoinPolicy,
    DepositSpec, SourceSet, VendorChoice, WorldFacts,
};
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkBit, WalkOptions};
use crate::prep::food::{plan_food_supply, FoodRequest};
use crate::prep::gear::{plan_best_gear, GearWorld};
use crate::prep::juggle::{plan_juggle, JugglePlan, JugglePolicy};
use api::game_data::SelectedGameData;
use api::loadout::WornSlot;
use api::named_banks::NamedBankFacts;
use api::snapshot::{ItemView, SnapshotView};
use api::stock::Stock;
use std::sync::Arc;

pub struct EquipExec {
    pending_wear: Vec<i32>,
    pending_unequip: Vec<WornSlot>,
    deposit_capacity: Option<(Arc<[i32]>, u8)>,
    withdraw_queue: Vec<(i32, i32)>,
    active_acquire: Option<Box<AcquireRun>>,
    emit: PendingEmit,
    last_send_tick: Option<u64>,
}

pub(super) fn start_equip(
    step: &QuestStep,
    tick: &NativeTick<'_>,
    ctx: StepCtx<'_>,
) -> Result<StepExec, ActionError> {
    let QuestStep::Equip {
        style,
        locked_slots,
        forbid_slots,
        food_hp,
        reserved_slots,
        min_free_slots,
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
        data: Some(ctx.selected.as_ref()),
        statuses: snapshot.quest_statuses().map(|r| r.value),
    };
    let req = build_gear_request(*style, locked_slots, forbid_slots, ctx.selected);
    let gear = plan_best_gear(
        &req,
        &stock,
        GearWorld {
            data: ctx.selected.as_ref(),
            stats,
            quests: Some(&quests),
            members,
        },
    );
    // Push food first, then gear on top so `.pop()` withdraws & equips all gear
    // before filling remaining free inventory slots with food.
    let mut withdraw_queue = Vec::new();
    if let Some(hp) = food_hp.filter(|v| *v > 0) {
        let food = plan_food_supply(
            FoodRequest::for_hp(hp, reserved_slots.unwrap_or(10)),
            &stock,
            ctx.selected.as_ref(),
            members,
        );
        withdraw_queue.extend(food.withdraw);
    }
    withdraw_queue.extend(gear.withdraw);
    let deposit_capacity = plan_equip_juggle(
        *min_free_slots,
        ctx.must_keep,
        &gear.wear,
        &stock,
        ctx.selected,
    )?;
    Ok(StepExec::Equip(EquipExec {
        pending_wear: gear.wear,
        pending_unequip: gear.unequip,
        deposit_capacity,
        withdraw_queue,
        active_acquire: None,
        emit: PendingEmit::new(),
        last_send_tick: None,
    }))
}

fn plan_equip_juggle(
    min_free: Option<usize>,
    must_keep: &[String],
    wear_ids: &[i32],
    stock: &Stock<'_>,
    selected: &SelectedGameData,
) -> Result<Option<(Arc<[i32]>, u8)>, ActionError> {
    let Some(want_free) = min_free.filter(|&n| n > 0) else {
        return Ok(None);
    };
    let mut policy = JugglePolicy::default().with_min_free(want_free);
    for raw in must_keep {
        if let Some(id) = resolve_item_id(selected, raw) {
            policy = policy.with_must_keep(id);
        }
    }
    for &id in wear_ids {
        policy = policy.with_must_keep(id);
    }
    match plan_juggle(&policy, stock, selected) {
        JugglePlan::Ready => Ok(None),
        JugglePlan::BankTransfer { deposit, .. } if !deposit.is_empty() => {
            let keep: Arc<[i32]> = policy.must_keep.into_iter().collect();
            let slots = u8::try_from(want_free).unwrap_or(28);
            Ok(Some((keep, slots)))
        }
        JugglePlan::BankTransfer { .. } => Ok(None),
        JugglePlan::Blocked { reason } => Err(ActionError::Blocked(Arc::from(reason))),
    }
}

impl EquipExec {
    pub(super) fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: &Arc<SelectedGameData>,
        banks: &Arc<NamedBankFacts>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.poll_in_flight(tick)? {
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        if self.has_carried_wear(&tick.cx.snapshot()) {
            if self.last_send_tick != Some(now) {
                self.try_wear_carried(tick, now);
            }
            return Ok(idle());
        }
        if self.begin_next_bank_step(tick, selected, banks, walk_opts)? {
            return Ok(idle());
        }
        if self.last_send_tick == Some(now) {
            return Ok(idle());
        }
        self.poll_wear_or_unequip(tick, now)
    }

    fn poll_in_flight(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(true);
        }
        if let Some(run) = self.active_acquire.as_mut() {
            if matches!(poll_acquire(run, tick)?, StepPoll::Done) {
                self.active_acquire = None;
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn begin_next_bank_step(
        &mut self,
        tick: &NativeTick<'_>,
        selected: &Arc<SelectedGameData>,
        banks: &Arc<NamedBankFacts>,
        walk_opts: WalkOptions,
    ) -> Result<bool, ActionError> {
        if let Some((keep, slots)) = self.deposit_capacity.take() {
            self.begin_deposit_capacity(keep, slots, tick, selected, banks, walk_opts)?;
            return Ok(true);
        }
        if let Some((id, qty)) = self.withdraw_queue.pop() {
            self.begin_withdraw(id, qty, tick, selected, banks, walk_opts)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn has_carried_wear(&self, snapshot: &SnapshotView<'_>) -> bool {
        let Some(rows) = snapshot.inventory() else {
            return false;
        };
        self.pending_wear
            .iter()
            .any(|&id| inv_has_item(rows.value, id))
    }

    fn try_wear_carried(&mut self, tick: &mut NativeTick<'_>, now: u64) -> bool {
        let snapshot = tick.cx.snapshot();
        let Some(rows) = snapshot.inventory() else {
            return false;
        };
        let Some(pos) = self
            .pending_wear
            .iter()
            .position(|&id| inv_has_item(rows.value, id))
        else {
            return false;
        };
        let id = self.pending_wear.remove(pos);
        if let Some(req) = find_wear_req(rows.value, id) {
            if self.emit.send(tick.actions, &mut tick.cx, req) {
                self.last_send_tick = Some(now);
            }
        }
        true
    }

    fn begin_deposit_capacity(
        &mut self,
        keep: Arc<[i32]>,
        slots: u8,
        tick: &NativeTick<'_>,
        selected: &Arc<SelectedGameData>,
        banks: &Arc<NamedBankFacts>,
        walk_opts: WalkOptions,
    ) -> Result<(), ActionError> {
        let req = AcquireRequest {
            needs: Arc::from([]),
            deposit: Some(DepositSpec::Capacity { keep, slots }),
            bank: BankChoice {
                bank: None,
                explicit: None,
                required: true,
            },
            stage: BankStage::Planned,
            partial_ok: false,
            close: CloseBank::Close,
            vendor: VendorChoice::Nearest,
            coins: CoinPolicy::ForPurchase {
                sources: SourceSet::PACK,
            },
            walk: walk_opts,
            required_after: tick.cx.evidence(),
        };
        let snapshot = tick.cx.snapshot();
        let stock = snapshot.stock();
        let world = WorldFacts {
            data: Some(selected.as_ref()),
            owned_data: Some(selected),
            recipes: None,
            gather: None,
            members: snapshot.world().is_some_and(|w| w.value.members),
            allow_wilderness: walk_opts.allow_wilderness == WalkBit::Allow,
            wilderness: tick.cx.wilderness(),
            stats: snapshot.stats().map_or(&[][..], |r| r.value),
            quests: None,
            protected_slots: 0,
        };
        if let Ok(AcquireVerdict::Plan(plan)) = crate::acquire::plan::plan(&req, &stock, world) {
            self.active_acquire = Some(Box::new(AcquireRun::new(req, plan, banks, &tick.cx)));
        }
        Ok(())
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
        let snap = tick.cx.snapshot();
        let carried = snap.stock().carried(id).unwrap_or(0);
        let free = 28_i32.saturating_sub(count_used_slots(&snap));
        let stackable = selected.item_by_id(id).is_some_and(|item| item.stackable);
        let delta = if stackable {
            qty.max(1)
        } else {
            qty.max(1).min(free)
        };
        if delta <= 0 {
            return Ok(());
        }
        let args = AcquireSeatArgs {
            item: name,
            qty: carried.saturating_add(delta),
            method: AcquireMethod::Bank,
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
            if let Some(req) = find_unequip_req(&snapshot, slot) {
                if self.emit.send(tick.actions, &mut tick.cx, req) {
                    self.last_send_tick = Some(now);
                }
            }
            return Ok(idle());
        }
        if let Some(id) = self.pending_wear.pop() {
            if let Some(req) = snapshot
                .inventory()
                .and_then(|rows| find_wear_req(rows.value, id))
            {
                if self.emit.send(tick.actions, &mut tick.cx, req) {
                    self.last_send_tick = Some(now);
                }
            }
            return Ok(idle());
        }
        Ok(StepPoll::Done)
    }
}

fn inv_has_item(rows: &[ItemView], id: i32) -> bool {
    rows.iter().any(|r| r.def.id == id && r.count > 0)
}

fn count_used_slots(snapshot: &SnapshotView<'_>) -> i32 {
    let Some(inv) = snapshot.inventory() else {
        return 0;
    };
    inv.value.iter().filter(|r| r.count > 0).count() as i32
}

fn find_wear_req(rows: &[ItemView], id: i32) -> Option<InteractReq> {
    let row = rows.iter().find(|r| r.def.id == id && r.count > 0)?;
    Some(InteractReq::Wear {
        name: row.def.name.clone().unwrap_or_default(),
        id: Some(id),
        slot: Some(row.slot),
    })
}

fn find_unequip_req(snapshot: &SnapshotView<'_>, slot: WornSlot) -> Option<InteractReq> {
    let rows = snapshot.equipment()?;
    let worn = rows.value.iter().find(|r| r.slot == (slot as i32))?;
    Some(InteractReq::Unequip {
        name: worn.def.name.clone().unwrap_or_default(),
    })
}
